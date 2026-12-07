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
    attachments,
    auth::{self, Device},
    dispatch, dot,
    error::{Problem, Result},
    library, references, search,
    storage::{Blob, StagedBlob, Store, now, select, write_transaction},
    synchronization::{Sections, section},
    validate::{MAX_RESULT, bounded, decode, identifier, optional_text, uuid},
    vault::{self, Vault},
};

const ONLINE_FOR: f64 = 35.0;
const PROVIDERS: [&str; 3] = ["deepseek", "minimax", "codex"];
const FAILURE_CODES: [&str; 8] = [
    "authentication",
    "authorization",
    "billing",
    "rate_limit",
    "provider",
    "network",
    "response",
    "credential",
];
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const ATTACHMENT_TEXT_LIMIT: usize = 12_000;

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
    let mut models: BTreeMap<String, String> = serde_json::from_str(&models)?;
    models.entry("codex".into()).or_default();
    Ok(Settings { models, default })
}

pub(crate) fn configure(db: &mut Connection, body: &Value) -> Result<Value> {
    let invalid = || Problem::bad("未知的 AI 连接。");
    let default = body["default"]
        .as_str()
        .filter(|provider| PROVIDERS.contains(provider))
        .ok_or_else(invalid)?;
    let models = body["models"].as_object().ok_or_else(invalid)?;
    if models.is_empty()
        || models
            .keys()
            .any(|name| !PROVIDERS.contains(&name.as_str()))
    {
        return Err(invalid());
    }
    let tx = write_transaction(db)?;
    let mut values = settings(&tx)?.models;
    for (provider, model) in models {
        values.insert(provider.to_owned(), bounded(model, 120, true)?.to_owned());
    }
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
    revision: Option<i64>,
}

#[derive(Serialize)]
struct Job {
    session: Option<String>,
    workspace: Option<String>,
    workspace_revision: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    dot_project: Option<String>,
    filename: Option<String>,
    attachment_sha256: Option<String>,
    attachment_text_length: u32,
    message: String,
    actual_model: String,
    provider_request: String,
    pages: u32,
    result_sha256: String,
    archived: bool,
    credential_source: String,
    billing_source: &'static str,
    request_node: String,
    failure_code: String,
    retry_of: Option<String>,
    retried_as: Option<String>,
    sources: Vec<Source>,
    outputs: Vec<Source>,
    references: Vec<references::Reference>,
}

struct DeviceRow {
    id: String,
    seen: f64,
    caps: String,
    managed: bool,
}

impl DeviceRow {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            seen: row.get(1)?,
            caps: row.get(2)?,
            managed: row.get(3)?,
        })
    }

    fn capabilities(&self, vault: &Vault) -> Result<Vec<String>> {
        let mut caps = serde_json::from_str(&self.caps)?;
        add_managed(&mut caps, self.managed, vault);
        Ok(caps)
    }
}

fn add_managed(caps: &mut Vec<String>, managed: bool, vault: &Vault) {
    if managed {
        for provider in vault::PROVIDERS {
            if vault.configured(provider) && !caps.iter().any(|cap| cap == provider) {
                caps.push(provider.to_owned());
            }
        }
    }
}

fn provenance(db: &Connection, query: &str) -> Result<HashMap<String, Vec<Source>>> {
    let mut grouped: HashMap<String, Vec<Source>> = HashMap::new();
    let mut statement = db.prepare(query)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        grouped.entry(row.get(0)?).or_default().push(Source {
            id: row.get(1)?,
            name: row.get(2)?,
            sha: row.get(3)?,
            revision: row.get(4)?,
        });
    }
    Ok(grouped)
}

pub(crate) fn state(store: &Store, db: &mut Connection) -> Result<Sections> {
    let clock = now();
    let tx = db.transaction()?;
    let Settings { models, default } = settings(&tx)?;
    let projects = library::projects(&tx)?;
    let materials = library::inventory(&tx)?;
    let watches = dot::watches(&tx)?;
    let notices = dot::notices(&tx)?;
    let conversations = search::conversations(&tx)?;
    let vault = Vault::read(store.provider_vault())?;
    let connections = vault.status(&tx)?;
    let mut references = references::by_job(&tx)?;
    let mut sources = provenance(
        &tx,
        "SELECT job,material,name,sha,nullif(revision,0) FROM material_reads ORDER BY rowid",
    )?;
    let mut outputs = provenance(
        &tx,
        "SELECT o.job,v.material,v.name,v.sha,v.revision
        FROM job_outputs o JOIN material_versions v ON v.material=o.material AND v.revision=1
        ORDER BY o.rowid",
    )?;
    let devices = select(
        &tx,
        "SELECT id,seen,caps,managed_connections FROM devices ORDER BY id='center' DESC,id",
        &[],
        DeviceRow::read,
    )?;
    let mut device_state = if devices.first().is_some_and(|device| device.id == "center") {
        Vec::with_capacity(devices.len())
    } else {
        vec![json!({"id":"center","online":false,"caps":[]})]
    };
    for device in devices {
        device_state.push(json!({"id":device.id,"online":clock - device.seen < ONLINE_FOR,"caps":device.capabilities(&vault)?}));
    }
    let jobs = select(&tx, "SELECT j.id,j.conversation,j.created,j.prompt,j.kind,j.target,j.provider,j.model,j.status,j.touched,
            j.project,j.filename,j.message,j.actual_model,j.provider_request,j.pages,j.result_sha256,a.id IS NOT NULL,
            j.credential_source,j.model_requested,j.failure_code,s.session,s.workspace,s.workspace_revision,
            prior.original,next.retry,j.input_sha,length(j.input_text),j.dot_project
            FROM jobs j LEFT JOIN conversation_archives a ON a.id=j.conversation
            LEFT JOIN session_receipts s ON s.job=j.id
            LEFT JOIN job_retries prior ON prior.retry=j.id
            LEFT JOIN job_retries next ON next.original=j.id ORDER BY j.created DESC,j.id", &[], |row| {
        let id = row.get(0)?;
        let touched: Option<f64> = row.get(9)?;
        let mut status: String = row.get(8)?;
        if status == "running" && touched.is_none_or(|time| clock - time >= ONLINE_FOR) {
            status = "uncertain".into();
        }
        let sources = sources.remove(&id).unwrap_or_default();
        let outputs = outputs.remove(&id).unwrap_or_default();
        let references = references.remove(&id).unwrap_or_default();
        let kind: String = row.get(4)?;
        let provider: String = row.get(6)?;
        let target: String = row.get(5)?;
        let provider_request: String = row.get(14)?;
        let mut credential_source: String = row.get(18)?;
        let attempted = kind == "chat" && (row.get::<_, bool>(19)? || !provider_request.is_empty());
        if attempted && credential_source.is_empty() {
            credential_source = "environment".into();
        }
        let billing_source = match (attempted, provider.as_str()) {
            (true, "codex") => "chatgpt_subscription",
            (true, "deepseek" | "minimax") => "provider_api",
            _ => "",
        };
        let request_node = if attempted { target.clone() } else { String::new() };
        Ok(Job {
            session:row.get(21)?,workspace:row.get(22)?,workspace_revision:row.get(23)?,
            id, conversation: row.get(1)?, created: row.get(2)?, prompt: row.get(3)?, kind,
            target, provider, model: row.get(7)?, status, touched,
            project: row.get(10)?, dot_project:row.get(28)?, filename: row.get(11)?, message: row.get(12)?, actual_model: row.get(13)?,
            attachment_sha256:row.get(26)?, attachment_text_length:row.get(27)?,
            provider_request, pages: row.get(15)?, result_sha256: row.get(16)?, archived: row.get(17)?,
            credential_source, billing_source, request_node, failure_code: row.get(20)?,
            retry_of:row.get(24)?,retried_as:row.get(25)?, sources,outputs,references,
        })
    })?;
    Ok(Sections::from([
        section("models", &models)?,
        section("default", &default)?,
        section("projects", &projects)?,
        section("materials", &materials)?,
        section("devices", &device_state)?,
        section("jobs", &jobs)?,
        section("watches", &watches)?,
        section("notices", &notices)?,
        section("dot", &dot::assistant::status(&tx)?)?,
        section("conversations", &conversations)?,
        section("connections", &connections)?,
        section(
            "features",
            &[
                "job_retry",
                "streamed_materials",
                "material_history",
                "project_timeline",
                "dot_sources",
                "research",
                "conversation_project",
                "conversation_move",
                "model_connections",
                "model_catalog",
                "codex",
                "cloud_codex",
                "chat_attachments",
                "attachment_preview",
                "live_replies",
                "structured_references",
                "state_cursor",
            ],
        )?,
    ]))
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
        .filter(|kind| matches!(*kind, "chat" | "pdf" | "research"))
        .ok_or_else(|| Problem::bad("不支持的任务类型。"))?;
    if kind != "chat" && (!body["references"].is_null() || !body["attachment"].is_null()) {
        return Err(Problem::bad("附加资料和历史引用可以随聊天消息发送。"));
    }
    let conversation = optional_id(&body["conversation"])?.unwrap_or_else(|| id.clone());
    let mut project = optional_id(&body["project"])?;
    let is_dot = conversation == dot::assistant::CONVERSATION;
    if is_dot && (project.is_some() || kind != "chat") {
        return Err(Problem::bad("Dot 的对话独立于项目。"));
    }
    let dot_project = if is_dot {
        optional_id(&body["dot_project"])?
    } else {
        None
    };
    let addressed = if kind == "chat" && !body["attachment"].is_null() {
        dispatch::addressed(db, prompt)?
    } else {
        None
    };
    let tool_prompt = addressed.as_ref().map_or(prompt, |address| address.command);
    let mut kind = kind;
    let (filename, input, input_text) =
        if let Some(file) = attachments::read(&body, kind, tool_prompt)? {
            if file.convert_pages {
                kind = "pdf";
            }
            let text: String = if kind == "chat" {
                library::extract_text(file.name, &file.bytes)
                    .chars()
                    .take(ATTACHMENT_TEXT_LIMIT)
                    .collect()
            } else {
                String::new()
            };
            (Some(file.name), Some(store.stage(&file.bytes)?), text)
        } else {
            (None, None, String::new())
        };
    let tx = write_transaction(db)?;
    if previously_submitted(&tx, &id, &fingerprint)? {
        return Ok(json!({"id":id}));
    }
    if is_dot {
        if dot::assistant::respond(&tx, &id, &fingerprint, prompt, &body)? {
            tx.commit()?;
            return Ok(json!({"id":id}));
        }
    } else if let Some(parent) = search::conversation_project(&tx, &conversation)? {
        if body.get("project").is_some() && project != parent {
            return Err(Problem::conflict("这段对话属于另一个工作空间。"));
        }
        project = parent;
    } else if conversation != id {
        return Err(Problem::missing("未找到要继续的对话。"));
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
        if model.is_empty() && provider != "codex" {
            return Err(Problem::bad("请先设置此连接的模型名称。"));
        }
        (
            provider.to_owned(),
            model.to_owned(),
            history(&tx, &conversation, project.as_deref())?,
        )
    } else {
        (String::new(), String::new(), Vec::new())
    };
    let capability = match kind {
        "pdf" => "pdf",
        "research" => crate::research::operation(&body)?,
        _ => &provider,
    };
    let previous = if provider == "codex" {
        crate::research::previous_device(&tx, &conversation)?
    } else {
        None
    };
    let target = target(
        store,
        &tx,
        body.get("target"),
        addressed.as_ref(),
        previous.as_deref(),
        capability,
    )?;
    let input_sha = input.as_ref().map(|input| &input.sha);
    tx.execute("INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,filename,input_sha,project,manage_files,input_text,dot_project)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        params![id,fingerprint,conversation,now(),prompt,kind,target,provider,model,serde_json::to_string(&history)?,filename,input_sha,project,manage,input_text,dot_project])?;
    crate::research::attach(&tx, &id, project.as_deref(), &body, kind, &provider)?;
    references::capture(&tx, &id, &body["references"])?;
    if kind == "chat"
        && let Some(project) = &project
    {
        let explicit = body["references"].as_array().map_or(0, Vec::len);
        references::capture_project_archive(&tx, &id, project, &conversation, prompt, explicit)?;
    }
    if let Some(input) = input {
        store.publish(input)?;
    }
    tx.commit()?;
    Ok(json!({"id":id}))
}

pub(crate) fn retry(db: &mut Connection, previous: &str, body: &Value) -> Result<Value> {
    if body["confirmed"] != true {
        return Err(Problem::bad("请确认重跑原任务。"));
    }
    let previous = identifier(previous)?;
    let id = uuid(&body["id"])?;
    if id == previous {
        return Err(Problem::bad("重跑需要新的任务编号。"));
    }

    let tx = write_transaction(db)?;
    if let Some(existing) = tx
        .query_row(
            "SELECT retry FROM job_retries WHERE original=?1",
            [&previous],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(json!({"id":existing}));
    }
    let can_retry = tx.query_row(
        "SELECT status='error' OR (status='running' AND coalesce(touched,0)<=?2) FROM jobs WHERE id=?1",
        params![previous, now() - ONLINE_FOR],
        |row| row.get::<_, bool>(0),
    ).optional()?.ok_or_else(|| Problem::missing("未找到要重跑的任务。"))?;
    if !can_retry {
        return Err(Problem::conflict("任务已有结果、还在排队或仍在运行。"));
    }
    let stale_project: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs j JOIN conversation_projects p ON p.id=j.conversation
         WHERE j.id=?1 AND j.provider='codex' AND p.project IS NOT j.project)",
        [&previous],
        |row| row.get(0),
    )?;
    if stale_project {
        return Err(Problem::conflict(
            "这段对话已移动。请在当前对话中提交新的 Codex 任务。",
        ));
    }
    let inserted = tx.execute(
        "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,
                         context,filename,input,input_sha,project,manage_files,input_text,dot_project)
         SELECT ?1,?2,conversation,?3,prompt,kind,target,provider,model,context,filename,input,input_sha,project,manage_files,input_text,dot_project
         FROM jobs WHERE id=?4 ON CONFLICT(id) DO NOTHING",
        params![id,format!("retry:{previous}"),now(),previous],
    )?;
    if inserted == 0 {
        return Err(Problem::conflict("重跑编号已被其他任务使用。"));
    }
    tx.execute(
        "INSERT INTO research_jobs(job,operation,material,revision,session)
         SELECT ?1,operation,material,revision,session FROM research_jobs WHERE job=?2",
        params![id, previous],
    )?;
    tx.execute(
        "INSERT INTO job_references(job,position,snapshot) SELECT ?1,position,snapshot FROM job_references WHERE job=?2",
        params![id, previous],
    )?;
    tx.execute(
        "INSERT INTO job_retries(original,retry) VALUES(?1,?2)",
        params![previous, id],
    )?;
    tx.execute("DELETE FROM staged_job_outputs WHERE job=?1", [&previous])?;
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

fn history(db: &Connection, conversation: &str, project: Option<&str>) -> Result<Vec<Value>> {
    let turns = select(
        db,
        "SELECT id,prompt,substr(message,1,12000),filename,input_sha,input_text,kind
         FROM jobs WHERE conversation=?1 AND project IS ?2 AND status='done'
         AND (kind<>'dot' OR prompt<>'')
         ORDER BY created DESC,id DESC LIMIT 24",
        &[&conversation, &project],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        },
    )?;
    let mut remaining = 64_000usize;
    let mut context = Vec::new();
    for (id, prompt, message, name, sha, text, kind) in turns {
        let mut prompt = model_prompt(prompt, name.as_deref(), sha.as_deref(), &text, &kind);
        references::append_prompt(&mut prompt, &references::for_job(db, &id)?);
        let size = prompt.chars().count() + message.chars().count();
        let Some(budget) = remaining.checked_sub(size) else {
            break;
        };
        remaining = budget;
        context.push([
            json!({"role":"user","content":prompt}),
            json!({"role":"assistant","content":message}),
        ]);
    }
    Ok(context.into_iter().rev().flatten().collect())
}

fn target(
    store: &Store,
    db: &Connection,
    choice: Option<&Value>,
    addressed: Option<&dispatch::Addressed<'_>>,
    pinned: Option<&str>,
    capability: &str,
) -> Result<String> {
    let unavailable = || Problem::conflict("当前没有支持此工具或模型连接的可用执行端。");
    let choice = match choice {
        None => "auto",
        Some(value) => value.as_str().or(pinned).ok_or_else(unavailable)?,
    };
    let addressed = addressed.filter(|_| choice == "auto");
    let request = addressed.map_or(Ok(choice), dispatch::Addressed::device)?;
    let request = match pinned {
        Some(device) if request == "auto" || request == device => device,
        Some(_) => return Err(Problem::conflict("这段 Codex 会话属于原执行设备。")),
        None => request,
    };
    let directed_model = addressed.is_some() && capability != "pdf";
    let cutoff = now() - ONLINE_FOR;
    let devices = select(
        db,
        "SELECT id,seen,caps,managed_connections FROM devices WHERE (?1='auto' OR id=?1)
        ORDER BY (seen>?2) DESC,id='center' DESC,seen DESC,id",
        &[&request, &cutoff],
        DeviceRow::read,
    )?;
    if devices.is_empty() && request != "auto" {
        return Err(Problem::missing("执行设备未登记。"));
    }
    let vault = Vault::read(store.provider_vault())?;
    for device in devices {
        if (request != "auto" && !directed_model && device.seen == 0.0)
            || device
                .capabilities(&vault)?
                .iter()
                .any(|item| item == capability)
        {
            return Ok(device.id);
        }
    }
    if directed_model {
        return Err(Problem::conflict(
            "指定设备无法使用所选模型连接。请确认设备已上线并支持此连接，也可在任务选项中另选设备。",
        ));
    }
    Err(unavailable())
}

struct Claim {
    id: String,
    conversation: String,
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
    input_text: String,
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
        .filter(|caps| caps.len() <= 16)
        .ok_or_else(invalid_caps)?;
    let mut capabilities = Vec::new();
    for capability in advertised {
        let capability = capability
            .as_str()
            .filter(|value| {
                *value == "pdf" || PROVIDERS.contains(value) || crate::research::OPS.contains(value)
            })
            .ok_or_else(invalid_caps)?;
        if !capabilities.iter().any(|value| value == capability) {
            capabilities.push(capability.to_owned());
        }
    }
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let clock = now();
    let caps = serde_json::to_string(&capabilities)?;
    let managed = body["managed_connections"].as_bool().unwrap_or(false);
    tx.execute(
        "UPDATE devices SET seen=?1,caps=?2,managed_connections=?3 WHERE id=?4",
        params![clock, caps, managed, device.id],
    )?;
    let active = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE target=?1 AND status='running' AND touched>?2)",
        params![device.id, clock - ONLINE_FOR],
        |row| row.get::<_, bool>(0),
    )?;
    if active {
        tx.commit()?;
        return Ok(Value::Null);
    }
    let vault = if managed {
        Vault::read(store.provider_vault())?
    } else {
        Vault::default()
    };
    add_managed(&mut capabilities, managed, &vault);
    if capabilities.is_empty() {
        tx.commit()?;
        return Ok(Value::Null);
    }
    let caps = serde_json::to_string(&capabilities)?;
    let result = tx.query_row("SELECT id,kind,prompt,provider,model,context,coalesce(project,dot_project),manage_files,filename,input_sha,input,input_text,conversation
        FROM jobs WHERE target=?1 AND status='queued' AND (CASE WHEN kind='pdf' THEN 'pdf'
        WHEN kind='research' THEN (SELECT operation FROM research_jobs r WHERE r.job=jobs.id) ELSE provider END)
        IN (SELECT value FROM json_each(?2)) ORDER BY created,id LIMIT 1", params![device.id,caps], |row| {
        Ok(Claim { id: row.get(0)?, kind: row.get(1)?, prompt: row.get(2)?, provider: row.get(3)?, model: row.get(4)?,
            context: row.get(5)?, project: row.get(6)?, manage_files: row.get(7)?, filename: row.get(8)?, input_sha: row.get(9)?, input: row.get(10)?, input_text:row.get(11)?,
            conversation: row.get(12)? })
    }).optional()?;
    let Some(job) = result else {
        tx.commit()?;
        return Ok(Value::Null);
    };
    let pdf = if job.kind == "pdf" {
        store
            .blob(job.input_sha.as_deref(), job.input)?
            .map(Blob::encode)
            .transpose()?
    } else {
        None
    };
    let detail = if job.kind == "research" {
        match crate::research::input(
            store,
            &tx,
            &job.id,
            body["streamed_inputs"].as_bool().unwrap_or(false),
        ) {
            Ok(value) => value,
            Err(problem) if problem.status.is_client_error() => {
                tx.execute(
                    "UPDATE jobs SET status='error',message=?1,touched=?2 WHERE id=?3",
                    params![problem.to_string(), clock, job.id],
                )?;
                tx.commit()?;
                return Ok(Value::Null);
            }
            Err(problem) => return Err(problem),
        }
    } else {
        Value::Null
    };
    let context: Value = serde_json::from_str(&job.context)?;
    let lease = auth::token::<24>()?;
    let source = match (job.kind.as_str(), job.provider.as_str()) {
        ("chat", "codex") => "local_codex",
        ("chat", provider) if managed && vault.configured(provider) => "managed",
        ("chat", _) => "environment",
        _ => "",
    };
    let session = if job.provider == "codex" {
        crate::research::session_for_job(&tx, &job.id)?
    } else {
        Value::Null
    };
    let references = references::for_job(&tx, &job.id)?;
    let prompt = if job.kind == "chat" && job.conversation == dot::assistant::CONVERSATION {
        dot::assistant::chat_prompt(&tx, &job.prompt, job.project.as_deref())?
    } else {
        job.prompt
    };
    tx.execute(
        "UPDATE jobs SET status='running',touched=?1,lease=?2,credential_source=?3,lease_device=?4,lease_project=?5 WHERE id=?6",
        params![clock, lease, source, device.hash, job.project, job.id],
    )?;
    tx.commit()?;
    let mut prompt = model_prompt(
        prompt,
        job.filename.as_deref(),
        job.input_sha.as_deref(),
        &job.input_text,
        &job.kind,
    );
    references::append_prompt(&mut prompt, &references);
    let mut response = json!({"id":job.id,"lease":lease,"kind":job.kind,"prompt":prompt,"provider":job.provider,
        "model":job.model,"context":context,"project":job.project,"manage_files":job.manage_files,"filename":job.filename,
        "credential_source":source});
    response["pdf"] = pdf.map_or(Value::Null, Value::String);
    if job.kind == "chat" && body["live_replies"] == true {
        response["live_replies"] = Value::Bool(true);
    }
    if !detail.is_null() {
        response["research"] = detail;
    }
    if !session.is_null() {
        response["session"] = session;
    }
    Ok(response)
}

fn model_prompt(
    mut prompt: String,
    name: Option<&str>,
    sha: Option<&str>,
    text: &str,
    kind: &str,
) -> String {
    if let ("chat", Some(name), Some(sha)) = (kind, name, sha) {
        use std::fmt::Write as _;

        let _ = write!(prompt, "\n\n附件（参考资料）：{name}\nSHA-256：{sha}\n");
        if text.is_empty() {
            prompt.push_str("此附件没有可提取的文字，原件保存在对话中。");
        } else {
            prompt.push_str(text);
        }
    }
    prompt
}

pub(crate) fn connection(
    store: &Store,
    db: &mut Connection,
    device: &Device,
    body: &Value,
) -> Result<vault::Dispatch> {
    let forbidden = || Problem::forbidden("当前任务无权取得此模型连接。");
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let job = live_job(&tx, device, body)?;
    if job.kind != "chat"
        || job.credential_source != "managed"
        || body
            .get("provider")
            .is_some_and(|value| value.as_str() != Some(&job.provider))
    {
        return Err(forbidden());
    }
    let grant = Vault::read(store.provider_vault())?
        .dispatch(job.provider)
        .ok_or_else(forbidden)?;
    tx.commit()?;
    Ok(grant)
}

pub(crate) struct LiveJob {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) project: Option<String>,
    pub(crate) manage_files: bool,
    provider: String,
    credential_source: String,
}

pub(crate) fn live_job(db: &Connection, device: &Device, body: &Value) -> Result<LiveJob> {
    let denied = || Problem::forbidden("任务没有可用的执行租约。");
    let id = uuid(&body["id"]).map_err(|_| denied())?;
    let lease = bounded(&body["lease"], 128, false).map_err(|_| denied())?;
    let (job, saved) = db.query_row(
        "SELECT kind,lease_project,manage_files,provider,credential_source,lease
         FROM jobs j WHERE id=?1 AND target=?2 AND (lease_device IS NULL OR lease_device=?3)
         AND status='running' AND touched>?4 AND NOT EXISTS(SELECT 1 FROM job_retries r WHERE r.original=j.id)",
        params![id, device.id, device.hash, now()-ONLINE_FOR],
        |row| Ok((LiveJob { id: id.clone(), kind:row.get(0)?, project:row.get(1)?, manage_files:row.get(2)?,
            provider:row.get(3)?, credential_source:row.get(4)? },row.get::<_, String>(5)?)),
    ).optional()?.ok_or_else(denied)?;
    if !auth::equal(saved.as_bytes(), lease.as_bytes()) {
        return Err(denied());
    }
    Ok(job)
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
        AND (credential_source<>'managed' OR touched>?5)
        AND (lease_device IS NULL OR lease_device=?6)
        AND NOT EXISTS(SELECT 1 FROM job_retries WHERE original=?2)
        AND NOT EXISTS(SELECT 1 FROM jobs AS other WHERE other.target=?3 AND other.id<>?2 AND other.status='running' AND other.touched>?5)",
        params![clock,id,device.id,lease,clock-ONLINE_FOR,device.hash])?;
    tx.commit()?;
    Ok(json!({"ok":true}))
}

struct OutcomeJob {
    kind: String,
    project: Option<String>,
    terminal: bool,
}

fn outcome_job(db: &Connection, device: &Device, id: &str, lease: &str) -> Result<OutcomeJob> {
    let invalid = || Problem::conflict("执行凭据与任务不一致。");
    let (kind, terminal, saved_lease, project) = db
        .query_row(
            "SELECT kind,status IN ('done','error') OR EXISTS(SELECT 1 FROM job_retries WHERE original=?1),lease,project
             FROM jobs WHERE id=?1 AND target=?2 AND (lease_device IS NULL OR lease_device=?3)",
            params![id, device.id, device.hash],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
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
        project,
        terminal,
    })
}

pub(crate) fn authorize_output(
    db: &Connection,
    device: &Device,
    id: &str,
    lease: &str,
) -> Result<bool> {
    device.authenticate(db)?;
    let job = outcome_job(db, device, id, lease)?;
    if job.kind != "research" {
        return Err(Problem::forbidden("此任务不接收科研产物。"));
    }
    Ok(!job.terminal)
}

pub(crate) fn output_status(
    db: &Connection,
    device: &Device,
    id: &str,
    lease: &str,
) -> Result<Value> {
    if !authorize_output(db, device, id, lease)? {
        return Ok(json!({"ignored":true}));
    }
    Ok(db
        .query_row(
            "SELECT sha,bytes FROM staged_job_outputs WHERE job=?1",
            [id],
            |row| Ok(json!({"sha":row.get::<_,String>(0)?,"bytes":row.get::<_,i64>(1)?})),
        )
        .optional()?
        .unwrap_or(Value::Null))
}

pub(crate) fn stage_output(
    store: &Store,
    db: &mut Connection,
    device: &Device,
    id: &str,
    lease: &str,
    blob: StagedBlob,
) -> Result<Value> {
    let tx = write_transaction(db)?;
    if !authorize_output(&tx, device, id, lease)? {
        return Ok(json!({"ignored":true}));
    }
    let bytes = i64::try_from(blob.length).map_err(Problem::internal)?;
    let saved = tx
        .query_row(
            "SELECT sha,bytes FROM staged_job_outputs WHERE job=?1",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    if let Some((sha, length)) = saved {
        if sha != blob.sha || length != bytes {
            return Err(Problem::conflict("同一任务已上传不同的产物原件。"));
        }
    } else {
        tx.execute(
            "INSERT INTO staged_job_outputs(job,sha,bytes) VALUES (?1,?2,?3)",
            params![id, blob.sha, bytes],
        )?;
    }
    let sha = store.publish(blob)?;
    tx.commit()?;
    Ok(json!({"sha":sha,"bytes":bytes}))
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
    let requested = job.kind == "chat"
        && body["request_attempted"]
            .as_bool()
            .unwrap_or(!request.is_empty());
    let failure = body["failure_code"]
        .as_str()
        .filter(|code| !error.is_empty() && FAILURE_CODES.contains(code))
        .unwrap_or_default();
    let (pages, blob) = if error.is_empty() && job.kind == "pdf" {
        let data = decode(&body["zip"], MAX_RESULT)?;
        (validate_pages(&data)?, Some(store.stage(&data)?))
    } else {
        (0, None)
    };
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let job = outcome_job(&tx, device, &id, lease)?;
    if !job.terminal {
        let status = if error.is_empty() { "done" } else { "error" };
        crate::research::complete(store, &tx, &id, body, error.is_empty())?;
        let sha = blob
            .map(|blob| store.publish(blob))
            .transpose()?
            .unwrap_or_default();
        let clock = now();
        tx.execute(
            "UPDATE jobs SET status=?1,touched=?2,message=?3,actual_model=?4,provider_request=?5,
            pages=?6,result_sha256=?7,model_requested=?8,failure_code=?9 WHERE id=?10",
            params![
                status, clock, message, model, request, pages, sha, requested, failure, id
            ],
        )?;
        if error.is_empty()
            && job.kind == "chat"
            && let Some(project) = &job.project
        {
            dot::assistant::observe(
                &tx,
                project,
                &dot::Evidence {
                    kind: "result",
                    material: "",
                    name: "",
                    sha: &auth::digest(message.as_bytes()),
                    text: message,
                    url: &format!("job:{id}"),
                    revision: None,
                },
            )?;
        }
        tx.execute(
            "UPDATE devices SET seen=?1 WHERE id=?2",
            params![clock, device.id],
        )?;
        tx.execute("DELETE FROM staged_job_outputs WHERE job=?1", [&id])?;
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

pub(crate) fn attachment(store: &Store, db: &Connection, id: &str) -> Result<Artifact> {
    let id = identifier(id)?;
    let missing = || Problem::missing("未找到该对话附件。");
    let (kind, filename, sha, legacy) = db
        .query_row(
            "SELECT kind,filename,input_sha,input FROM jobs WHERE id=?1 AND filename IS NOT NULL",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(missing)?;
    let mime = if kind == "pdf" {
        "application/pdf"
    } else {
        "application/octet-stream"
    };
    Artifact::whole(
        store.blob(sha.as_deref(), legacy)?.ok_or_else(missing)?,
        filename,
        mime,
    )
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
