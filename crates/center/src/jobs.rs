use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Cursor, Read, Seek},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipArchive};

use crate::{
    auth::{self, Device},
    dot,
    error::{Problem, Result},
    library, search,
    storage::{Blob, Store, now, select, write_transaction},
    validate::{MAX_INPUT, MAX_RESULT, bounded, decode, identifier, optional_text, uuid},
};

const ONLINE_FOR: f64 = 35.0;
const PROVIDERS: [&str; 2] = ["deepseek", "minimax"];
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Serialize)]
struct Settings {
    models: BTreeMap<String, String>,
    default: String,
}

fn settings(db: &Connection) -> Result<Settings> {
    let models: String =
        db.query_row("SELECT value FROM settings WHERE key='models'", [], |row| {
            row.get(0)
        })?;
    let default = db.query_row(
        "SELECT value FROM settings WHERE key='default'",
        [],
        |row| row.get(0),
    )?;
    Ok(Settings {
        models: serde_json::from_str(&models)?,
        default,
    })
}

pub(crate) fn configure(db: &mut Connection, body: &Value) -> Result<Value> {
    let invalid = || Problem::bad("未知的 AI 连接。");
    let default = body["default"]
        .as_str()
        .filter(|provider| PROVIDERS.contains(provider))
        .ok_or_else(invalid)?;
    let models = body["models"]
        .as_object()
        .filter(|models| models.len() == PROVIDERS.len())
        .ok_or_else(invalid)?;
    let mut values = BTreeMap::new();
    for provider in PROVIDERS {
        values.insert(
            provider,
            bounded(models.get(provider).ok_or_else(invalid)?, 120, true)?,
        );
    }
    let tx = write_transaction(db)?;
    tx.execute(
        "UPDATE settings SET value=?1 WHERE key='models'",
        [serde_json::to_string(&values)?],
    )?;
    tx.execute(
        "UPDATE settings SET value=?1 WHERE key='default'",
        [default],
    )?;
    tx.commit()?;
    Ok(json!({"ok": true}))
}

#[derive(Serialize)]
struct Source {
    id: String,
    name: String,
    sha: String,
}

#[derive(Serialize)]
struct Job {
    id: String,
    conversation: String,
    created: f64,
    prompt: String,
    kind: String,
    target: String,
    provider: String,
    model: String,
    status: String,
    touched: Option<f64>,
    project: Option<String>,
    filename: Option<String>,
    message: String,
    actual_model: String,
    provider_request: String,
    pages: u32,
    result_sha256: String,
    archived: bool,
    sources: Vec<Source>,
}

pub(crate) fn state(db: &mut Connection) -> Result<Value> {
    let clock = now();
    let tx = db.transaction()?;
    let Settings { models, default } = settings(&tx)?;
    let projects = library::projects(&tx)?;
    let materials = library::inventory(&tx)?;
    let watches = dot::watches(&tx)?;
    let notices = dot::notices(&tx)?;
    let conversations = search::conversations(&tx)?;
    let mut sources: HashMap<String, Vec<Source>> = HashMap::new();
    let mut read_statement =
        tx.prepare("SELECT job,material,name,sha FROM material_reads ORDER BY rowid")?;
    for row in read_statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            Source {
                id: row.get(1)?,
                name: row.get(2)?,
                sha: row.get(3)?,
            },
        ))
    })? {
        let (id, source) = row?;
        sources.entry(id).or_default().push(source);
    }
    let devices = select(
        &tx,
        "SELECT id,seen,caps FROM devices ORDER BY id='center' DESC,id",
        &[],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, f64>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    let mut device_state = if devices.first().is_some_and(|(id, _, _)| id == "center") {
        Vec::with_capacity(devices.len())
    } else {
        vec![json!({"id":"center","online":false,"caps":[]})]
    };
    for (id, seen, caps) in devices {
        device_state.push(json!({"id":id,"online":clock - seen < ONLINE_FOR,"caps":serde_json::from_str::<Vec<String>>(&caps)?}));
    }
    let jobs = select(&tx, "SELECT j.id,j.conversation,j.created,j.prompt,j.kind,j.target,j.provider,j.model,j.status,j.touched,
            j.project,j.filename,j.message,j.actual_model,j.provider_request,j.pages,j.result_sha256,a.id IS NOT NULL
            FROM jobs j LEFT JOIN conversation_archives a ON a.id=j.conversation ORDER BY j.created DESC,j.id", &[], |row| {
        let id = row.get(0)?;
        let touched: Option<f64> = row.get(9)?;
        let mut status: String = row.get(8)?;
        if status == "running" && touched.is_none_or(|time| clock - time >= ONLINE_FOR) {
            status = "uncertain".into();
        }
        let sources = sources.remove(&id).unwrap_or_default();
        Ok(Job {
            id, conversation: row.get(1)?, created: row.get(2)?, prompt: row.get(3)?, kind: row.get(4)?,
            target: row.get(5)?, provider: row.get(6)?, model: row.get(7)?, status, touched,
            project: row.get(10)?, filename: row.get(11)?, message: row.get(12)?, actual_model: row.get(13)?,
            provider_request: row.get(14)?, pages: row.get(15)?, result_sha256: row.get(16)?, archived: row.get(17)?, sources,
        })
    })?;
    Ok(
        json!({"models":models,"default":default,"projects":projects,"materials":materials,"devices":device_state,
            "jobs":jobs,"watches":watches,"notices":notices,"conversations":conversations}),
    )
}

pub(crate) fn submit(store: &Store, db: &mut Connection, mut body: Value) -> Result<Value> {
    let id = uuid(&body["id"])?;
    body.sort_all_objects();
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &body)?;
    let fingerprint = format!("{:x}", digest.finalize());
    if previously_submitted(db, &id, &fingerprint)? {
        return Ok(json!({"id":id}));
    }
    let prompt = bounded(&body["prompt"], 12_000, false)?;
    let kind = body["kind"]
        .as_str()
        .filter(|kind| matches!(*kind, "chat" | "pdf"))
        .ok_or_else(|| Problem::bad("不支持的任务类型。"))?;
    let conversation = optional_id(&body["conversation"])?.unwrap_or_else(|| id.clone());
    let mut project = optional_id(&body["project"])?;
    let (filename, input) = if kind == "pdf" {
        let filename = library::filename(&body["filename"])?;
        let data = decode(&body["pdf"], MAX_INPUT)?;
        if !data[..data.len().min(1024)]
            .windows(5)
            .any(|window| window == b"%PDF-")
        {
            return Err(Problem::bad("附件不是可识别的 PDF。"));
        }
        (Some(filename), Some(store.stage(&data)?))
    } else {
        (None, None)
    };
    let tx = write_transaction(db)?;
    if previously_submitted(&tx, &id, &fingerprint)? {
        return Ok(json!({"id":id}));
    }
    if conversation != id {
        let parent = tx
            .query_row(
                "SELECT project FROM jobs WHERE conversation=?1 ORDER BY created LIMIT 1",
                [&conversation],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .ok_or_else(|| Problem::missing("未找到要继续的对话。"))?;
        if body.get("project").is_some() && project != parent {
            return Err(Problem::conflict("这段对话属于另一个工作空间。"));
        }
        project = parent;
    }
    let allowed = project
        .as_deref()
        .map(|project| library::project_info(&tx, project))
        .transpose()?;
    let manage = allowed.is_some_and(|p| p.ai_write != 0)
        && body.get("manage_files").is_none_or(|value| value == true);
    let (provider, model, history) = if kind == "chat" {
        let configuration = settings(&tx)?;
        let provider = match &body["provider"] {
            Value::Null => configuration.default.as_str(),
            Value::String(name) if name.is_empty() => configuration.default.as_str(),
            Value::String(name) if PROVIDERS.contains(&name.as_str()) => name,
            _ => return Err(Problem::bad("未知的 AI 连接。")),
        };
        let preference = optional_text(&body, "model", 120)?;
        let model = if preference.is_empty() {
            configuration
                .models
                .get(provider)
                .map_or("", String::as_str)
        } else {
            preference
        };
        if model.is_empty() {
            return Err(Problem::bad("请先设置此连接的模型名称。"));
        }
        (
            provider.to_owned(),
            model.to_owned(),
            history(&tx, &conversation)?,
        )
    } else {
        (String::new(), String::new(), Vec::new())
    };
    let capability = if kind == "pdf" { "pdf" } else { &provider };
    let target = target(&tx, body.get("target"), capability)?;
    let input_sha = input.map(|input| store.publish(input)).transpose()?;
    tx.execute("INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,filename,input_sha,project,manage_files)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![id,fingerprint,conversation,now(),prompt,kind,target,provider,model,serde_json::to_string(&history)?,filename,input_sha,project,manage])?;
    tx.commit()?;
    Ok(json!({"id":id}))
}

fn previously_submitted(db: &Connection, id: &str, fingerprint: &str) -> Result<bool> {
    let old = db
        .query_row("SELECT fingerprint FROM jobs WHERE id=?1", [id], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    match old {
        None => Ok(false),
        Some(old) if old == fingerprint => Ok(true),
        Some(_) => Err(Problem::conflict("同一请求编号已用于其他内容。")),
    }
}

fn optional_id(value: &Value) -> Result<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::String(id) if id.is_empty() => Ok(None),
        _ => uuid(value).map(Some),
    }
}

fn history(db: &Connection, conversation: &str) -> Result<Vec<Value>> {
    let turns = select(
        db,
        "SELECT prompt,message FROM jobs WHERE conversation=?1 AND status='done' ORDER BY created,id",
        &[&conversation],
        |row| {
            Ok([
                json!({"role":"user","content":row.get::<_, String>(0)?}),
                json!({"role":"assistant","content":row.get::<_, String>(1)?}),
            ])
        },
    )?;
    Ok(turns.into_iter().flatten().collect())
}

fn target(db: &Connection, choice: Option<&Value>, capability: &str) -> Result<String> {
    let unavailable = || Problem::conflict("当前没有具备工具或此连接授权的可用执行端。");
    let request = match choice {
        None => "auto",
        Some(value) => value.as_str().ok_or_else(unavailable)?,
    };
    if matches!(request, "auto" | "center") {
        return db.query_row("SELECT id FROM devices WHERE (?1='auto' OR id=?1) AND seen>?2 AND
            EXISTS(SELECT 1 FROM json_each(caps) WHERE value=?3) ORDER BY id='center' DESC,seen DESC,id LIMIT 1",
            params![request,now()-ONLINE_FOR,capability], |row| row.get(0)).optional()?.ok_or_else(unavailable);
    }
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1)",
        [request],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Problem::missing("执行设备未登记。"));
    }
    Ok(request.to_owned())
}

struct Claim {
    id: String,
    kind: String,
    prompt: String,
    provider: String,
    model: String,
    context: String,
    project: Option<String>,
    manage_files: bool,
    filename: Option<String>,
    input_sha: Option<String>,
    input: Option<Vec<u8>>,
}

pub(crate) fn claim(
    store: &Store,
    db: &mut Connection,
    device: &Device,
    body: &Value,
) -> Result<Value> {
    let invalid_caps = || Problem::bad("无效的设备能力。");
    let advertised = body["caps"]
        .as_array()
        .filter(|caps| caps.len() <= 3)
        .ok_or_else(invalid_caps)?;
    let mut capabilities = Vec::new();
    for capability in advertised {
        let capability = capability
            .as_str()
            .filter(|value| *value == "pdf" || PROVIDERS.contains(value))
            .ok_or_else(invalid_caps)?;
        if !capabilities.contains(&capability) {
            capabilities.push(capability);
        }
    }
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let clock = now();
    let caps = serde_json::to_string(&capabilities)?;
    tx.execute(
        "UPDATE devices SET seen=?1,caps=?2 WHERE id=?3",
        params![clock, caps, device.id],
    )?;
    let active = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE target=?1 AND status='running' AND touched>?2)",
        params![device.id, clock - ONLINE_FOR],
        |row| row.get::<_, bool>(0),
    )?;
    if active || capabilities.is_empty() {
        tx.commit()?;
        return Ok(Value::Null);
    }
    let result = tx.query_row("SELECT id,kind,prompt,provider,model,context,project,manage_files,filename,input_sha,input
        FROM jobs WHERE target=?1 AND status='queued' AND (CASE WHEN kind='pdf' THEN 'pdf' ELSE provider END)
        IN (SELECT value FROM json_each(?2)) ORDER BY created,id LIMIT 1", params![device.id,caps], |row| {
        Ok(Claim { id: row.get(0)?, kind: row.get(1)?, prompt: row.get(2)?, provider: row.get(3)?, model: row.get(4)?,
            context: row.get(5)?, project: row.get(6)?, manage_files: row.get(7)?, filename: row.get(8)?, input_sha: row.get(9)?, input: row.get(10)? })
    }).optional()?;
    let Some(job) = result else {
        tx.commit()?;
        return Ok(Value::Null);
    };
    let pdf = store
        .blob(job.input_sha.as_deref(), job.input)?
        .map(Blob::encode)
        .transpose()?;
    let context: Value = serde_json::from_str(&job.context)?;
    let lease = auth::token::<24>()?;
    tx.execute(
        "UPDATE jobs SET status='running',touched=?1,lease=?2 WHERE id=?3",
        params![clock, lease, job.id],
    )?;
    tx.commit()?;
    let mut response = json!({"id":job.id,"lease":lease,"kind":job.kind,"prompt":job.prompt,"provider":job.provider,
        "model":job.model,"context":context,"project":job.project,"manage_files":job.manage_files,"filename":job.filename});
    response["pdf"] = pdf.map_or(Value::Null, Value::String);
    Ok(response)
}

pub(crate) fn pulse(db: &mut Connection, device: &Device, body: &Value) -> Result<Value> {
    let id = uuid(&body["id"])?;
    let lease = bounded(&body["lease"], 128, false)?;
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let clock = now();
    tx.execute(
        "UPDATE devices SET seen=?1 WHERE id=?2",
        params![clock, device.id],
    )?;
    tx.execute("UPDATE jobs SET touched=?1 WHERE id=?2 AND target=?3 AND lease=?4 AND status='running'
        AND NOT EXISTS(SELECT 1 FROM jobs AS other WHERE other.target=?3 AND other.id<>?2 AND other.status='running' AND other.touched>?5)",
        params![clock,id,device.id,lease,clock-ONLINE_FOR])?;
    tx.commit()?;
    Ok(json!({"ok":true}))
}

struct OutcomeJob {
    kind: String,
    terminal: bool,
}

fn outcome_job(db: &Connection, device: &Device, id: &str, lease: &str) -> Result<OutcomeJob> {
    let invalid = || Problem::conflict("执行凭据与任务不一致。");
    let (kind, status, saved_lease) = db
        .query_row(
            "SELECT kind,status,lease FROM jobs WHERE id=?1 AND target=?2",
            params![id, device.id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(invalid)?;
    if !saved_lease.is_some_and(|saved| auth::equal(saved.as_bytes(), lease.as_bytes())) {
        return Err(invalid());
    }
    Ok(OutcomeJob {
        kind,
        terminal: matches!(status.as_str(), "done" | "error"),
    })
}

pub(crate) fn finish(
    store: &Store,
    db: &mut Connection,
    device: &Device,
    body: &Value,
) -> Result<Value> {
    let id = uuid(&body["id"])?;
    let lease = bounded(&body["lease"], 128, false)?;
    device.authenticate(db)?;
    let job = outcome_job(db, device, &id, lease)?;
    if job.terminal {
        return Ok(json!({"ok":true}));
    }
    let error = if body["error"].is_null() {
        ""
    } else {
        bounded(&body["error"], 300_000, true)?
    };
    let message = if error.is_empty() {
        bounded(&body["message"], 300_000, false)?
    } else {
        error
    };
    let model = optional_text(body, "actual_model", 180)?;
    let request = optional_text(body, "provider_request", 256)?;
    let (pages, blob) = if error.is_empty() && job.kind == "pdf" {
        let data = decode(&body["zip"], MAX_RESULT)?;
        (validate_pages(&data)?, Some(store.stage(&data)?))
    } else {
        (0, None)
    };
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    if !outcome_job(&tx, device, &id, lease)?.terminal {
        let status = if error.is_empty() { "done" } else { "error" };
        let sha = blob
            .map(|blob| store.publish(blob))
            .transpose()?
            .unwrap_or_default();
        let clock = now();
        tx.execute(
            "UPDATE jobs SET status=?1,touched=?2,message=?3,actual_model=?4,provider_request=?5,
            pages=?6,result_sha256=?7 WHERE id=?8",
            params![status, clock, message, model, request, pages, sha, id],
        )?;
        tx.execute(
            "UPDATE devices SET seen=?1 WHERE id=?2",
            params![clock, device.id],
        )?;
    }
    tx.commit()?;
    Ok(json!({"ok":true}))
}

fn validate_pages(content: &[u8]) -> Result<u32> {
    let invalid = || Problem::bad("回传的图片包格式不正确。");
    let mut archive = ZipArchive::new(Cursor::new(content)).map_err(|_| invalid())?;
    let pages = archive.len();
    if !(1..=100).contains(&pages) {
        return Err(invalid());
    }
    for index in 0..pages {
        let mut item = archive.by_index(index).map_err(|_| invalid())?;
        if item.name() != format!("page-{:04}.png", index + 1)
            || item.compression() != CompressionMethod::Stored
        {
            return Err(invalid());
        }
        let mut signature = [0; 8];
        item.read_exact(&mut signature).map_err(|_| invalid())?;
        if signature != PNG_SIGNATURE {
            return Err(invalid());
        }
        io::copy(&mut item, &mut io::sink()).map_err(|_| invalid())?;
    }
    Ok(pages as u32)
}

pub(crate) struct Artifact {
    pub(crate) blob: Blob,
    pub(crate) name: String,
    pub(crate) mime: &'static str,
    pub(crate) start: u64,
    pub(crate) length: u64,
}

impl Artifact {
    pub(crate) fn whole(blob: Blob, name: String, mime: &'static str) -> Result<Self> {
        Ok(Self {
            length: blob.size()?,
            blob,
            name,
            mime,
            start: 0,
        })
    }
}

pub(crate) fn artifact(store: &Store, db: &Connection, id: &str, name: String) -> Result<Artifact> {
    let id = identifier(id)?;
    let missing = || Problem::missing("未找到该产物。");
    let (pages, sha, legacy) = db.query_row("SELECT pages,result_sha256,result FROM jobs WHERE id=?1 AND status='done' AND kind='pdf'", [id], |row| {
        Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<Vec<u8>>>(2)?))
    }).optional()?.ok_or_else(missing)?;
    if name != "pages.zip" {
        let page = name
            .strip_prefix("page-")
            .and_then(|name| name.strip_suffix(".png"))
            .filter(|text| text.len() == 4 && text.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|text| text.parse::<u32>().ok())
            .filter(|page| (1..=pages).contains(page));
        if page.is_none() {
            return Err(missing());
        }
    }
    let mut blob = store.blob(Some(&sha), legacy)?.ok_or_else(missing)?;
    if name == "pages.zip" {
        return Artifact::whole(blob, name, "application/zip");
    }
    let (start, length) = match &mut blob {
        Blob::Disk(file) => png_range(file, &name)?,
        Blob::Legacy(bytes) => png_range(Cursor::new(&*bytes), &name)?,
    };
    let size = blob.size()?;
    if start.checked_add(length).is_none_or(|end| end > size) {
        return Err(Problem::internal(io::Error::other(
            "invalid stored image range",
        )));
    }
    Ok(Artifact {
        blob,
        name,
        mime: "image/png",
        start,
        length,
    })
}

fn png_range(reader: impl Read + Seek, name: &str) -> Result<(u64, u64)> {
    let mut archive = ZipArchive::new(reader).map_err(Problem::internal)?;
    let image = archive.by_name(name).map_err(Problem::internal)?;
    if image.compression() != CompressionMethod::Stored {
        return Err(Problem::internal(io::Error::other(
            "image must be stored uncompressed",
        )));
    }
    Ok((image.data_start(), image.size()))
}
