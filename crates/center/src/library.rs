use std::{
    borrow::Cow,
    io::{self, Read},
    path::Path,
};

use encoding_rs::{GB18030, UTF_16BE, UTF_16LE};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{
    Value, json,
    ser::{Formatter, Serializer},
};
use uuid::Uuid;

use crate::{
    auth::{self, Device},
    dot,
    error::{Problem, Result},
    jobs::{self, Artifact},
    storage::{Blob, StagedBlob, Store, now, select, write_transaction},
    validate::{MAX_INPUT, bounded, decode, identifier, optional_text, uuid},
};

const MAX_TEXT: usize = 180_000;
const OWNER: &str = "本人";
const TEXT_EXTENSIONS: [&str; 12] = [
    "txt", "md", "csv", "tsv", "json", "yaml", "yml", "log", "py", "toml", "tex", "xml",
];

pub(crate) mod chat_materials;
pub(crate) mod ocr;
mod office;

pub(crate) fn filename(value: &Value) -> Result<&str> {
    let name = bounded(value, 220, false)?;
    if matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(Problem::bad("请输入有效的文件名。"));
    }
    Ok(name)
}

pub(crate) fn extract_text(name: &str, data: &[u8]) -> String {
    extract(name, data, true)
}

fn extract(name: &str, data: &[u8], allow_ocr: bool) -> String {
    let extension = Path::new(name)
        .extension()
        .and_then(|suffix| suffix.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "docx" | "xlsx" | "pptx" => office::extract(&extension, data).unwrap_or_default(),
        "pdf" => pdf_text(data, allow_ocr).unwrap_or_default(),
        "html" | "htm" => html_text(data),
        extension if TEXT_EXTENSIONS.contains(&extension) => decode_text(data)
            .map(|text| text.chars().take(MAX_TEXT).collect())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn decode_text(data: &[u8]) -> Option<Cow<'_, str>> {
    let text = if let Some(contents) = data.strip_prefix(b"\xff\xfe") {
        UTF_16LE.decode_without_bom_handling_and_without_replacement(contents)
    } else if let Some(contents) = data.strip_prefix(b"\xfe\xff") {
        UTF_16BE.decode_without_bom_handling_and_without_replacement(contents)
    } else {
        let bytes = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        std::str::from_utf8(bytes)
            .ok()
            .map(Cow::Borrowed)
            .or_else(|| GB18030.decode_without_bom_handling_and_without_replacement(bytes))
    };
    text.filter(|value| !value.contains('\0'))
}

fn html_text(data: &[u8]) -> String {
    decode_text(data)
        .and_then(|document| {
            html2text::config::plain()
                .raw_mode(true)
                .link_footnotes(false)
                .allow_width_overflow()
                .string_from_read(document.as_bytes(), 4096)
                .ok()
        })
        .map(|text| text.trim().chars().take(MAX_TEXT).collect())
        .unwrap_or_default()
}

fn pdf_text(data: &[u8], allow_ocr: bool) -> Option<String> {
    let document = lopdf::Document::load_mem(data).ok()?;
    let mut contents = String::new();
    let mut remaining = MAX_TEXT;
    let mut scanner = None;
    for page in document.get_pages().into_keys().take(100) {
        let mut text = document.extract_text(&[page]).unwrap_or_default();
        if allow_ocr
            && text.trim().is_empty()
            && let Some(scanner) = scanner.get_or_insert_with(|| ocr::Scanner::new(data))
            && let Some(scanned) = scanner.recognize(page)
        {
            text = format!("第 {page} 页扫描文字\n{scanned}");
        }
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if !contents.is_empty() {
            contents.push('\n');
            remaining -= 1;
        }
        for character in text.chars().take(remaining) {
            contents.push(character);
            remaining -= 1;
        }
        if remaining == 0 {
            break;
        }
    }
    Some(contents)
}

pub(crate) fn extract_pdf_page(data: &[u8], page: u32) -> Result<String> {
    let document =
        lopdf::Document::load_mem(data).map_err(|_| Problem::bad("无法解析这份 PDF。"))?;
    if !document.get_pages().contains_key(&page) {
        return Err(Problem::missing("未找到这页 PDF。"));
    }
    Ok(document.extract_text(&[page]).unwrap_or_default())
}

#[derive(Serialize)]
pub(crate) struct Project {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) ai_write: u8,
}

pub(crate) fn projects(db: &Connection) -> Result<Vec<Project>> {
    select(
        db,
        "SELECT id,name,ai_write FROM projects ORDER BY created,id",
        &[],
        project_row,
    )
}

fn project_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        ai_write: row.get(2)?,
    })
}

pub(crate) fn project_info(db: &Connection, id: &str) -> Result<Project> {
    db.query_row(
        "SELECT id,name,ai_write FROM projects WHERE id=?1",
        [id],
        project_row,
    )
    .optional()?
    .ok_or_else(|| Problem::missing("未找到项目。"))
}

pub(crate) fn create_project(db: &mut Connection, body: &Value) -> Result<Value> {
    let id = uuid(&body["id"])?;
    let name = bounded(&body["name"], 100, false)?;
    let tx = write_transaction(db)?;
    tx.execute(
        "INSERT INTO projects(id,name,created) VALUES (?1,?2,?3) ON CONFLICT(id) DO NOTHING",
        params![id, name, now()],
    )?;
    if project_info(&tx, &id)?.name != name {
        return Err(Problem::conflict("项目编号已被其他内容使用。"));
    }
    tx.commit()?;
    Ok(json!({"id":id}))
}

pub(crate) fn delete_empty_project(db: &mut Connection, project: &str) -> Result<()> {
    let id = identifier(project)?;
    let tx = write_transaction(db)?;
    let (ordinary, archived): (i64, i64) = tx.query_row(
        "WITH assigned(id) AS (
            SELECT id FROM conversation_projects WHERE project=?1
            UNION
            SELECT j.conversation FROM jobs j
            LEFT JOIN conversation_projects c ON c.id=j.conversation
            WHERE j.project=?1 AND c.id IS NULL AND j.kind<>'followup'
        )
        SELECT count(*) FILTER (WHERE a.id IS NULL), count(*) FILTER (WHERE a.id IS NOT NULL)
        FROM assigned LEFT JOIN conversation_archives a ON a.id=assigned.id",
        [&id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if ordinary + archived > 0 {
        let message = match (ordinary, archived) {
            (0, archived) => format!(
                "项目还有 {archived} 段归档对话。请在侧栏打开「归档对话」，将它们移出项目。"
            ),
            (ordinary, 0) => format!("项目还有 {ordinary} 段普通对话。请先将它们移出项目。"),
            (ordinary, archived) => format!(
                "项目还有 {ordinary} 段普通对话和 {archived} 段归档对话。请先将它们移出项目。"
            ),
        };
        return Err(Problem::conflict(message));
    }
    let unfinished: i64 = tx.query_row(
        "SELECT count(*) FROM jobs j WHERE (j.project=?1 OR j.dot_project=?1)
            AND j.status IN ('queued','running')
            AND NOT EXISTS(SELECT 1 FROM job_retries r WHERE r.original=j.id)",
        [&id],
        |row| row.get(0),
    )?;
    if unfinished > 0 {
        return Err(Problem::conflict(format!(
            "项目还有 {unfinished} 个排队或执行中的任务。请在原对话等待任务完成或停止回复。"
        )));
    }
    let has_materials: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM materials WHERE project=?1 AND status<>'purged')",
        [&id],
        |row| row.get(0),
    )?;
    if has_materials {
        return Err(Problem::conflict(
            "请先删除项目资料，并清空此项目的资料回收站。",
        ));
    }
    let has_project_records: bool = tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM project_notes WHERE project=?1
            UNION ALL SELECT 1 FROM project_sources WHERE project=?1
            UNION ALL SELECT 1 FROM project_watches WHERE project=?1
            UNION ALL SELECT 1 FROM dot_follows WHERE project=?1
            UNION ALL SELECT 1 FROM dot_checks WHERE project=?1
            UNION ALL SELECT 1 FROM dot_updates WHERE project=?1
        )",
        [&id],
        |row| row.get(0),
    )?;
    if has_project_records {
        return Err(Problem::conflict(
            "该项目仍有外部来源、跟进或历史记录，不能作为空项目删除。",
        ));
    }
    tx.execute("DELETE FROM projects WHERE id=?1", [&id])?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn set_access(db: &Connection, project: &str, body: &Value) -> Result<Value> {
    let project = identifier(project)?;
    let ai_write = body["ai_write"]
        .as_bool()
        .ok_or_else(|| Problem::bad("请选择项目 AI 的资料权限。"))?;
    if db.execute(
        "UPDATE projects SET ai_write=?1 WHERE id=?2",
        params![ai_write, project],
    )? == 0
    {
        return Err(Problem::missing("未找到项目。"));
    }
    Ok(json!({"ai_write":ai_write}))
}

#[derive(Serialize)]
pub(crate) struct Material {
    id: String,
    project: String,
    name: String,
    sha: String,
    bytes: i64,
    actor: String,
    revision: i64,
    status: String,
    text_length: i64,
}

pub(crate) fn inventory(db: &Connection) -> Result<Vec<Material>> {
    select(
        db,
        "SELECT id,project,name,sha,bytes,actor,revision,status,length(extracted) FROM materials
        WHERE status IN ('active','trash') ORDER BY created DESC,id",
        &[],
        |row| {
            Ok(Material {
                id: row.get(0)?,
                project: row.get(1)?,
                name: row.get(2)?,
                sha: row.get(3)?,
                bytes: row.get(4)?,
                actor: row.get(5)?,
                revision: row.get(6)?,
                status: row.get(7)?,
                text_length: row.get(8)?,
            })
        },
    )
}

pub(crate) fn material_action(
    store: &Store,
    db: &mut Connection,
    project: &str,
    body: &Value,
) -> Result<Value> {
    let project = identifier(project)?;
    let id = uuid(&body["id"])?;
    let action = body["action"]
        .as_str()
        .ok_or_else(|| Problem::bad("请选择资料操作。"))?;
    if action == "replace" {
        let name = filename(&body["name"])?;
        let base = revision(body["revision"].as_i64())?;
        let data = decode(&body["data"], MAX_INPUT)?;
        let staged = store.stage(&data)?;
        let extracted = extract_text(name, &data);
        let tx = write_transaction(db)?;
        let target = NewMaterial {
            id: &id,
            project: &project,
            name,
            actor: OWNER,
        };
        let result = replace(store, &tx, &target, base, staged, &extracted)?;
        tx.commit()?;
        return Ok(result);
    }
    if action == "upload" {
        project_info(db, &project)?;
        let name = filename(&body["name"])?;
        let data = decode(&body["data"], MAX_INPUT)?;
        let blob = store.stage(&data)?;
        let new = NewMaterial {
            id: &id,
            project: &project,
            name,
            actor: OWNER,
        };
        if existing_material(db, &new, &blob.sha)? {
            return Ok(new.receipt());
        }
        let extracted = extract_text(name, &data);
        let tx = write_transaction(db)?;
        project_info(&tx, &project)?;
        let result = put(store, &tx, &new, blob, &extracted)?;
        tx.commit()?;
        return Ok(result);
    }
    let tx = write_transaction(db)?;
    let (result, purged) = modify(&tx, &project, &id, action, body, OWNER)?;
    tx.commit()?;
    if purged.is_some() && store.reclaim_purged().is_err() {
        eprintln!("已清除资料记录，原件清理将于下次启动重试。");
    }
    Ok(result)
}

fn revision(value: Option<i64>) -> Result<i64> {
    value
        .filter(|value| *value > 0 && *value < i64::MAX)
        .ok_or_else(|| Problem::bad("请选择要更新的资料版本。"))
}

pub(crate) struct ContentUpload {
    project: String,
    id: String,
    name: String,
    revision: Option<i64>,
}

impl ContentUpload {
    pub(crate) fn new(project: &str, id: &str, name: String, base: Option<i64>) -> Result<Self> {
        let value = Value::String(name);
        Ok(Self {
            project: identifier(project)?,
            id: identifier(id)?,
            name: filename(&value)?.to_owned(),
            revision: base.map(|base| revision(Some(base))).transpose()?,
        })
    }

    pub(crate) fn validate_project(&self, db: &Connection) -> Result<()> {
        project_info(db, &self.project)?;
        Ok(())
    }

    pub(crate) fn commit(
        self,
        store: &Store,
        db: &mut Connection,
        staged: StagedBlob,
    ) -> Result<Value> {
        let extracted = staged
            .read_small(MAX_INPUT as u64)?
            .map_or_else(String::new, |data| extract_text(&self.name, &data));
        let tx = write_transaction(db)?;
        self.validate_project(&tx)?;
        let target = NewMaterial {
            id: &self.id,
            project: &self.project,
            name: &self.name,
            actor: OWNER,
        };
        let result = if let Some(base) = self.revision {
            replace(store, &tx, &target, base, staged, &extracted)?
        } else {
            put(store, &tx, &target, staged, &extracted)?;
            tx.query_row(
                "SELECT name,sha,bytes,revision,status FROM materials WHERE id=?1 AND project=?2",
                params![self.id, self.project],
                |row| Ok(json!({"id":self.id,"name":row.get::<_, String>(0)?,"sha":row.get::<_, String>(1)?,
                    "bytes":row.get::<_, i64>(2)?,"revision":row.get::<_, i64>(3)?,"status":row.get::<_, String>(4)?})),
            )?
        };
        tx.commit()?;
        Ok(result)
    }
}

struct NewMaterial<'a> {
    id: &'a str,
    project: &'a str,
    name: &'a str,
    actor: &'a str,
}

fn replace(
    store: &Store,
    db: &Connection,
    material: &NewMaterial<'_>,
    base: i64,
    staged: StagedBlob,
    extracted: &str,
) -> Result<Value> {
    let (rev, old_sha, old_name, old_bytes): (i64, String, String, i64) = db.query_row(
        "SELECT revision,sha,name,bytes FROM materials WHERE project=?1 AND id=?2 AND status='active'",
        params![material.project,material.id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
    ).optional()?.ok_or_else(|| Problem::missing("当前项目中没有这份可更新的资料。"))?;
    if rev == base + 1 && old_sha == staged.sha && old_name == material.name {
        return Ok(
            json!({"id":material.id,"revision":rev,"sha":old_sha,"name":old_name,"bytes":old_bytes,"status":"active"}),
        );
    }
    if rev != base {
        return Err(Problem::conflict("资料版本已变化，请刷新后再更新。"));
    }
    let bytes = i64::try_from(staged.length).map_err(Problem::internal)?;
    let sha = store.publish(staged)?;
    db.execute("UPDATE materials SET name=?1,sha=?2,bytes=?3,body=NULL,extracted=?4,actor=?5,revision=revision+1 WHERE id=?6",
        params![material.name,sha,bytes,extracted,material.actor,material.id])?;
    dot::index_material(
        db,
        material.project,
        material.id,
        material.name,
        &sha,
        extracted,
        base + 1,
    )?;
    Ok(
        json!({"id":material.id,"name":material.name,"revision":base+1,"sha":sha,"bytes":bytes,"status":"active"}),
    )
}

pub(crate) fn job_output(
    store: &Store,
    db: &Connection,
    project: &str,
    job: &str,
    name: &str,
    data: &[u8],
    actor: &str,
) -> Result<()> {
    let id = Uuid::new_v4().to_string();
    let contents = extract(name, data, false);
    let material = NewMaterial {
        id: &id,
        project,
        name,
        actor,
    };
    put_with_status(store, db, &material, store.stage(data)?, &contents, true)?;
    db.execute(
        "INSERT INTO job_outputs(job,material) VALUES(?1,?2)",
        params![job, id],
    )?;
    Ok(())
}

pub(crate) fn streamed_job_output(
    store: &Store,
    db: &Connection,
    project: &str,
    job: &str,
    name: &str,
    actor: &str,
    original: (&str, i64),
) -> Result<()> {
    let (sha, bytes) = original;
    let id = Uuid::new_v4().to_string();
    let missing = || Problem::conflict("回传的产物原件与已上传内容不一致。");
    let Some(Blob::Disk(file)) = store.blob(Some(sha), None)? else {
        return Err(missing());
    };
    let size = u64::try_from(bytes).map_err(Problem::internal)?;
    if file.metadata()?.len() != size {
        return Err(missing());
    }
    let extracted = if size <= MAX_INPUT as u64 {
        let mut data = Vec::new();
        file.take(MAX_INPUT as u64 + 1).read_to_end(&mut data)?;
        if data.len() as u64 != size {
            return Err(missing());
        }
        extract(name, &data, false)
    } else {
        String::new()
    };
    let material = NewMaterial {
        id: &id,
        project,
        name,
        actor,
    };
    insert_material(db, &material, sha, bytes, &extracted, true)?;
    db.execute(
        "INSERT INTO job_outputs(job,material) VALUES(?1,?2)",
        params![job, id],
    )?;
    Ok(())
}

impl NewMaterial<'_> {
    fn receipt(&self) -> Value {
        json!({"id":self.id,"name":self.name})
    }
}

fn existing_material(db: &Connection, material: &NewMaterial<'_>, sha: &str) -> Result<bool> {
    let existing = db
        .query_row(
            "SELECT project,original_name,sha FROM materials WHERE id=?1",
            [material.id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((project, name, hash)) = existing {
        if project != material.project || name != material.name || hash != sha {
            return Err(Problem::conflict("资料编号已用于其他内容。"));
        }
        return Ok(true);
    }
    Ok(false)
}

fn put(
    store: &Store,
    db: &Connection,
    material: &NewMaterial<'_>,
    blob: StagedBlob,
    extracted: &str,
) -> Result<Value> {
    put_with_status(store, db, material, blob, extracted, false)
}

fn put_with_status(
    store: &Store,
    db: &Connection,
    material: &NewMaterial<'_>,
    blob: StagedBlob,
    extracted: &str,
    pending: bool,
) -> Result<Value> {
    if !existing_material(db, material, &blob.sha)? {
        let bytes = i64::try_from(blob.length).map_err(Problem::internal)?;
        let digest = store.publish(blob)?;
        insert_material(db, material, &digest, bytes, extracted, pending)?;
    }
    let mut receipt = material.receipt();
    if pending {
        receipt["status"] = json!("pending");
    }
    Ok(receipt)
}

fn insert_material(
    db: &Connection,
    material: &NewMaterial<'_>,
    digest: &str,
    bytes: i64,
    extracted: &str,
    pending: bool,
) -> Result<()> {
    db.execute(
        "INSERT INTO materials(id,project,original_name,name,sha,bytes,extracted,actor,created,status)
            VALUES (?1,?2,?3,?3,?4,?5,?6,?7,?8,?9)",
        params![
            material.id,
            material.project,
            material.name,
            digest,
            bytes,
            extracted,
            material.actor,
            now(),
            if pending { "pending" } else { "active" }
        ],
    )?;
    if pending {
        return Ok(());
    }
    dot::index_material(
        db,
        material.project,
        material.id,
        material.name,
        digest,
        extracted,
        1,
    )
}

fn modify(
    db: &Connection,
    project: &str,
    id: &str,
    action: &str,
    body: &Value,
    actor: &str,
) -> Result<(Value, Option<String>)> {
    let (name, status, revision, sha) = db
        .query_row(
            "SELECT name,status,revision,sha FROM materials
        WHERE id=?1 AND project=?2 AND status<>'purged'",
            params![id, project],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| Problem::missing("当前项目中没有这份资料。"))?;
    if body["revision"].as_i64() != Some(revision) {
        return Err(Problem::conflict("资料已有变化，请刷新后重试。"));
    }
    let (name, status) = match (action, status.as_str()) {
        ("rename", "active") => (filename(&body["name"])?, "active"),
        ("trash", "active") => (name.as_str(), "trash"),
        ("restore", "trash") => (name.as_str(), "active"),
        ("purge", "trash") if actor == OWNER => (name.as_str(), "purged"),
        _ => return Err(Problem::conflict("当前状态不支持此操作。")),
    };
    db.execute(
        "UPDATE materials SET name=?1,status=?2,actor=?3,revision=revision+1,
        body=CASE WHEN ?2='purged' THEN NULL ELSE body END,
        extracted=CASE WHEN ?2='purged' THEN '' ELSE extracted END WHERE id=?4",
        params![name, status, actor, id],
    )?;
    Ok((
        json!({"id":id,"name":name,"revision":revision+1,"status":status}),
        (status == "purged").then_some(sha),
    ))
}

pub(crate) fn download(
    store: &Store,
    db: &Connection,
    project: &str,
    id: &str,
) -> Result<Artifact> {
    let id = identifier(id)?;
    let project = identifier(project)?;
    let missing = || Problem::missing("这份资料当前不可下载。");
    let (name, sha, legacy) = db
        .query_row(
            "SELECT name,sha,body FROM materials WHERE id=?1 AND project=?2 AND status='active'",
            params![id, project],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(missing)?;
    let file = store.blob(Some(&sha), legacy)?.ok_or_else(missing)?;
    Artifact::whole(file, name, "application/octet-stream")
}

struct Grant {
    job: String,
    project: String,
    manage: bool,
    chat: bool,
}

fn job_grant(db: &Connection, device: &Device, body: &Value) -> Result<Grant> {
    let no_access = || Problem::forbidden("当前任务没有该项目的资料权限。");
    let job = jobs::live_job(db, device, body)?;
    Ok(Grant {
        job: job.id,
        project: job.project.ok_or_else(no_access)?,
        manage: job.manage_files,
        chat: job.kind == "chat",
    })
}

pub(crate) fn tool(
    store: &Store,
    db: &mut Connection,
    device: &Device,
    body: &Value,
) -> Result<Value> {
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let grant = job_grant(&tx, device, body)?;
    let args = body
        .get("arguments")
        .filter(|value| value.is_object())
        .ok_or_else(|| Problem::bad("工具参数应为对象。"))?;
    let action = body["tool"]
        .as_str()
        .ok_or_else(|| Problem::bad("工具名称无效。"))?;
    let response = match action {
        "find_materials" => find(&tx, &grant.project, args)?,
        "project_conversations" if grant.chat => {
            crate::project_history::conversation_context(&tx, &grant.project, args)?
        }
        "read_material" => {
            let id = uuid(&args["id"])?;
            let mut document = MaterialText::load(&tx, &grant.project, &id)?;
            if document.can_extract_saved_text() {
                tx.commit()?;
                document.extracted = document.extract_saved_text(store, db, &grant.project, &id)?;
                let tx = write_transaction(db)?;
                device.authenticate(&tx)?;
                let checked = job_grant(&tx, device, body)?;
                if checked.project != grant.project
                    || !document.is_current(&tx, &checked.project, &id)?
                {
                    return Err(material_changed());
                }
                let result = read(&tx, &checked, args, &id, &document)?;
                tx.commit()?;
                return Ok(result);
            }
            read(&tx, &grant, args, &id, &document)?
        }
        "save_note" => write_tool(store, &tx, &grant, body, action, args)?,
        "rename_material" | "remove_material"
            if grant.manage && project_info(&tx, &grant.project)?.ai_write != 0 =>
        {
            write_tool(store, &tx, &grant, body, action, args)?
        }
        _ => return Err(Problem::forbidden("本次任务未获准执行此资料操作。")),
    };
    tx.commit()?;
    Ok(response)
}

fn offset(args: &Value) -> Result<i64> {
    args.get("offset").map_or(Ok(0), |value| {
        value
            .as_i64()
            .filter(|value| *value >= 0)
            .ok_or_else(|| Problem::bad("起始位置无效。"))
    })
}

fn find(db: &Connection, project: &str, args: &Value) -> Result<Value> {
    let query = optional_text(args, "query", 200)?;
    let start = offset(args)?;
    let mut rows = select(db, "SELECT id,name,revision,length(extracted) FROM materials WHERE project=?1 AND status='active'
        AND (instr(lower(name),lower(?2)) OR instr(lower(extracted),lower(?2))) ORDER BY created DESC,id LIMIT 26 OFFSET ?3",
        &[&project,&query,&start], |row| Ok(json!({"id":row.get::<_, String>(0)?,"name":row.get::<_, String>(1)?,
            "revision":row.get::<_, i64>(2)?,"text_length":row.get::<_, i64>(3)?})))?;
    let next = (rows.len() > 25).then(|| start.saturating_add(25));
    rows.truncate(25);
    Ok(json!({"files":rows,"next_offset":next}))
}

struct MaterialText {
    name: String,
    sha: String,
    extracted: String,
    revision: i64,
    bytes: i64,
}

fn material_changed() -> Problem {
    Problem::conflict("资料版本已变化，请重新读取。")
}

impl MaterialText {
    fn load(db: &Connection, project: &str, id: &str) -> Result<Self> {
        db.query_row(
            "SELECT name,sha,extracted,revision,bytes FROM materials
             WHERE id=?1 AND project=?2 AND status='active'",
            params![id, project],
            |row| {
                Ok(Self {
                    name: row.get(0)?,
                    sha: row.get(1)?,
                    extracted: row.get(2)?,
                    revision: row.get(3)?,
                    bytes: row.get(4)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| Problem::missing("本项目中找不到这份可读资料。"))
    }

    fn can_extract_saved_text(&self) -> bool {
        self.extracted.is_empty()
            && (1..=MAX_INPUT as i64).contains(&self.bytes)
            && Path::new(&self.name)
                .extension()
                .and_then(|suffix| suffix.to_str())
                .is_some_and(|suffix| {
                    ["xlsx", "pptx", "html", "htm"]
                        .iter()
                        .any(|format| suffix.eq_ignore_ascii_case(format))
                })
    }

    fn extract_saved_text(
        &self,
        store: &Store,
        db: &Connection,
        project: &str,
        id: &str,
    ) -> Result<String> {
        let original = crate::project_history::version(store, db, project, id, self.revision)?;
        let mismatch = || Problem::conflict("资料原件与保存的版本不一致。");
        if original.length != self.bytes as u64 || original.name != self.name {
            return Err(mismatch());
        }
        let document = match original.blob {
            Blob::Disk(file) => {
                let mut data = Vec::new();
                file.take(self.bytes as u64 + 1).read_to_end(&mut data)?;
                Cow::Owned(data)
            }
            Blob::Legacy(ref data) => Cow::Borrowed(data.as_ref()),
        };
        if document.len() as i64 != self.bytes || auth::digest(&document) != self.sha {
            return Err(mismatch());
        }
        Ok(extract(&self.name, &document, false))
    }

    fn is_current(&self, db: &Connection, project: &str, id: &str) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM materials WHERE id=?1 AND project=?2 AND revision=?3
              AND sha=?4 AND name=?5 AND bytes=?6 AND status='active')",
            params![id, project, self.revision, self.sha, self.name, self.bytes],
            |row| row.get(0),
        )?)
    }
}

fn read(
    db: &Connection,
    grant: &Grant,
    args: &Value,
    id: &str,
    document: &MaterialText,
) -> Result<Value> {
    let MaterialText {
        name,
        sha,
        extracted,
        revision,
        ..
    } = document;
    let mut start = usize::try_from(offset(args)?).map_err(|_| Problem::bad("起始位置无效。"))?;
    let query = optional_text(args, "query", 200)?;
    if !query.is_empty() {
        let folded = extracted.to_lowercase();
        let Some((begin, _)) = folded.char_indices().nth(start) else {
            return Ok(json!({"name":name,"found":false}));
        };
        let Some(hit) = folded[begin..].find(&query.to_lowercase()) else {
            return Ok(json!({"name":name,"found":false}));
        };
        start = start.max(folded[..begin + hit].chars().count().saturating_sub(200));
    }
    if extracted.is_empty() {
        return Ok(json!({"name":name,"text":"","status":"仅保存原件，尚无可读正文。"}));
    }
    let mut slice = extracted.chars().skip(start);
    let text: String = slice.by_ref().take(5000).collect();
    if !text.is_empty() {
        record_read(db, &grant.job, id, name, sha, *revision)?;
    }
    let next = slice.next().map(|_| start + text.chars().count());
    Ok(
        json!({"name":name,"sha":sha,"revision":revision,"text":text,"offset":start,"next_offset":next}),
    )
}

pub(crate) fn record_read(
    db: &Connection,
    job: &str,
    material: &str,
    name: &str,
    sha: &str,
    revision: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO material_reads(job,material,name,sha,revision) VALUES (?1,?2,?3,?4,?5)
        ON CONFLICT(job,material,sha,revision) DO NOTHING",
        params![job, material, name, sha, revision],
    )?;
    Ok(())
}

fn write_tool(
    store: &Store,
    db: &Connection,
    grant: &Grant,
    body: &Value,
    action: &str,
    args: &Value,
) -> Result<Value> {
    let call = bounded(&body["call_id"], 200, false)?;
    let signature = tool_signature(action, args)?;
    let receipt = db
        .query_row(
            "SELECT signature,receipt FROM material_writes WHERE job=?1 AND call_id=?2",
            params![grant.job, call],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((saved, receipt)) = receipt {
        if saved != signature {
            return Err(Problem::conflict("工具请求编号重复。"));
        }
        return Ok(serde_json::from_str(&receipt)?);
    }
    let result = if action == "save_note" {
        let id = Uuid::new_v4().to_string();
        let provided = filename(&args["name"])?;
        let mut name = provided.to_owned();
        if !name.to_ascii_lowercase().ends_with(".md")
            && !name.to_ascii_lowercase().ends_with(".txt")
        {
            if name.chars().count() > 217 {
                return Err(Problem::bad("笔记文件名超出长度限制。"));
            }
            name.push_str(".md");
        }
        let text = bounded(&args["text"], 40_000, false)?;
        let material = NewMaterial {
            id: &id,
            project: &grant.project,
            name: &name,
            actor: "AI",
        };
        let result = put_with_status(
            store,
            db,
            &material,
            store.stage(text.as_bytes())?,
            text,
            true,
        )?;
        db.execute(
            "INSERT OR IGNORE INTO job_outputs(job,material) VALUES(?1,?2)",
            params![grant.job, id],
        )?;
        result
    } else {
        let choice = if action == "rename_material" {
            "rename"
        } else {
            "trash"
        };
        modify(db, &grant.project, &uuid(&args["id"])?, choice, args, "AI")?.0
    };
    db.execute(
        "INSERT INTO material_writes(job,call_id,signature,receipt) VALUES (?1,?2,?3,?4)",
        params![grant.job, call, signature, serde_json::to_string(&result)?],
    )?;
    Ok(result)
}

// Match the Python prototype's stored tool signatures when finishing a migrated lease.
fn tool_signature(action: &str, args: &Value) -> Result<String> {
    struct PythonSpacing;

    impl Formatter for PythonSpacing {
        fn begin_array_value<W: io::Write + ?Sized>(
            &mut self,
            writer: &mut W,
            first: bool,
        ) -> io::Result<()> {
            if !first {
                writer.write_all(b", ")?;
            }
            Ok(())
        }
        fn begin_object_key<W: io::Write + ?Sized>(
            &mut self,
            writer: &mut W,
            first: bool,
        ) -> io::Result<()> {
            if !first {
                writer.write_all(b", ")?;
            }
            Ok(())
        }
        fn begin_object_value<W: io::Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
            writer.write_all(b": ")
        }
    }

    let mut data = json!([action, args]);
    data.sort_all_objects();
    let mut formatter = Serializer::with_formatter(Vec::new(), PythonSpacing);
    data.serialize(&mut formatter)?;
    Ok(auth::digest(&formatter.into_inner()))
}
