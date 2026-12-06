use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::{Problem, Result},
    library,
    storage::{now, select, write_transaction},
    validate::{bounded, identifier},
};

#[derive(Serialize)]
pub(crate) struct Watch {
    id: String,
    project: String,
    phrase: String,
}

pub(crate) fn watches(db: &Connection) -> Result<Vec<Watch>> {
    select(
        db,
        "SELECT id,project,phrase FROM project_watches ORDER BY created,id",
        &[],
        |row| {
            Ok(Watch {
                id: row.get(0)?,
                project: row.get(1)?,
                phrase: row.get(2)?,
            })
        },
    )
}

pub(crate) fn create_watch(db: &mut Connection, project: &str, body: &Value) -> Result<Value> {
    let project = identifier(project)?;
    let phrase = bounded(&body["phrase"], 200, false)?;
    let tx = write_transaction(db)?;
    library::project_info(&tx, &project)?;
    tx.execute(
        "INSERT INTO project_watches(id,project,phrase,created) VALUES (?1,?2,?3,?4)
        ON CONFLICT(project,phrase) DO NOTHING",
        params![Uuid::new_v4().to_string(), project, phrase, now()],
    )?;
    let id: String = tx.query_row(
        "SELECT id FROM project_watches WHERE project=?1 AND phrase=?2",
        params![project, phrase],
        |row| row.get(0),
    )?;
    tx.commit()?;
    Ok(json!({"id":id,"project":project,"phrase":phrase}))
}

#[derive(Serialize)]
pub(crate) struct Notice {
    id: String,
    project: String,
    phrase: String,
    material: String,
    name: String,
    sha: String,
    excerpt: String,
    archived: bool,
    source_kind: String,
    source_url: String,
    reason: String,
    next_step: String,
}

pub(crate) fn notices(db: &Connection) -> Result<Vec<Notice>> {
    select(db, "SELECT n.id,w.project,w.phrase,n.material,n.name,n.sha,n.excerpt,n.archived,
        COALESCE(s.kind,'material'),COALESCE(s.url,''),COALESCE(s.reason,'新资料包含项目的关注词。'),COALESCE(s.next_step,'打开原文，核对是否能回答这个问题。')
        FROM dot_notices AS n JOIN project_watches AS w ON n.watch=w.id LEFT JOIN notice_sources s ON s.notice=n.id ORDER BY n.created DESC,n.id",
        &[], |row| {
        Ok(Notice { id: row.get(0)?, project: row.get(1)?, phrase: row.get(2)?, material: row.get(3)?,
            name: row.get(4)?, sha: row.get(5)?, excerpt: row.get(6)?, archived: row.get(7)?,
            source_kind:row.get(8)?,source_url:row.get(9)?,reason:row.get(10)?,next_step:row.get(11)? })
    })
}

pub(crate) fn set_archive(db: &Connection, notice: &str, body: &Value) -> Result<Value> {
    let notice = identifier(notice)?;
    let archived = body["archived"]
        .as_bool()
        .ok_or_else(|| Problem::bad("请选择消息归档状态。"))?;
    if db.execute(
        "UPDATE dot_notices SET archived=?1 WHERE id=?2",
        params![archived, notice],
    )? == 0
    {
        return Err(Problem::missing("未找到这条 Dot 消息。"));
    }
    Ok(json!({"id":notice,"archived":archived}))
}

pub(crate) fn index_material(
    db: &Connection,
    project: &str,
    material: &str,
    name: &str,
    sha: &str,
    text: &str,
) -> Result<()> {
    evidence(
        db,
        project,
        Evidence {
            kind: "material",
            material,
            name,
            sha,
            text,
            url: "",
        },
    )?;
    learn(db, project, text)
}

pub(crate) struct Evidence<'a> {
    pub kind: &'a str,
    pub material: &'a str,
    pub name: &'a str,
    pub sha: &'a str,
    pub text: &'a str,
    pub url: &'a str,
}
pub(crate) fn evidence(db: &Connection, project: &str, source: Evidence<'_>) -> Result<()> {
    if source.text.is_empty() {
        return Ok(());
    }
    let watches = select(
        db,
        "SELECT id,phrase FROM project_watches WHERE project=?1",
        &[&project],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    for (watch, phrase) in watches {
        let Some(excerpt) = excerpt(source.text, &phrase) else {
            continue;
        };
        let id = Uuid::new_v4().to_string();
        let added=db.execute("INSERT INTO dot_notices(id,watch,material,name,sha,excerpt,created) VALUES (?1,?2,?3,?4,?5,?6,?7)
            ON CONFLICT(watch,sha) DO NOTHING", params![id,watch,source.material,source.name,source.sha,excerpt,now()])?;
        if added == 1 {
            let (origin, next) = match source.kind {
                "feed" => ("订阅的新文章", "打开出处，把相关结论与项目资料对照。"),
                "result" => (
                    "刚完成的设备结果",
                    "查看执行记录，比较本次结果和先前的判断。",
                ),
                _ => (
                    "新加入的项目资料",
                    "打开引用的原文，核对它怎样回答这个问题。",
                ),
            };
            db.execute("INSERT INTO notice_sources(notice,kind,url,reason,next_step) VALUES(?1,?2,?3,?4,?5)",
                params![id,source.kind,source.url,format!("{origin}提到了你关注的「{phrase}」。"),next])?;
        }
    }
    Ok(())
}

fn excerpt<'a>(text: &'a str, phrase: &str) -> Option<&'a str> {
    let hit = text
        .find(phrase)
        .or_else(|| text.to_ascii_lowercase().find(&phrase.to_ascii_lowercase()))?;
    let end = hit + phrase.len();
    let from = text[..hit]
        .char_indices()
        .rev()
        .nth(79)
        .map_or(0, |(index, _)| index);
    let through = text[end..]
        .char_indices()
        .nth(120)
        .map_or(text.len(), |(index, _)| end + index);
    Some(text[from..through].trim())
}

pub(crate) fn learn(db: &Connection, project: &str, text: &str) -> Result<()> {
    // Keep project watches explainable. Only a stated interest or an explicit research question creates one.
    for line in text.lines().take(16) {
        let s = line.trim().trim_start_matches(['#', '-', ' ']);
        let explicit = [
            "长期关注",
            "跟进问题",
            "待确认",
            "待研究",
            "关注",
            "未决问题",
            "Open question:",
            "Watch:",
        ]
        .iter()
        .find_map(|p| s.strip_prefix(p));
        let question = s
            .strip_suffix(['？', '?'])
            .and_then(|q| {
                q.split_once("是否")
                    .or_else(|| q.split_once("如何"))
                    .map(|(term, _)| term)
            })
            .map(|q| q.trim_start_matches("我想了解").trim_start_matches("请问"));
        let Some(raw) = explicit.or(question) else {
            continue;
        };
        let term = raw
            .trim_matches(['：', ':', ' ', '「', '」', '“', '”', '。', '？', '?'])
            .split(['，', '。', '；', '、', '\n'])
            .next()
            .unwrap_or("")
            .trim();
        let len = term.chars().count();
        if !(2..=60).contains(&len)
            || term.contains("://")
            || term.contains("sk-")
            || term == "这个"
        {
            continue;
        }
        db.execute("INSERT INTO project_watches(id,project,phrase,created) VALUES(?1,?2,?3,?4) ON CONFLICT(project,phrase) DO NOTHING",
            params![Uuid::new_v4().to_string(),project,term,now()])?;
        break;
    }
    Ok(())
}
