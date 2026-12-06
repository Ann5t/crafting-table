use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    error::{Problem, Result},
    storage::select,
    validate::{bounded, uuid},
};

const MAX_REFERENCES: usize = 8;
const MAX_EXCERPT: usize = 600;

#[derive(Serialize, Deserialize)]
pub(crate) struct Reference {
    kind: String,
    id: String,
    project: Option<String>,
    conversation: Option<String>,
    title: String,
    excerpt: String,
    revision: Option<i64>,
    sha: Option<String>,
}

struct Source {
    project: Option<String>,
    conversation: Option<String>,
    title: String,
    contents: String,
    revision: Option<i64>,
    sha: Option<String>,
}

impl Source {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            project: row.get(0)?,
            conversation: row.get(1)?,
            title: row.get(2)?,
            contents: row.get(3)?,
            revision: row.get(4)?,
            sha: row.get(5)?,
        })
    }
}

pub(crate) fn capture(db: &Connection, job: &str, input: &Value) -> Result<()> {
    if input.is_null() {
        return Ok(());
    }
    let entries = input
        .as_array()
        .filter(|entries| entries.len() <= MAX_REFERENCES)
        .ok_or_else(|| Problem::bad("一条消息最多引用八项记录。"))?;
    for (position, entry) in entries.iter().enumerate() {
        let id = uuid(&entry["id"])?;
        let kind = bounded(&entry["kind"], 16, false)?;
        let source = match kind {
            "chat" => db.query_row(
                "SELECT project,conversation,prompt,
                 CASE WHEN filename IS NULL THEN message ELSE message || char(10) || filename || char(10) || input_text END,
                 NULL,input_sha FROM jobs WHERE id=?1",
                [&id],
                Source::read,
            ),
            "artifact" => db.query_row(
                "SELECT project,conversation,coalesce(filename,prompt),message,NULL,result_sha256
                 FROM jobs WHERE id=?1 AND kind='pdf' AND status='done' AND pages>0",
                [&id],
                Source::read,
            ),
            "decision" => db.query_row(
                "SELECT project,NULL,title,detail,NULL,NULL FROM project_notes WHERE id=?1",
                [&id],
                Source::read,
            ),
            "notice" => db.query_row(
                "SELECT w.project,NULL,w.phrase || ' · ' || n.name,n.excerpt,NULL,n.sha
                 FROM dot_notices n JOIN project_watches w ON w.id=n.watch WHERE n.id=?1",
                [&id],
                Source::read,
            ),
            "material" => {
                let revision = if entry["revision"].is_null() {
                    None
                } else {
                    Some(entry["revision"].as_i64().filter(|revision| *revision > 0)
                        .ok_or_else(|| Problem::bad("请选择有效的资料版本。"))?)
                };
                db.query_row(
                    "SELECT v.project,NULL,v.name,v.extracted,v.revision,v.sha FROM material_versions v
                     JOIN materials m ON m.id=v.material AND m.project=v.project
                     WHERE v.material=?1 AND v.revision=coalesce(?2,m.revision) AND m.status='active'",
                    params![id, revision],
                    Source::read,
                )
            }
            _ => return Err(Problem::bad("无法引用该类型的记录。")),
        }
        .optional()?
        .ok_or_else(|| Problem::missing("要引用的记录或资料版本已不可用。"))?;
        let excerpt = if entry["excerpt"].is_null() {
            let text = source.contents.trim();
            let text = if text.is_empty() { &source.title } else { text };
            text.chars().take(MAX_EXCERPT).collect()
        } else {
            let selected = bounded(&entry["excerpt"], MAX_EXCERPT, false)?;
            if !source.title.contains(selected) && !source.contents.contains(selected) {
                return Err(Problem::conflict("引用的片段已变化，请重新选择。"));
            }
            selected.to_owned()
        };
        let snapshot = Reference {
            kind: kind.to_owned(),
            id,
            project: source.project,
            conversation: source.conversation,
            title: source.title.chars().take(200).collect(),
            excerpt,
            revision: source.revision,
            sha: source.sha,
        };
        db.execute(
            "INSERT INTO job_references(job,position,snapshot) VALUES(?1,?2,?3)",
            params![job, position as u32, serde_json::to_string(&snapshot)?],
        )?;
    }
    Ok(())
}

pub(crate) fn for_job(db: &Connection, job: &str) -> Result<Vec<Reference>> {
    let values = select(
        db,
        "SELECT snapshot FROM job_references WHERE job=?1 ORDER BY position",
        &[&job],
        |row| row.get::<_, String>(0),
    )?;
    values
        .into_iter()
        .map(|value| Ok(serde_json::from_str(&value)?))
        .collect()
}

pub(crate) fn by_job(db: &Connection) -> Result<HashMap<String, Vec<Reference>>> {
    let mut result: HashMap<String, Vec<Reference>> = HashMap::new();
    let mut statement =
        db.prepare("SELECT job,snapshot FROM job_references ORDER BY job,position")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let value: String = row.get(1)?;
        result
            .entry(row.get(0)?)
            .or_default()
            .push(serde_json::from_str(&value)?);
    }
    Ok(result)
}

pub(crate) fn append_prompt(prompt: &mut String, references: &[Reference]) {
    use std::fmt::Write as _;

    if !references.is_empty() {
        prompt.push_str("\n\n用户引用的工作记录（参考资料）：");
    }
    for (index, reference) in references.iter().enumerate() {
        let _ = write!(prompt, "\n[{}] {}", index + 1, reference.title);
        if let Some(revision) = reference.revision {
            let _ = write!(prompt, " v{revision}");
        }
        let _ = write!(prompt, "\n{}", reference.excerpt);
    }
}
