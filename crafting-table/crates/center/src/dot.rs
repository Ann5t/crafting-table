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
}

pub(crate) fn notices(db: &Connection) -> Result<Vec<Notice>> {
    select(db, "SELECT n.id,w.project,w.phrase,n.material,n.name,n.sha,n.excerpt,n.archived
        FROM dot_notices AS n JOIN project_watches AS w ON n.watch=w.id ORDER BY n.created DESC,n.id",
        &[], |row| {
        Ok(Notice { id: row.get(0)?, project: row.get(1)?, phrase: row.get(2)?, material: row.get(3)?,
            name: row.get(4)?, sha: row.get(5)?, excerpt: row.get(6)?, archived: row.get(7)? })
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
    if text.is_empty() {
        return Ok(());
    }
    let watches = select(
        db,
        "SELECT id,phrase FROM project_watches WHERE project=?1",
        &[&project],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    for (watch, phrase) in watches {
        let Some(excerpt) = excerpt(text, &phrase) else {
            continue;
        };
        db.execute("INSERT INTO dot_notices(id,watch,material,name,sha,excerpt,created) VALUES (?1,?2,?3,?4,?5,?6,?7)
            ON CONFLICT(watch,sha) DO NOTHING", params![Uuid::new_v4().to_string(),watch,material,name,sha,excerpt,now()])?;
    }
    Ok(())
}

fn excerpt<'a>(text: &'a str, phrase: &str) -> Option<&'a str> {
    let hit = text.find(phrase)?;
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
