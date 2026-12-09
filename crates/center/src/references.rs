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
pub(crate) const MAX_EXCERPT: usize = 600;
const MAX_ARCHIVE_REFERENCES: usize = 3;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default)]
    automatic: bool,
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
                "SELECT CASE WHEN p.id IS NULL THEN j.project ELSE p.project END,
                 j.conversation,j.prompt,
                 CASE WHEN j.filename IS NULL THEN j.message ELSE j.message || char(10) || j.filename || char(10) || j.input_text END,
                 NULL,j.input_sha FROM jobs j LEFT JOIN conversation_projects p ON p.id=j.conversation
                 WHERE j.id=?1 AND j.kind<>'followup'",
                [&id],
                Source::read,
            ),
            "artifact" => db.query_row(
                "SELECT CASE WHEN p.id IS NULL THEN j.project ELSE p.project END,
                 j.conversation,coalesce(j.filename,j.prompt),j.message,NULL,j.result_sha256
                 FROM jobs j LEFT JOIN conversation_projects p ON p.id=j.conversation
                 WHERE j.id=?1 AND j.kind='pdf' AND j.status='done' AND j.pages>0",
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
        let excerpt = if kind == "material" && entry["excerpt"].as_str() == Some("") {
            String::new()
        } else if entry["excerpt"].is_null() {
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
            url: None,
            automatic: false,
        };
        persist(db, job, position, &snapshot)?;
    }
    Ok(())
}

pub(crate) fn capture_web(
    db: &Connection,
    job: &str,
    title: &str,
    url: &str,
    quote: &str,
) -> Result<()> {
    persist(
        db,
        job,
        0,
        &Reference {
            kind: "web".into(),
            id: job.into(),
            project: None,
            conversation: None,
            title: title.into(),
            excerpt: quote.into(),
            revision: None,
            sha: None,
            url: Some(url.into()),
            automatic: true,
        },
    )
}

fn persist(db: &Connection, job: &str, position: usize, reference: &Reference) -> Result<()> {
    db.execute(
        "INSERT INTO job_references(job,position,snapshot) VALUES(?1,?2,?3)",
        params![job, position as u32, serde_json::to_string(reference)?],
    )?;
    Ok(())
}

fn archive_terms(prompt: &str) -> Vec<String> {
    let prompt = prompt.chars().take(240).collect::<String>().to_lowercase();
    let mut terms = Vec::new();
    for word in prompt.split(|character: char| !character.is_alphanumeric()) {
        let letters: Vec<_> = word.chars().collect();
        if letters.iter().any(|c| matches!(c, '\u{3400}'..='\u{9fff}')) {
            if letters.len() < 2 {
                continue;
            }
            for window in letters.windows(letters.len().min(4)) {
                let term = window.iter().collect();
                if !terms.contains(&term) {
                    terms.push(term);
                }
                if terms.len() == 24 {
                    return terms;
                }
            }
        } else if (3..=40).contains(&letters.len())
            && !matches!(
                word,
                "the" | "and" | "this" | "that" | "with" | "for" | "from" | "please"
            )
            && !terms.iter().any(|term| term == word)
        {
            terms.push(word.to_owned());
            if terms.len() == 24 {
                return terms;
            }
        }
    }
    terms
}

pub(crate) fn capture_project_archive(
    db: &Connection,
    job: &str,
    project: &str,
    conversation: &str,
    prompt: &str,
    explicit: usize,
) -> Result<()> {
    let limit = MAX_REFERENCES
        .saturating_sub(explicit)
        .min(MAX_ARCHIVE_REFERENCES);
    let terms = archive_terms(prompt);
    if limit == 0 || terms.is_empty() {
        return Ok(());
    }
    // Limit work to the newest archived turns in the current project. Explicit search can page older turns.
    let matches = select(
        db,
        "WITH candidates AS (
            SELECT j.id,j.conversation,substr(j.prompt,1,2000) AS title,
                   substr(j.message,1,4000) AS answer,j.created
            FROM jobs j JOIN conversation_archives a ON a.id=j.conversation
            LEFT JOIN conversation_projects p ON p.id=j.conversation
            WHERE j.project=?1 AND (p.id IS NULL OR p.project=?1) AND j.conversation<>?2
              AND j.status='done' AND j.kind='chat'
              AND NOT EXISTS (SELECT 1 FROM job_references r WHERE r.job=?4
                  AND json_extract(r.snapshot,'$.kind')='chat' AND json_extract(r.snapshot,'$.id')=j.id)
            ORDER BY j.created DESC,j.id DESC LIMIT 128
        ), ranked AS (
            SELECT c.id,c.conversation,c.title,c.answer,c.created,
                   sum(2*(instr(lower(c.title),t.value)>0)+(instr(lower(c.answer),t.value)>0)) AS score,
                   min(nullif(instr(lower(c.answer),t.value),0)) AS answer_at,
                   min(nullif(instr(lower(c.title),t.value),0)) AS title_at
            FROM candidates c CROSS JOIN json_each(?3) t GROUP BY c.id
        )
        SELECT id,conversation,substr(title,1,200),
               CASE WHEN length(trim(answer))=0 THEN substr(title,max(1,coalesce(title_at,1)-60),400)
                    ELSE substr(answer,max(1,coalesce(answer_at,1)-60),400) END
        FROM ranked WHERE score>0 ORDER BY score DESC,created DESC,id LIMIT ?5",
        &[&project, &conversation, &serde_json::to_string(&terms)?, &job, &(limit as u32)],
        |row| {
            Ok(Reference {
                kind: "chat".to_owned(),
                id: row.get(0)?,
                project: Some(project.to_owned()),
                conversation: Some(row.get(1)?),
                title: row.get(2)?,
                excerpt: row.get(3)?,
                revision: None,
                sha: None,
                url: None,
                automatic: true,
            })
        },
    )?;
    for (offset, reference) in matches.iter().enumerate() {
        persist(db, job, explicit + offset, reference)?;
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
        prompt.push_str("\n\n工作记录（仅供参考）：");
    }
    for (index, reference) in references.iter().enumerate() {
        let source = if reference.kind == "web" {
            "公开来源 · "
        } else if reference.automatic {
            "项目归档 · "
        } else {
            ""
        };
        let _ = write!(prompt, "\n[{}] {source}{}", index + 1, reference.title);
        if let Some(revision) = reference.revision {
            let _ = write!(prompt, " v{revision}");
        }
        if let Some(url) = &reference.url {
            let _ = write!(prompt, "\n{url}");
        }
        if !reference.excerpt.is_empty() {
            let _ = write!(prompt, "\n{}", reference.excerpt);
        }
    }
}
