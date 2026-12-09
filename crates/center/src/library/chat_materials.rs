use super::{NewMaterial, OWNER, insert_material, project_info, put};
use crate::{
    error::{Problem, Result},
    jobs, search,
    storage::{Blob, Store, select, write_transaction},
    validate::{bounded, identifier, uuid},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Serialize)]
pub(crate) struct SavedPart {
    project: String,
    part: String,
}

pub(crate) fn by_job(db: &Connection) -> Result<HashMap<String, Vec<SavedPart>>> {
    let mut by_job = HashMap::<String, Vec<_>>::new();
    for (job, item) in select(
        db,
        "SELECT s.job,s.project,s.part FROM chat_material_saves s JOIN materials m
         ON m.id=s.material AND m.project=s.project WHERE m.status='active' ORDER BY s.project,s.part",
        &[],
        |row| Ok((row.get::<_, String>(0)?, SavedPart { project: row.get(1)?, part: row.get(2)? })),
    )? {
        by_job.entry(job).or_default().push(item);
    }
    Ok(by_job)
}

fn link(db: &Connection, project: &str, job: &str, part: &str, id: &str) -> Result<()> {
    db.execute(
        "INSERT INTO chat_material_saves(job,part,project,material) VALUES(?1,?2,?3,?4)
         ON CONFLICT(job,part,project) DO UPDATE SET material=excluded.material",
        params![job, part, project, id],
    )?;
    Ok(())
}

pub(crate) fn uploaded(
    db: &Connection,
    project: &str,
    job: &str,
    part: &str,
    original: (&str, &str, i64),
    text: &str,
) -> Result<()> {
    let id = attachment_material(db, project, original, text)?;
    link(db, project, job, part, &id)
}

fn attachment_material(
    db: &Connection,
    project: &str,
    original: (&str, &str, i64),
    text: &str,
) -> Result<String> {
    let (name, sha, bytes) = original;
    let existing: Option<String> = db
        .query_row(
            "SELECT m.id FROM materials m JOIN material_versions v
             ON v.material=m.id AND v.revision=1 AND v.sha=m.sha
             WHERE m.project=?1 AND m.original_name=?2 AND m.sha=?3
             AND m.status='active' ORDER BY m.created DESC LIMIT 1",
            params![project, name, sha],
            |row| row.get(0),
        )
        .optional()?;
    let id = if let Some(id) = existing {
        id
    } else {
        let id = Uuid::new_v4().to_string();
        let material = NewMaterial {
            id: &id,
            project,
            name,
            actor: OWNER,
        };
        insert_material(db, &material, sha, bytes, text, false)?;
        id
    };
    Ok(id)
}

pub(crate) fn save(
    store: &Store,
    db: &mut Connection,
    project: &str,
    body: &Value,
) -> Result<Value> {
    let project = identifier(project)?;
    let job = uuid(&body["job"])?;
    let part = bounded(&body["part"], 48, false)?;
    let tx = write_transaction(db)?;
    project_info(&tx, &project)?;
    let (conversation, prompt, status, reply): (String, String, String, String) = tx
        .query_row(
            "SELECT conversation,prompt,status,coalesce(message,'') FROM jobs WHERE id=?1",
            [&job],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
        .ok_or_else(|| Problem::missing("未找到这条消息。"))?;
    if search::conversation_project(&tx, &conversation)?
        .flatten()
        .as_deref()
        != Some(project.as_str())
    {
        return Err(Problem::conflict("这段对话目前不属于所选项目。"));
    }
    let existing: Option<String> = tx
        .query_row(
            "SELECT s.material FROM chat_material_saves s JOIN materials m ON m.id=s.material
         WHERE s.job=?1 AND s.part=?2 AND s.project=?3 AND m.status='active'",
            params![job, part, project],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        return Ok(json!({"id":id}));
    }

    let mut id = Uuid::new_v4().to_string();
    match part {
        "reply" if status == "done" && !reply.trim().is_empty() => {
            let name = title(&prompt, "回复", "md");
            let material = NewMaterial {
                id: &id,
                project: &project,
                name: &name,
                actor: OWNER,
            };
            let extracted = super::extract_text(&name, reply.as_bytes());
            put(
                store,
                &tx,
                &material,
                store.stage(reply.as_bytes())?,
                &extracted,
            )?;
        }
        "reply" => return Err(Problem::bad("这条回复还没有可加入的正文。")),
        "attachment" => {
            let (digest, text) = tx.query_row(
                "SELECT input_sha,input_text FROM jobs WHERE id=?1",
                [&job],
                |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
            )?;
            let file = jobs::attachment(store, &tx, &job)?;
            let (sha, bytes) = reuse_blob(store, file.blob, digest)?;
            id = attachment_material(&tx, &project, (&file.name, &sha, bytes), &text)?;
        }
        part if part.starts_with("attachment:") => {
            let extra = part.trim_start_matches("attachment:");
            let (digest, text) = tx
                .query_row(
                    "SELECT input_sha,input_text FROM job_extra_attachments WHERE job=?1 AND id=?2",
                    params![job, extra],
                    |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?
                .ok_or_else(|| Problem::missing("未找到该消息的附件。"))?;
            let file = jobs::attachment(store, &tx, extra)?;
            let (sha, bytes) = reuse_blob(store, file.blob, digest)?;
            id = attachment_material(&tx, &project, (&file.name, &sha, bytes), &text)?;
        }
        "pages" => {
            let digest = tx.query_row(
                "SELECT result_sha256 FROM jobs WHERE id=?1",
                [&job],
                |row| row.get(0),
            )?;
            let file = jobs::artifact(store, &tx, &job, "pages.zip".into())?;
            let (sha, bytes) = reuse_blob(store, file.blob, digest)?;
            let name = title(&prompt, "页图", "zip");
            let material = NewMaterial {
                id: &id,
                project: &project,
                name: &name,
                actor: OWNER,
            };
            insert_material(&tx, &material, &sha, bytes, "", false)?;
        }
        output => {
            id = save_output(store, &tx, &project, &job, &identifier(output)?, id)?;
        }
    }
    link(&tx, &project, &job, part, &id)?;
    tx.commit()?;
    Ok(json!({"id":id}))
}

struct Output {
    project: String,
    name: String,
    sha: String,
    text: String,
    status: String,
    legacy: Option<Vec<u8>>,
}

fn save_output(
    store: &Store,
    db: &Connection,
    project: &str,
    job: &str,
    output: &str,
    id: String,
) -> Result<String> {
    let origin = db
        .query_row(
            "SELECT v.project,v.name,v.sha,v.extracted,m.status,v.legacy
         FROM job_outputs o JOIN materials m ON m.id=o.material
         JOIN material_versions v ON v.material=o.material AND v.revision=1
         WHERE o.job=?1 AND o.material=?2 AND m.status<>'purged'",
            params![job, output],
            |row| {
                Ok(Output {
                    project: row.get(0)?,
                    name: row.get(1)?,
                    sha: row.get(2)?,
                    text: row.get(3)?,
                    status: row.get(4)?,
                    legacy: row.get(5)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| Problem::missing("未找到这份对话产物。"))?;
    if origin.project == project && origin.status == "active" {
        return Ok(output.to_string());
    }
    let blob = store
        .blob(Some(&origin.sha), origin.legacy)?
        .ok_or_else(|| Problem::missing("未找到产物原件。"))?;
    let (sha, size) = reuse_blob(store, blob, Some(origin.sha))?;
    let material = NewMaterial {
        id: &id,
        project,
        name: &origin.name,
        actor: OWNER,
    };
    insert_material(db, &material, &sha, size, &origin.text, false)?;
    Ok(id)
}

fn reuse_blob(store: &Store, blob: Blob, sha: Option<String>) -> Result<(String, i64)> {
    let size = i64::try_from(blob.size()?).map_err(Problem::internal)?;
    let digest = match blob {
        Blob::Disk(_) => sha.ok_or_else(|| Problem::missing("缺少原件摘要。"))?,
        Blob::Legacy(data) => store.publish(store.stage(data.as_ref())?)?,
    };
    Ok((digest, size))
}

fn title(prompt: &str, suffix: &str, extension: &str) -> String {
    let stem: String = prompt
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c))
        .take(40)
        .collect();
    let stem = stem.trim().trim_end_matches(['.', ' ']);
    if stem.is_empty() {
        format!("对话{suffix}.{extension}")
    } else {
        format!("{stem}-{suffix}.{extension}")
    }
}
