use std::time::{Duration, Instant};

use axum::http::StatusCode;
use rusqlite::{Connection, ErrorCode, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    error::{Problem, Result},
    library,
    storage::{select, write_transaction},
    validate::identifier,
};

const SEARCH_BUDGET: Duration = Duration::from_millis(1500);
const MAX_SEARCH_TERMS: usize = 12;
const SEARCH: &str = include_str!("search.sql");

#[derive(Serialize)]
pub(crate) struct Conversation {
    id: String,
    project: Option<String>,
    archived: bool,
}

pub(crate) fn conversations(db: &Connection) -> Result<Vec<Conversation>> {
    select(
        db,
        "SELECT j.conversation,CASE WHEN p.id IS NULL THEN MIN(j.project) ELSE p.project END,
        a.id IS NOT NULL FROM jobs j LEFT JOIN conversation_archives a ON a.id=j.conversation
        LEFT JOIN conversation_projects p ON p.id=j.conversation
        WHERE j.kind<>'followup' GROUP BY j.conversation
        ORDER BY MAX(j.created) DESC,j.conversation",
        &[],
        |row| {
            Ok(Conversation {
                id: row.get(0)?,
                project: row.get(1)?,
                archived: row.get(2)?,
            })
        },
    )
}

pub(crate) fn conversation_project(
    db: &Connection,
    conversation: &str,
) -> Result<Option<Option<String>>> {
    Ok(db
        .query_row(
            "SELECT CASE WHEN p.id IS NULL THEN j.project ELSE p.project END
             FROM jobs j LEFT JOIN conversation_projects p ON p.id=j.conversation
             WHERE j.conversation=?1 AND j.kind<>'followup' ORDER BY j.created,j.id LIMIT 1",
            [conversation],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn archive(db: &mut Connection, conversation: &str, body: &Value) -> Result<Value> {
    let id = identifier(conversation)?;
    if id == crate::dot::assistant::CONVERSATION {
        return Err(Problem::bad("助手对话是工作台的固定入口。"));
    }
    let archived = body["archived"]
        .as_bool()
        .ok_or_else(|| Problem::bad("请选择对话归档状态。"))?;
    let tx = write_transaction(db)?;
    let known = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE conversation=?1)",
        [&id],
        |row| row.get::<_, bool>(0),
    )?;
    if !known {
        return Err(Problem::missing("未找到这段对话。"));
    }
    if archived {
        crate::dot::followup::cancel(&tx, &id)?;
        tx.execute(
            "INSERT INTO conversation_archives(id) VALUES (?1) ON CONFLICT(id) DO NOTHING",
            [&id],
        )?;
    } else {
        tx.execute("DELETE FROM conversation_archives WHERE id=?1", [&id])?;
    }
    tx.commit()?;
    Ok(json!({"id":id,"archived":archived}))
}

#[derive(Deserialize)]
pub(crate) struct Criteria {
    pub(crate) q: String,
    pub(crate) project: Option<String>,
    pub(crate) limit: Option<u32>,
    pub(crate) offset: Option<u32>,
}

#[derive(Serialize)]
struct Match {
    kind: String,
    id: String,
    project: Option<String>,
    conversation: Option<String>,
    title: String,
    excerpt: String,
    material: Option<String>,
    sha: Option<String>,
    revision: Option<i64>,
    archived: bool,
}

pub(crate) fn find(db: &mut Connection, criteria: Criteria) -> Result<Value> {
    let query = criteria.q.trim();
    if query.is_empty() || query.contains('\0') || query.chars().take(201).count() > 200 {
        return Err(Problem::bad("搜索词需为 1 至 200 个字符。"));
    }
    let limit = criteria.limit.unwrap_or(25);
    if !(1..=50).contains(&limit) {
        return Err(Problem::bad("每页可返回 1 至 50 条搜索结果。"));
    }
    let offset = criteria.offset.unwrap_or(0);
    let project = criteria.project.as_deref().map(identifier).transpose()?;
    if let Some(project) = &project {
        library::project_info(db, project)?;
    }
    let terms = search_terms(query)?;

    let start = Instant::now();
    // Limit SQLite work while leaving older matches accessible by pagination.
    db.progress_handler(1000, Some(move || start.elapsed() > SEARCH_BUDGET))?;
    let matched = select(
        db,
        SEARCH,
        &[&query, &project, &(limit + 1), &offset, &terms],
        |row| {
            Ok(Match {
                kind: row.get(0)?,
                id: row.get(1)?,
                project: row.get(2)?,
                conversation: row.get(3)?,
                title: row.get(4)?,
                excerpt: row.get(5)?,
                material: row.get(6)?,
                sha: row.get(7)?,
                archived: row.get(8)?,
                revision: row.get(9)?,
            })
        },
    );
    db.progress_handler(0, None::<fn() -> bool>)?;
    let mut results = matched.map_err(|error| {
        if error.sqlite_code() == Some(ErrorCode::OperationInterrupted) {
            Problem::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "搜索耗时超出限制，请在项目中缩小范围。",
            )
        } else {
            error
        }
    })?;
    let next = if results.len() > limit as usize {
        results.pop();
        offset.checked_add(limit)
    } else {
        None
    };
    Ok(json!({"results":results,"next_offset":next}))
}

fn search_terms(query: &str) -> Result<String> {
    let mut terms = Vec::new();
    for term in query.split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '，' | '、')) {
        if term.is_empty() {
            continue;
        }
        let term = term.to_ascii_lowercase();
        if !terms.contains(&term) {
            if terms.len() == MAX_SEARCH_TERMS {
                // Long queries can still match the full phrase.
                return Ok("[]".to_owned());
            }
            terms.push(term);
        }
    }
    if terms.len() == 1 && terms[0].eq_ignore_ascii_case(query) {
        return Ok("[]".to_owned());
    }
    Ok(serde_json::to_string(&terms)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Store;
    use rusqlite::params;
    use uuid::Uuid;

    #[test]
    fn phrases_rank_first_and_terms_can_span_title_and_archived_body() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let project = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        for id in [&project, &other] {
            library::create_project(&mut db, &json!({"id":id,"name":"实验"})).unwrap();
        }
        let mut ids = Vec::new();
        for (scope, created, title, message) in [
            (&project, 10, "热板 温差", "精确短语"),
            (&project, 20, "热板 12 月记录", "测得温差为 2.4 ℃。"),
            (&project, 30, "热板", "温度正常。"),
            (&other, 40, "热板", "温差来自其他项目。"),
        ] {
            let id = Uuid::new_v4().to_string();
            db.execute(
                "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,
                    provider,model,context,status,message,project)
                 VALUES(?1,'search-test',?1,?2,?3,'chat','center','minimax','','[]','done',?4,?5)",
                params![id, created, title, message, scope],
            )
            .unwrap();
            ids.push(id);
        }
        archive(&mut db, &ids[1], &json!({"archived":true})).unwrap();
        let search = |query: &str, scope: Option<String>| Criteria {
            q: query.to_owned(),
            project: scope,
            limit: None,
            offset: None,
        };

        let matches = find(&mut db, search("热板 温差", Some(project))).unwrap();
        let results = matches["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["id"], ids[0]);
        assert_eq!(results[1]["id"], ids[1]);
        assert_eq!(results[1]["archived"], true);
        assert_eq!(results[1]["excerpt"], "测得温差为 2.4 ℃。");

        let global = find(&mut db, search("温差　热板", None)).unwrap();
        let results = global["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["id"], ids[3]);
        assert!(results.iter().all(|entry| entry["id"] != ids[2]));
    }
}
