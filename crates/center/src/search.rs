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
        LEFT JOIN conversation_projects p ON p.id=j.conversation GROUP BY j.conversation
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
             WHERE j.conversation=?1 ORDER BY j.created,j.id LIMIT 1",
            [conversation],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn archive(db: &mut Connection, conversation: &str, body: &Value) -> Result<Value> {
    let id = identifier(conversation)?;
    if id == crate::dot::assistant::CONVERSATION {
        return Err(Problem::bad("Dot 是工作台固定对话。"));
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

    let start = Instant::now();
    // Limit SQLite work while leaving older matches accessible by pagination.
    db.progress_handler(1000, Some(move || start.elapsed() > SEARCH_BUDGET))?;
    let matched = select(
        db,
        SEARCH,
        &[&query, &project, &(limit + 1), &offset],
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
