use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;

use crate::{
    error::{Problem, Result},
    library,
    storage::{StagedBlob, Store, select},
    validate::{MAX_INPUT, decode, uuid},
};

const MAX_ADDITIONAL: usize = 11;

pub(crate) struct Incoming {
    id: String,
    name: String,
    staged: StagedBlob,
    text: String,
    pub image: bool,
}

pub(crate) fn prepare(
    store: &Store,
    value: &Value,
    primary_bytes: usize,
    job: &str,
) -> Result<Vec<Incoming>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let parts = value
        .as_array()
        .filter(|parts| !parts.is_empty() && parts.len() <= MAX_ADDITIONAL)
        .ok_or_else(|| Problem::bad("一条消息最多可发送 12 份附件。"))?;
    let mut ids = HashSet::with_capacity(parts.len());
    let mut remaining = MAX_INPUT.saturating_sub(primary_bytes);
    let mut files = Vec::with_capacity(parts.len());
    for part in parts {
        let id = uuid(&part["id"])?;
        if id == job || !ids.insert(id.clone()) {
            return Err(Problem::bad("附件标识重复。"));
        }
        let name = library::filename(&part["name"])?.to_owned();
        let bytes = decode(&part["data"], remaining)?;
        remaining -= bytes.len();
        let image = super::image_mime_from_bytes(&bytes).is_some();
        let text = if image {
            String::new()
        } else {
            library::extract_text(&name, &bytes)
                .chars()
                .take(12_000)
                .collect()
        };
        files.push(Incoming {
            id,
            name,
            staged: store.stage(&bytes)?,
            text,
            image,
        });
    }
    Ok(files)
}

pub(crate) fn ensure_ids_available(db: &Connection, files: &[Incoming]) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let mut collision = db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE id=?1 UNION ALL
         SELECT 1 FROM job_extra_attachments WHERE id=?1)",
    )?;
    for file in files {
        if collision.query_row([&file.id], |row| row.get::<_, bool>(0))? {
            return Err(Problem::conflict("已有同一标识的附件，请重新添加后发送。"));
        }
    }
    Ok(())
}

pub(crate) fn publish(
    store: &Store,
    db: &Connection,
    job: &str,
    project: Option<&str>,
    files: Vec<Incoming>,
) -> Result<()> {
    for (index, file) in files.into_iter().enumerate() {
        let length = file.staged.length as i64;
        let sha = store.publish(file.staged)?;
        db.execute(
            "INSERT INTO job_extra_attachments (id,job,position,filename,input_sha,input_text,image)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![file.id, job, index as i64 + 1, file.name, sha, file.text, file.image],
        )?;
        if let Some(project) = project {
            library::chat_materials::uploaded(
                db,
                project,
                job,
                &format!("attachment:{}", file.id),
                (&file.name, &sha, length),
                &file.text,
            )?;
        }
    }
    Ok(())
}

#[derive(Serialize, Clone)]
pub(crate) struct Summary {
    id: String,
    name: String,
    image: bool,
    text_length: u64,
}

pub(crate) fn summaries(db: &Connection) -> Result<HashMap<String, Vec<Summary>>> {
    let mut files = HashMap::<String, Vec<Summary>>::new();
    for (job, file) in select(
        db,
        "SELECT job,id,filename,image,length(input_text)
         FROM job_extra_attachments ORDER BY job,position",
        &[],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                Summary {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    image: row.get(3)?,
                    text_length: u64::from(row.get::<_, u32>(4)?),
                },
            ))
        },
    )? {
        files.entry(job).or_default().push(file);
    }
    Ok(files)
}
