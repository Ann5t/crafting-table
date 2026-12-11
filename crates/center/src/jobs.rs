use std::{
    collections::HashMap,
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
    capabilities, chatgpt, dispatch, dot,
    error::{Problem, Result},
    library, model_catalog,
    model_providers::{self, ANTHROPIC_MESSAGES, COMPATIBLE_API, PROVIDERS, Route},
    model_settings::{self, Settings},
    references,
    research::handoff,
    search,
    storage::{Blob, StagedBlob, Store, now, select, write_transaction},
    synchronization::{Sections, section},
    validate::{MAX_INPUT, MAX_RESULT, bounded, decode, identifier, optional_text, uuid},
    vault::{self, Vault},
    workspaces,
};

pub(crate) const ONLINE_FOR: f64 = 35.0;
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
const MODEL_EFFORT: &str = "model_effort";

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
    #[serde(skip_serializing_if = "String::is_empty")]
    workspace_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    workspace_log: String,
    id: String,
    conversation: String,
    created: f64,
    prompt: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff_step: Option<u8>,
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
    attachment_pending: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    extra_attachments: Vec<attachments::batch::Summary>,
    #[serde(skip_serializing_if = "String::is_empty")]
    attachment_excerpt: String,
    message: String,
    actual_model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    actual_effort: String,
    provider_request: String,
    pages: u32,
    result_sha256: String,
    archived: bool,
    credential_source: String,
    billing_source: &'static str,
    request_node: String,
    failure_code: String,
    #[serde(skip_serializing_if = "str::is_empty")]
    recovery_hint: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    can_retry_elsewhere: bool,
    retry_of: Option<String>,
    retried_as: Option<String>,
    sources: Vec<Source>,
    outputs: Vec<Source>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    saved_parts: Vec<library::chat_materials::SavedPart>,
    references: Vec<references::Reference>,
}

struct DeviceRow {
    id: String,
    seen: f64,
    caps: String,
    managed: bool,
}

#[derive(Serialize)]
struct DeviceStatus {
    id: String,
    name: String,
    online: bool,
    registered: bool,
    started: bool,
    caps: Vec<String>,
    icon: String,
    custom_icon: String,
}

fn portable_capability<'a>(kind: &str, provider: &'a str, manages_files: bool) -> Option<&'a str> {
    match kind {
        "pdf" => Some("pdf"),
        "chat"
            if !manages_files
                && model_providers::get(provider)
                    .is_some_and(|definition| definition.route != Route::Subscription) =>
        {
            Some(provider)
        }
        _ => None,
    }
}

fn recovery_hint(status: &str, kind: &str, code: &str, online: bool) -> &'static str {
    match status {
        "queued" if !online => "原执行端离线。它重新连上中心后会继续处理。",
        "uncertain" => "原执行端没有回应。先检查它是否仍在运行，再决定要不要重跑。",
        "error" => match code {
            "authentication" | "authorization" | "credential" => "在模型连接里检查授权后重跑。",
            "billing" | "rate_limit" => "等待额度或频率限制恢复，再重跑这条请求。",
            "network" => "检查执行端的网络或代理，连接恢复后再重跑。",
            _ if kind == "research" => "在原执行设备检查所需工具和原件，然后重跑。",
            _ if kind == "pdf" => "确认执行端能运行 PDF 工具，再重跑。",
            _ => "根据上面的错误核对原设置后重跑。",
        },
        _ => "",
    }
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

    fn capabilities(&self, vault: &Vault, plan_ready: Option<bool>) -> Result<Vec<String>> {
        let mut caps = serde_json::from_str(&self.caps)?;
        add_managed(&mut caps, self.managed, vault, &self.id);
        add_chatgpt(&mut caps, plan_ready);
        Ok(caps)
    }
}

fn add_chatgpt(caps: &mut Vec<String>, plan_ready: Option<bool>) {
    if let Some(ready) = plan_ready {
        caps.retain(|cap| cap != "codex");
        if ready && caps.iter().any(|cap| cap == chatgpt::CAPABILITY) {
            caps.push("codex".into());
        }
    }
}

fn chatgpt_ready(store: &Store) -> Result<Option<bool>> {
    Ok(chatgpt::Account::read(store)?.map(|account| account.ready()))
}

fn add_managed(caps: &mut Vec<String>, managed: bool, vault: &Vault, device: &str) {
    if managed {
        let compatible = caps.iter().any(|cap| cap == COMPATIBLE_API);
        let anthropic = caps.iter().any(|cap| cap == ANTHROPIC_MESSAGES);
        for provider in PROVIDERS {
            let supported = match provider.route {
                Route::NativeKey => true,
                Route::Subscription => false,
                Route::Anthropic => anthropic,
                Route::Compatible(_) => compatible,
            };
            if supported
                && vault.available_on(provider, device)
                && !caps.iter().any(|cap| cap == provider.id)
            {
                caps.push(provider.id.to_owned());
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
    let Settings {
        models,
        default,
        model_efforts,
    } = model_settings::load(&tx)?;
    let projects = library::projects(&tx)?;
    let materials = library::inventory(&tx)?;
    let mut saved_parts = library::chat_materials::by_job(&tx)?;
    let extra_attachments = attachments::batch::summaries(&tx)?;
    let watches = dot::watches(&tx)?;
    let notices = dot::notices(&tx)?;
    let conversations = search::conversations(&tx)?;
    let vault = Vault::read(store.provider_vault())?;
    let plan_ready = chatgpt_ready(store)?;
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
        "SELECT d.id,d.seen,d.caps,d.managed_connections,
             COALESCE(n.name,''),COALESCE(i.icon,''),
             COALESCE(json_extract(r.payload,'$.platform'),''),
             COALESCE(json_extract(r.payload,'$.architecture'),''),
             COALESCE(json_extract(r.payload,'$.hardware_model'),'')
         FROM devices d
         LEFT JOIN executor_names n ON n.id=d.id
         LEFT JOIN display_icons i ON i.id=d.id AND i.kind='executor'
         LEFT JOIN executor_capability_reports r ON r.device=d.id
         ORDER BY d.id='center' DESC,d.id",
        &[],
        |row| {
            let device = DeviceRow::read(row)?;
            let name = row.get::<_, String>(4)?;
            let custom_icon = row.get::<_, String>(5)?;
            let icon = if custom_icon.is_empty() {
                crate::display_icons::executor(
                    &device.id,
                    &row.get::<_, String>(6)?,
                    &row.get::<_, String>(7)?,
                    &row.get::<_, String>(8)?,
                )
                .to_owned()
            } else {
                custom_icon.clone()
            };
            Ok((device, name, icon, custom_icon))
        },
    )?;
    let provider_icons = select(
        &tx,
        "SELECT id,icon FROM display_icons WHERE kind='provider' ORDER BY id",
        &[],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    let mut device_state = Vec::with_capacity(devices.len().max(1));
    if devices
        .first()
        .is_none_or(|(device, ..)| device.id != "center")
    {
        let (name, custom_icon) = tx.query_row(
            "SELECT COALESCE(n.name,''),COALESCE(i.icon,'') FROM (SELECT 'center' AS id) c
             LEFT JOIN executor_names n ON n.id=c.id
             LEFT JOIN display_icons i ON i.id=c.id AND i.kind='executor'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        device_state.push(DeviceStatus {
            id: "center".into(),
            name,
            online: false,
            registered: false,
            started: false,
            caps: Vec::new(),
            icon: if custom_icon.is_empty() {
                "cloud".into()
            } else {
                custom_icon.clone()
            },
            custom_icon,
        });
    }
    for (device, name, icon, custom_icon) in devices {
        let mut caps = device.capabilities(&vault, plan_ready)?;
        capabilities::filter_disabled(&tx, &device.id, &mut caps)?;
        device_state.push(DeviceStatus {
            name,
            id: device.id,
            online: device.seen > clock - ONLINE_FOR,
            registered: true,
            started: device.seen > 0.0,
            caps,
            icon,
            custom_icon,
        });
    }
    let jobs = select(&tx, "SELECT j.id,j.conversation,j.created,j.prompt,j.kind,j.target,j.provider,j.model,j.status,j.touched,
            j.project,j.filename,j.message,j.actual_model,j.provider_request,j.pages,j.result_sha256,a.id IS NOT NULL,
            j.credential_source,j.model_requested,j.failure_code,s.session,s.workspace,s.workspace_revision,
            prior.original,next.retry,j.input_sha,length(j.input_text),j.dot_project,j.manage_files,
            substr(j.input_text,1,240),j.actual_effort,j.effort<>'',
            j.input_sha IS NULL AND EXISTS(SELECT 1 FROM job_image_previews p WHERE p.job=j.id),
            j.workspace_id,j.workspace_log,r.operation,h.id,
            CASE WHEN h.simulation=j.id THEN 1 WHEN h.measurement=j.id THEN 2 END
            FROM jobs j LEFT JOIN conversation_archives a ON a.id=j.conversation
            LEFT JOIN session_receipts s ON s.job=j.id
            LEFT JOIN job_retries prior ON prior.retry=j.id
            LEFT JOIN job_retries next ON next.original=j.id
            LEFT JOIN research_jobs r ON r.job=j.id
            LEFT JOIN thermal_handoffs h ON h.simulation=j.id OR h.measurement=j.id
            WHERE j.kind<>'followup' ORDER BY j.created DESC,j.id", &[], |row| {
        let id = row.get(0)?;
        let touched: Option<f64> = row.get(9)?;
        let mut status: String = row.get(8)?;
        if status == "running" && touched.is_none_or(|time| clock - time >= ONLINE_FOR) {
            status = "uncertain".into();
        }
        let sources = sources.remove(&id).unwrap_or_default();
        let outputs = outputs.remove(&id).unwrap_or_default();
        let saved_parts = saved_parts.remove(&id).unwrap_or_default();
        let references = references.remove(&id).unwrap_or_default();
        let kind: String = row.get(4)?;
        let provider: String = row.get(6)?;
        let target: String = row.get(5)?;
        let provider_request: String = row.get(14)?;
        let failure_code: String = row.get(20)?;
        let device_online = device_state.iter().any(|node| node.id == target && node.online);
        let retry_of: Option<String> = row.get(24)?;
        let retried_as: Option<String> = row.get(25)?;
        let batch = extra_attachments.get(retry_of.as_ref().unwrap_or(&id)).cloned().unwrap_or_default();
        let needs_effort: bool = row.get(32)?;
        let workspace_id: String = row.get(34)?;
        let can_retry_elsewhere = workspace_id.is_empty() && retried_as.is_none()
            && matches!(status.as_str(), "error" | "uncertain")
            && portable_capability(&kind, &provider, row.get(29)?).is_some_and(|capability|
                device_state.iter().any(|node| node.online && node.id != target
                    && (!needs_effort || node.caps.iter().any(|cap| cap==MODEL_EFFORT))
                    && node.caps.iter().any(|cap| cap==capability))
            );
        let recovery_hint = if retried_as.is_none() {
            if !workspace_id.is_empty() && matches!(status.as_str(), "error" | "uncertain") {
                "目录里的文件可能已被修改。核对执行结果后可在这段对话里重新交办。"
            } else {
                recovery_hint(&status,&kind,&failure_code,device_online)
            }
        } else {
            ""
        };
        let mut credential_source: String = row.get(18)?;
        let attempted = kind == "chat" && (row.get::<_, bool>(19)? || !provider_request.is_empty());
        if attempted && credential_source.is_empty() {
            credential_source = "environment".into();
        }
        let billing_source = match (attempted, provider.as_str()) {
            (true, "codex") => "chatgpt_subscription",
            (true, id) if model_providers::get(id).is_some() => "provider_api",
            _ => "",
        };
        let request_node = if attempted { target.clone() } else { String::new() };
        Ok(Job {
            session:row.get(21)?,workspace:row.get(22)?,workspace_revision:row.get(23)?,
            workspace_id, workspace_log:row.get(35)?,
            operation:row.get(36)?, handoff_id:row.get(37)?, handoff_step:row.get(38)?,
            id, conversation: row.get(1)?, created: row.get(2)?, prompt: row.get(3)?, kind,
            target, provider, model: row.get(7)?, status, touched,
            project: row.get(10)?, dot_project:row.get(28)?, filename: row.get(11)?, message: row.get(12)?, actual_model: row.get(13)?,
            attachment_sha256:row.get(26)?, attachment_text_length:row.get(27)?,
            attachment_pending:row.get(33)?, extra_attachments:batch,
            attachment_excerpt:row.get(30)?, actual_effort:row.get(31)?,
            provider_request, pages: row.get(15)?, result_sha256: row.get(16)?, archived: row.get(17)?,
            credential_source, billing_source, request_node, failure_code, recovery_hint, can_retry_elsewhere,
            retry_of,retried_as,sources,outputs,saved_parts,references,
        })
    })?;
    Ok(Sections::from([
        section("models", &models)?,
        section("default", &default)?,
        section("model_efforts", &model_efforts)?,
        section("model_presets", &model_settings::presets(&tx)?)?,
        section("projects", &projects)?,
        section("materials", &materials)?,
        section("devices", &device_state)?,
        section("provider_icons", &provider_icons)?,
        section("clients", &crate::devices::clients(&tx, clock)?)?,
        section("jobs", &jobs)?,
        section("watches", &watches)?,
        section("notices", &notices)?,
        section("dot", &dot::assistant::status(&tx)?)?,
        section(
            "assistant_followups",
            &dot::followup::checks(&tx, clock, ONLINE_FOR)?,
        )?,
        section("conversations", &conversations)?,
        section("connections", &connections)?,
        section(
            "features",
            &&[
                "job_retry",
                "stop_reply",
                "streamed_materials",
                "workspace_tools",
                "automatic_workspaces",
                "material_history",
                "material_preview",
                "material_image_preview",
                "progressive_pdf_preview",
                "chat_material_saves",
                "project_timeline",
                "project_delete",
                "dot_sources",
                "conversation_followup",
                "followup_controls",
                "device_recovery",
                "device_capabilities",
                "windows_executor_pairing",
                "thermal_handoff",
                "device_names",
                "display_icons",
                "research",
                "conversation_project",
                "conversation_move",
                "model_connections",
                "auto_model_default",
                "model_presets",
                "model_catalog",
                COMPATIBLE_API,
                ANTHROPIC_MESSAGES,
                "codex",
                "cloud_codex",
                chatgpt::CAPABILITY,
                "chat_attachments",
                "attachment_batches",
                "background_image_upload",
                "attachment_preview",
                "attachment_text_preview",
                "file_messages",
                "workspace_activity",
                "subagents",
                MODEL_EFFORT,
                "live_replies",
                "structured_references",
                "state_cursor",
            ][..],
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
    let kind = body["kind"]
        .as_str()
        .filter(|kind| matches!(*kind, "chat" | "pdf" | "research"))
        .ok_or_else(|| Problem::bad("不支持的任务类型。"))?;
    bounded(
        &body["prompt"],
        12_000,
        kind == "chat" && !body["attachment"].is_null(),
    )?;
    let batches = &body["additional_attachments"];
    if !batches.is_null() && (kind != "chat" || body["attachment"].is_null()) {
        return Err(Problem::bad("多份附件可随同一条聊天消息发送。"));
    }
    let prompt = body["prompt"].as_str().unwrap_or_default();
    if kind != "chat" && (!body["references"].is_null() || !body["attachment"].is_null()) {
        return Err(Problem::bad("附加资料和历史引用可以随聊天消息发送。"));
    }
    let conversation = optional_id(&body["conversation"])?.unwrap_or_else(|| id.clone());
    let mut project = optional_id(&body["project"])?;
    let is_dot = conversation == dot::assistant::CONVERSATION;
    if is_dot && (project.is_some() || kind != "chat") {
        return Err(Problem::bad("助手对话独立于项目。"));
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
    let (filename, input, extracted, has_image, original, extra_files) =
        if let Some(file) = attachments::read(&body, kind, tool_prompt)? {
            if file.convert_pages {
                kind = "pdf";
            }
            let extras = attachments::batch::prepare(store, batches, file.bytes.len(), &id)?;
            let primary_image =
                kind == "chat" && attachments::image_mime_from_bytes(&file.bytes).is_some();
            let has_image = primary_image || extras.iter().any(|file| file.image);
            let text = if !primary_image && (kind == "chat" || project.is_some()) {
                library::extract_text(file.name, &file.bytes)
            } else {
                String::new()
            };
            (
                Some(file.name),
                Some(store.stage(&file.bytes)?),
                text,
                has_image,
                file.original,
                extras,
            )
        } else {
            (None, None, String::new(), false, None, Vec::new())
        };
    let tx = write_transaction(db)?;
    if previously_submitted(&tx, &id, &fingerprint)? {
        return Ok(json!({"id":id}));
    }
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM job_extra_attachments WHERE id=?1)",
        [&id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Problem::conflict("消息标识与已有附件重复。"));
    }
    attachments::batch::ensure_ids_available(&tx, &extra_files)?;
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
    if kind == "chat" && !is_dot && handoff::requested(&body, prompt) {
        let project = project
            .as_deref()
            .ok_or_else(|| Problem::bad("请在项目对话里交办热仿真与测温接力。"))?;
        handoff::submit(
            &tx,
            &id,
            &fingerprint,
            &conversation,
            project,
            prompt,
            body.get("target"),
        )?;
        dot::followup::cancel(&tx, &conversation)?;
        tx.commit()?;
        return Ok(json!({"id":id}));
    }
    let manage = allowed.is_some_and(|p| p.ai_write != 0) && body["manage_files"] == true;
    let store_only = kind == "chat" && prompt.trim().is_empty() && filename.is_some() && !has_image;
    let (provider, model, effort, history, chatgpt_plan) = if kind == "chat" && !store_only {
        let configuration = model_settings::load(&tx)?;
        let provider = match &body["provider"] {
            Value::Null => configuration.default.as_str(),
            Value::String(name) if name.is_empty() => configuration.default.as_str(),
            Value::String(name) if model_providers::get(name).is_some() => name,
            _ => return Err(Problem::bad("未知的 AI 连接。")),
        };
        if provider.is_empty() {
            return Err(Problem::conflict(
                "还没有聊天默认模型。请在「设置 → 模型连接」接入服务并保存模型。",
            ));
        }
        let preference = optional_text(&body, "model", 120)?;
        let mut model = if provider == "codex" && body["model_auto"] == true {
            ""
        } else if preference.is_empty() {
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
        let plan = if provider == "codex" {
            chatgpt::Account::read(store)?
        } else {
            None
        };
        if let Some(account) = &plan {
            if !account.ready() {
                return Err(Problem::conflict("请在设置中重新授权 ChatGPT 套餐。"));
            }
            if !body["session"].is_null() && body["session"] != "" {
                return Err(Problem::bad("已有 Codex CLI 会话请使用原设备继续。"));
            }
            model = account.model(model).or_else(|error| {
                if preference.is_empty() {
                    account.model("")
                } else {
                    Err(error)
                }
            })?;
        }
        let supports_effort = |effort: &str| {
            plan.as_ref().map_or_else(
                || model_catalog::efforts(provider, model).contains(&effort),
                |account| account.supports_effort(model, effort),
            )
        };
        let effort = match optional_text(&body, "effort", 12)? {
            "" => configuration
                .model_efforts
                .get(provider)
                .map_or("", String::as_str),
            "auto" => "",
            value if supports_effort(value) => value,
            _ => return Err(Problem::bad("所选模型不支持这个思考强度。")),
        };
        let effort = if supports_effort(effort) { effort } else { "" };
        (
            provider.to_owned(),
            model.to_owned(),
            effort.to_owned(),
            history(&tx, &conversation, project.as_deref(), None)?,
            plan.is_some(),
        )
    } else {
        (
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
            false,
        )
    };
    let capability = match kind {
        "pdf" => "pdf",
        "research" => crate::research::operation(&body)?,
        _ => &provider,
    };
    let previous = if provider == "codex" && !chatgpt_plan {
        crate::research::previous_device(&tx, &conversation)?
    } else {
        None
    };
    let target = if store_only {
        String::new()
    } else {
        target(
            store,
            &tx,
            body.get("target"),
            addressed.as_ref(),
            previous.as_deref(),
            capability,
            !effort.is_empty(),
        )?
    };
    let workspace_id = optional_text(&body, "workspace_id", 24)?;
    if !workspace_id.is_empty() {
        if kind != "chat"
            || is_dot
            || prompt.trim().is_empty()
            || body["target"].as_str() != Some(target.as_str())
        {
            return Err(Problem::bad(
                "请在普通聊天中指定执行设备和工作目录，并输入要执行的事项。",
            ));
        }
        let advertised: String =
            tx.query_row("SELECT caps FROM devices WHERE id=?1", [&target], |row| {
                row.get(0)
            })?;
        if !has_workspace(
            &serde_json::from_str::<Vec<String>>(&advertised)?,
            workspace_id,
        ) {
            return Err(Problem::conflict(
                "所选设备没有开放该工作目录，请检查设备上的授权。",
            ));
        }
    }
    let attachment_context = if kind == "chat" && filename.is_none() {
        tx.query_row(
            "SELECT CASE WHEN filename IS NOT NULL THEN id END,prompt
             FROM jobs WHERE conversation=?1 AND project IS ?2 AND kind='chat'
             ORDER BY created DESC,id DESC LIMIT 1",
            params![conversation, project],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
        .filter(|(_, prompt)| prompt.trim().is_empty())
        .and_then(|(attachment, _)| attachment)
    } else {
        None
    };
    let input_sha = input
        .as_ref()
        .filter(|_| original.is_none())
        .map(|input| &input.sha);
    let input_text = extracted
        .chars()
        .take(ATTACHMENT_TEXT_LIMIT)
        .collect::<String>();
    let status = if store_only { "done" } else { "queued" };
    tx.execute("INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,filename,input_sha,project,manage_files,input_text,dot_project,status,effort,attachment_context,workspace_id)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
        params![id,fingerprint,conversation,now(),prompt,kind,target,provider,model,serde_json::to_string(&history)?,filename,input_sha,project,manage,input_text,dot_project,status,effort,attachment_context,workspace_id])?;
    if kind == "chat" {
        dot::followup::cancel(&tx, &conversation)?;
    }
    if !store_only {
        crate::research::attach(&tx, &id, project.as_deref(), &body, kind, &provider)?;
    }
    references::capture(&tx, &id, &body["references"])?;
    if kind == "chat"
        && !store_only
        && let Some(project) = &project
    {
        let explicit = body["references"].as_array().map_or(0, Vec::len);
        references::capture_project_archive(&tx, &id, project, &conversation, prompt, explicit)?;
    }
    if let Some(input) = input {
        let bytes = i64::try_from(input.length).map_err(Problem::internal)?;
        let sha = store.publish(input)?;
        if let Some(original) = original {
            original.register(&tx, &id, &sha)?;
        } else if let (Some(project), Some(name)) = (&project, filename) {
            library::chat_materials::uploaded(
                &tx,
                project,
                &id,
                "attachment",
                (name, &sha, bytes),
                &extracted,
            )?;
        }
    }
    attachments::batch::publish(store, &tx, &id, project.as_deref(), extra_files)?;
    tx.commit()?;
    Ok(json!({"id":id}))
}

pub(crate) fn stop_reply(
    db: &mut Connection,
    id: &str,
    replies: &crate::replies::Replies,
) -> Result<bool> {
    let tx = write_transaction(db)?;
    let (kind, status, retried) = tx
        .query_row(
            "SELECT kind,status,EXISTS(SELECT 1 FROM job_retries WHERE original=?1)
             FROM jobs WHERE id=?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| Problem::missing("未找到这条回复。"))?;
    if kind != "chat" {
        return Err(Problem::bad("只能停止对话中的回复。"));
    }
    if retried || !matches!(status.as_str(), "queued" | "running") {
        return Ok(status == "stopped");
    }
    // Stream publication validates the same lease under the write lock.
    let partial = replies.partial_text(id);
    tx.execute(
        "UPDATE jobs SET status='stopped',message=?2,touched=?3 WHERE id=?1",
        params![id, partial, now()],
    )?;
    tx.commit()?;
    Ok(true)
}

pub(crate) fn retry(
    store: &Store,
    db: &mut Connection,
    previous: &str,
    body: &Value,
) -> Result<Value> {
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
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM job_image_previews p JOIN jobs j ON j.id=p.job
         WHERE p.job=?1 AND j.input_sha IS NULL)",
        [&previous],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Problem::conflict("原图还在上传。请在原图上传后重试。"));
    }
    let (can_retry, workspace) = tx
        .query_row(
            "SELECT status='error' OR (status='running' AND coalesce(touched,0)<=?2),workspace_id<>''
         FROM jobs WHERE id=?1 AND kind<>'followup'",
            params![previous, now() - ONLINE_FOR],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?
        .ok_or_else(|| Problem::missing("未找到要重跑的任务。"))?;
    if workspace {
        return Err(Problem::conflict(
            "请先核对工作目录中的执行结果，再在对话中重新交办。",
        ));
    }
    if !can_retry {
        return Err(Problem::conflict("任务已有结果、还在排队或仍在运行。"));
    }
    let deleted_project: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs j
         LEFT JOIN projects p ON p.id=coalesce(j.project,j.dot_project)
         WHERE j.id=?1 AND coalesce(j.project,j.dot_project) IS NOT NULL AND p.id IS NULL)",
        [&previous],
        |row| row.get(0),
    )?;
    if deleted_project {
        return Err(Problem::conflict(
            "原任务的项目已删除。可在当前对话提交新任务。",
        ));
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
    let override_target = if let Some(target) = body.get("target").filter(|value| !value.is_null())
    {
        let choice = bounded(target, 80, false)?;
        Some(retry_target(store, &tx, &previous, choice)?)
    } else {
        None
    };
    let inserted = tx.execute(
        "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,
                         context,filename,input,input_sha,project,manage_files,input_text,dot_project,effort,attachment_context)
         SELECT ?1,?2,conversation,?3,prompt,kind,coalesce(?5,target),provider,model,context,filename,input,input_sha,project,manage_files,input_text,dot_project,effort,attachment_context
         FROM jobs WHERE id=?4 ON CONFLICT(id) DO NOTHING",
        params![id,format!("retry:{previous}"),now(),previous,override_target],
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
    handoff::retry(&tx, &previous, &id)?;
    tx.execute("DELETE FROM staged_job_outputs WHERE job=?1", [&previous])?;
    tx.commit()?;
    Ok(json!({"id":id}))
}

fn retry_target(store: &Store, db: &Connection, previous: &str, choice: &str) -> Result<String> {
    let (origin, kind, provider, manages_files, effort): (String, String, String, bool, bool) = db
        .query_row(
            "SELECT target,kind,provider,manage_files,effort<>'' FROM jobs WHERE id=?1",
            [previous],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
    let capability = portable_capability(&kind, &provider, manages_files).ok_or_else(|| {
        Problem::conflict("这条任务依赖原设备上的会话、资料权限或工具。请在原设备恢复后重跑。")
    })?;
    let devices = select(
        db,
        "SELECT id,seen,caps,managed_connections FROM devices
         WHERE id<>?1 AND seen>?2 AND (?3='auto' OR id=?3) ORDER BY id='center' DESC,seen DESC,id",
        &[&origin, &(now() - ONLINE_FOR), &choice],
        DeviceRow::read,
    )?;
    let vault = Vault::read(store.provider_vault())?;
    let plan_ready = chatgpt_ready(store)?;
    for device in devices {
        let mut caps = device.capabilities(&vault, plan_ready)?;
        capabilities::filter_disabled(db, &device.id, &mut caps)?;
        if caps.iter().any(|cap| cap == capability)
            && (!effort || caps.iter().any(|cap| cap == MODEL_EFFORT))
        {
            return Ok(device.id);
        }
    }
    Err(Problem::conflict("当前没有另一台在线设备能执行这条任务。"))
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

fn history(
    db: &Connection,
    conversation: &str,
    project: Option<&str>,
    before: Option<(f64, &str)>,
) -> Result<Vec<Value>> {
    let (created, id) = before.unzip();
    let turns = select(
        db,
        "SELECT id,prompt,substr(message,1,12000),filename,input_sha,input_text,kind
         FROM jobs WHERE conversation=?1 AND (project IS ?2 OR project IS NULL)
         AND (?3 IS NULL OR (created,id)<(?3,?4))
         AND (status='done' OR (status='stopped' AND kind='chat' AND message<>''))
         AND (kind<>'dot' OR prompt<>'' OR followup_from IS NOT NULL)
         ORDER BY created DESC,id DESC LIMIT 24",
        &[&conversation, &project, &created, &id],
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
    for (id, prompt, mut message, name, sha, text, kind) in turns {
        let assistant_update = kind == "dot" && prompt.is_empty();
        let attachment = model_prompt(String::new(), name.as_deref(), sha.as_deref(), &text, &kind);
        let mut notes = String::new();
        references::append_prompt(
            if assistant_update {
                &mut message
            } else {
                &mut notes
            },
            &references::for_job(db, &id)?,
        );
        let size = prompt.chars().count()
            + message.chars().count()
            + notes.chars().count()
            + attachment.chars().count();
        let Some(budget) = remaining.checked_sub(size) else {
            break;
        };
        remaining = budget;
        if !message.is_empty() {
            context.push(json!({"role":"assistant","content":message}));
        }
        if !notes.is_empty() {
            context.push(json!({"role":"reference","content":notes}));
        }
        if !attachment.is_empty() {
            context.push(json!({"role":"reference","content":attachment,"attachment":true}));
        }
        if !assistant_update && !prompt.trim().is_empty() {
            context.push(json!({"role":"user","content":prompt}));
        }
    }
    context.reverse();
    Ok(context)
}

fn target(
    store: &Store,
    db: &Connection,
    choice: Option<&Value>,
    addressed: Option<&dispatch::Addressed<'_>>,
    pinned: Option<&str>,
    capability: &str,
    effort: bool,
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
    let plan_ready = chatgpt_ready(store)?;
    for device in devices {
        let mut caps = device.capabilities(&vault, plan_ready)?;
        capabilities::filter_disabled(db, &device.id, &mut caps)?;
        if (!effort || caps.iter().any(|item| item == MODEL_EFFORT))
            && ((request != "auto" && !directed_model && device.seen == 0.0)
                || caps.iter().any(|item| item == capability))
            && capabilities::allows_operation(db, &device.id, capability)?
        {
            return Ok(device.id);
        }
    }
    if effort {
        return Err(Problem::conflict(
            "没有支持该模型及思考强度设置的执行端。请更新执行端，或在选项中改用模型默认。",
        ));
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
    effort: String,
    attachment_context: Option<String>,
    created: f64,
    workspace_id: String,
}

fn has_workspace(caps: &[String], selected: &str) -> bool {
    caps.iter()
        .any(|cap| workspaces::directory(cap).is_some_and(|(id, _)| id == selected))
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
                matches!(*value, "pdf" | COMPATIBLE_API)
                    || model_providers::get(value).is_some_and(|provider| {
                        matches!(provider.route, Route::NativeKey | Route::Subscription)
                    })
                    || crate::research::OPS.contains(value)
            })
            .ok_or_else(invalid_caps)?;
        if !capabilities.iter().any(|value| value == capability) {
            capabilities.push(capability.to_owned());
        }
    }
    let workspace_caps = body["workspaces"].as_array();
    if let Some(advertised) = workspace_caps {
        if advertised.len() > workspaces::MAX_DIRECTORIES + 2 {
            return Err(invalid_caps());
        }
        for entry in advertised {
            let name = entry
                .as_str()
                .filter(|name| {
                    *name == workspaces::TERMINAL || workspaces::directory(name).is_some()
                })
                .ok_or_else(invalid_caps)?;
            if !capabilities.iter().any(|capability| capability == name) {
                capabilities.push(name.to_owned());
            }
        }
    } else if !body["workspaces"].is_null() {
        return Err(invalid_caps());
    }
    if body[workspaces::WINDOWS_TERMINAL] == true
        && has_workspace(&capabilities, workspaces::CONVERSATION_DIRECTORY)
    {
        capabilities.push(workspaces::WINDOWS_TERMINAL.to_owned());
    }
    if body[ANTHROPIC_MESSAGES] == true {
        capabilities.push(ANTHROPIC_MESSAGES.to_owned());
    }
    if body[chatgpt::CAPABILITY] == true {
        capabilities.push(chatgpt::CAPABILITY.to_owned());
    }
    let supports_effort = body[MODEL_EFFORT] == true;
    if supports_effort {
        capabilities.push(MODEL_EFFORT.to_owned());
    }
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let clock = now();
    let caps = serde_json::to_string(&capabilities)?;
    let plan = chatgpt::Account::read(store)?;
    let managed = body["managed_connections"].as_bool().unwrap_or(false);
    tx.execute(
        "UPDATE devices SET seen=?1,caps=?2,managed_connections=?3 WHERE id=?4",
        params![clock, caps, managed, device.id],
    )?;
    capabilities::record(&tx, &device.id, body.get("capability_report"), clock)?;
    add_chatgpt(
        &mut capabilities,
        plan.as_ref().map(chatgpt::Account::ready),
    );
    model_settings::device_ready(&tx, &capabilities)?;
    let parallel = device.id == "center" && body["parallel_chat"] == true;
    let exclusive_codex = parallel && body["workspace_write"] == true;
    let cutoff = clock - ONLINE_FOR;
    // Keep a canceled job exclusive to its conversation until the worker has exited it.
    let (active, exclusive): (bool, bool) = tx.query_row(
        "WITH busy AS (
            SELECT kind,provider FROM jobs WHERE target=?1 AND touched>?2
            AND (status='running' OR (status='stopped' AND confirm_stop=1))
         )
         SELECT EXISTS(SELECT 1 FROM busy),
             EXISTS(SELECT 1 FROM busy WHERE kind<>'chat' OR (?3 AND provider='codex'))",
        params![device.id, cutoff, exclusive_codex],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if (!parallel && active) || exclusive {
        tx.commit()?;
        return Ok(Value::Null);
    }
    let vault = if managed {
        Vault::read(store.provider_vault())?
    } else {
        Vault::default()
    };
    add_managed(&mut capabilities, managed, &vault, &device.id);
    crate::capabilities::filter_disabled(&tx, &device.id, &mut capabilities)?;
    if capabilities.is_empty() {
        tx.commit()?;
        return Ok(Value::Null);
    }
    let handoff_jobs = handoff::next_jobs(&tx, &device.id, &capabilities, cutoff)?;
    let caps = serde_json::to_string(&capabilities)?;
    let foreground = tx
        .query_row(
            "SELECT q.id,q.kind,q.provider FROM jobs q WHERE (q.target=?1 OR q.id IN (?7,?8)) AND q.status='queued'
         AND (q.effort='' OR ?3)
         AND (q.workspace_id='' OR ?6) AND q.kind<>'followup' AND (CASE WHEN q.kind='pdf' THEN 'pdf'
         WHEN q.kind='research' THEN (SELECT operation FROM research_jobs r WHERE r.job=q.id)
         ELSE q.provider END) IN (SELECT value FROM json_each(?2))
         AND (NOT ?5 OR NOT EXISTS (
            SELECT 1 FROM jobs r WHERE r.conversation=q.conversation AND r.target=?1
            AND r.touched>?4 AND (r.status='running' OR (r.status='stopped' AND r.confirm_stop=1))
         ))
         ORDER BY q.created,q.id LIMIT 1",
            params![
                device.id,
                caps,
                supports_effort,
                cutoff,
                parallel && active,
                workspace_caps.is_some(),
                handoff_jobs[0],
                handoff_jobs[1]
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let candidate = match foreground {
        // Let exclusive work reach the front before admitting more concurrent chats.
        Some((_, kind, provider))
            if active && (kind != "chat" || (exclusive_codex && provider == "codex")) =>
        {
            None
        }
        Some((id, _, _)) => Some(id),
        None if !active && device.id == "center" && body["conversation_followup"] == true => {
            dot::followup::next_due(&tx, &caps, clock, cutoff)?
        }
        None => None,
    };
    let Some(candidate) = candidate else {
        tx.commit()?;
        return Ok(Value::Null);
    };
    let job = tx.query_row(
        "SELECT id,kind,prompt,provider,model,context,coalesce(project,dot_project),manage_files,
         filename,input_sha,input,input_text,conversation,effort,attachment_context,created,workspace_id
         FROM jobs WHERE id=?1",
        [candidate],
        |row| {
            Ok(Claim {
                id: row.get(0)?,
                kind: row.get(1)?,
                prompt: row.get(2)?,
                provider: row.get(3)?,
                model: row.get(4)?,
                context: row.get(5)?,
                project: row.get(6)?,
                manage_files: row.get(7)?,
                filename: row.get(8)?,
                input_sha: row.get(9)?,
                input: row.get(10)?,
                input_text: row.get(11)?,
                conversation: row.get(12)?,
                effort: row.get(13)?,
                attachment_context: row.get(14)?,
                created: row.get(15)?,
                workspace_id: row.get(16)?,
            })
        },
    )?;
    if !job.workspace_id.is_empty() && !has_workspace(&capabilities, &job.workspace_id) {
        tx.execute(
            "UPDATE jobs SET status='error',message=?2,touched=?3 WHERE id=?1",
            params![job.id, "所选工作目录的授权已撤销。", clock],
        )?;
        tx.commit()?;
        return Ok(Value::Null);
    }
    // The claiming device grants its own per-conversation directory.
    let workspace_id = if job.workspace_id.is_empty()
        && job.kind == "chat"
        && job.conversation != dot::assistant::CONVERSATION
        && has_workspace(&capabilities, workspaces::CONVERSATION_DIRECTORY)
    {
        workspaces::CONVERSATION_DIRECTORY
    } else {
        job.workspace_id.as_str()
    };
    let blob = if job.kind == "pdf"
        || (job.kind == "chat" && job.filename.is_some() && job.input_text.is_empty())
    {
        store.blob(job.input_sha.as_deref(), job.input)?
    } else {
        None
    };
    let (pdf, mut image) = match (job.kind.as_str(), blob) {
        ("pdf", Some(blob)) => (Some(blob.encode()?), None),
        ("chat", Some(blob)) => (
            None,
            attachments::image_metadata(blob, job.input_sha.as_deref())?,
        ),
        _ => (None, None),
    };
    if let Some(source) = job.attachment_context.as_deref() {
        let (sha, legacy): (Option<String>, Option<Vec<u8>>) = tx.query_row(
            "SELECT input_sha,input FROM jobs WHERE id=?1",
            [source],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if let Some(blob) = store.blob(sha.as_deref(), legacy)? {
            image = attachments::image_metadata(blob, sha.as_deref())?;
        }
    }
    if job.kind == "chat" {
        let source = job.attachment_context.as_deref().unwrap_or(&job.id);
        if let Some((sha, file)) = attachments::preview(store, &tx, source)? {
            image = attachments::image_metadata(file.blob, Some(&sha))?;
        }
        if image.is_none()
            && let Some((id, sha)) = extra_image(&tx, source)?
        {
            image = attachments::image_metadata(attachment(store, &tx, &id)?.blob, Some(&sha))?;
        }
    }
    if image.is_some() && body["chat_images"] != true {
        tx.execute(
            "UPDATE jobs SET status='error',message=?1,touched=?2 WHERE id=?3",
            params![
                "这个执行端需要更新后才能把图片交给模型。原图已保存在对话里。",
                clock,
                job.id
            ],
        )?;
        tx.commit()?;
        return Ok(Value::Null);
    }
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
    let previous_reply_arrived = parallel
        && job.kind == "chat"
        && tx.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM job_retries WHERE retry=?1)
             AND EXISTS(SELECT 1 FROM jobs WHERE conversation=?2 AND (project IS ?3 OR project IS NULL)
                 AND (created,id)<(?4,?1) AND touched>=?4 AND status IN ('done','stopped'))",
            params![job.id, job.conversation, job.project, job.created],
            |row| row.get::<_, bool>(0),
        )?;
    let mut context: Vec<Value> = if previous_reply_arrived {
        let context = history(
            &tx,
            &job.conversation,
            job.project.as_deref(),
            Some((job.created, &job.id)),
        )?;
        tx.execute(
            "UPDATE jobs SET context=?1 WHERE id=?2",
            params![serde_json::to_string(&context)?, job.id],
        )?;
        context
    } else {
        serde_json::from_str(&job.context)?
    };
    let lease = auth::token::<24>()?;
    let plan = plan.filter(|account| {
        account.ready()
            && job.provider == "codex"
            && matches!(job.kind.as_str(), "chat" | "followup")
            && capabilities.iter().any(|cap| cap == chatgpt::CAPABILITY)
    });
    let model = if let Some(account) = &plan {
        match account.model(&job.model) {
            Ok(model) => model,
            Err(error) if job.kind == "followup" => account.model("").map_err(|_| error)?,
            Err(_) => {
                tx.execute(
                    "UPDATE jobs SET status='error',message=?2,touched=?3 WHERE id=?1",
                    params![
                        job.id,
                        "ChatGPT 套餐的模型列表已变化，请重新选择模型。",
                        clock
                    ],
                )?;
                tx.commit()?;
                return Ok(Value::Null);
            }
        }
    } else {
        job.model.as_str()
    };
    let source = match (job.kind.as_str(), job.provider.as_str()) {
        ("chat" | "followup", "codex") if plan.is_some() => chatgpt::CAPABILITY,
        ("chat" | "followup", "codex") => "local_codex",
        ("chat" | "followup", provider) if managed && vault.configured(provider) => "managed",
        ("chat" | "followup", _) => "environment",
        _ => "",
    };
    let session = if job.kind == "chat" && source == "local_codex" {
        crate::research::session_for_job(&tx, &job.id)?
    } else {
        Value::Null
    };
    let references = references::for_job(&tx, &job.id)?;
    let separated = job.kind == "chat" && body["literal_chat"] == true;
    let attachment_reads = separated && body["attachment_reads"] == true;
    let attachment_index = if attachment_reads {
        attachments::reader::manifest(&tx, &job.id)?
    } else {
        Vec::new()
    };
    let mut notes = if job.kind == "chat" && job.conversation == dot::assistant::CONVERSATION {
        dot::assistant::chat_notes(&tx, job.project.as_deref())?
    } else if job.kind == "chat"
        && job.provider == "codex"
        && let Some(update) = dot::followup::context_for_codex(&tx, &job.conversation)?
    {
        format!("同一对话中助手刚发布了这条进展，仅供回答参考。\n{update}")
    } else {
        String::new()
    };
    if separated {
        use std::fmt::Write as _;
        context.retain(|entry| {
            if entry["role"] != "reference" {
                return true;
            }
            if let Some(text) = entry["content"].as_str() {
                if attachment_reads
                    && (entry["attachment"] == true
                        || text.trim_start().starts_with("附件（参考资料）："))
                {
                    return false;
                }
                let _ = writeln!(notes, "\n历史附件或引用：{}", text.trim());
            }
            false
        });
    } else {
        for entry in &mut context {
            if entry["role"] == "reference" {
                entry["role"] = json!("user");
                if let Some(entry) = entry.as_object_mut() {
                    entry.remove("attachment");
                }
            }
        }
    }
    let prompt = if job.kind == "followup" {
        let checked_at: String =
            tx.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')", [], |row| {
                row.get(0)
            })?;
        format!("复查时间（UTC）：{checked_at}\n{}", job.prompt)
    } else {
        job.prompt
    };
    tx.execute(
        "UPDATE jobs SET status='running',touched=?1,lease=?2,credential_source=?3,lease_device=?4,
             lease_project=?5,confirm_stop=?6,target=?8,workspace_id=?9,
             lease_chatgpt_account=?10,model=?11 WHERE id=?7",
        params![
            clock,
            lease,
            source,
            device.hash,
            job.project,
            (parallel || !workspace_id.is_empty()) && body["stop_reply"] == true,
            job.id,
            device.id,
            workspace_id,
            plan.as_ref()
                .map_or("", |account| account.generation.as_str()),
            model
        ],
    )?;
    tx.commit()?;
    let prompt = if separated {
        if image.is_none() && !attachment_reads {
            notes = model_prompt(
                notes,
                job.filename.as_deref(),
                job.input_sha.as_deref(),
                &job.input_text,
                &job.kind,
            );
        }
        references::append_prompt(&mut notes, &references);
        prompt
    } else {
        let mut legacy_prompt = if notes.is_empty() {
            prompt
        } else {
            format!("{notes}\n\n用户本次消息：\n{prompt}")
        };
        if image.is_none() {
            legacy_prompt = model_prompt(
                legacy_prompt,
                job.filename.as_deref(),
                job.input_sha.as_deref(),
                &job.input_text,
                &job.kind,
            );
        }
        references::append_prompt(&mut legacy_prompt, &references);
        legacy_prompt
    };
    let mut response = json!({"id":job.id,"lease":lease,"kind":job.kind,"prompt":prompt,"provider":job.provider,
        "model":model,"context":context,"project":job.project,"manage_files":job.manage_files,"filename":job.filename,
        "credential_source":source});
    if job.kind == "chat" {
        response["conversation"] = json!(job.conversation);
        response["subagents"] = Value::Bool(true);
    }
    if !workspace_id.is_empty() {
        response["workspace_id"] = json!(workspace_id);
        if job.kind == "chat" && body["workspace_activity"] == true {
            response["workspace_activity"] = Value::Bool(true);
        }
    }
    if parallel {
        response["parallel_chat"] = Value::Bool(true);
    }
    if job.kind == "chat"
        && job.project.is_some()
        && job.conversation != dot::assistant::CONVERSATION
    {
        response["draft_outputs"] = json!(true);
        response["project_conversations"] = json!(true);
    }
    if !job.effort.is_empty() {
        response["effort"] = json!(job.effort);
    }
    if separated && !notes.trim().is_empty() {
        response["notes"] = json!(notes.trim());
    }
    if attachment_reads {
        response["attachment_reads"] = json!(true);
        response["attachments"] = json!(attachment_index);
    }
    response["pdf"] = pdf.map_or(Value::Null, Value::String);
    if let Some(image) = image {
        response["image"] = image;
    }
    if job.kind == "chat" && body["live_replies"] == true {
        response["live_replies"] = Value::Bool(true);
        response["live_reasoning"] = Value::Bool(true);
    }
    if job.kind == "chat" && body["stop_reply"] == true {
        response["stop_reply"] = Value::Bool(true);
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
    if !matches!(job.kind.as_str(), "chat" | "followup")
        || job.credential_source != "managed"
        || body
            .get("provider")
            .is_some_and(|value| value.as_str() != Some(&job.provider))
    {
        return Err(forbidden());
    }
    let vault = Vault::read(store.provider_vault())?;
    let definition = model_providers::get(&job.provider).ok_or_else(forbidden)?;
    if !vault.available_on(definition, &device.id) {
        return Err(forbidden());
    }
    let grant = vault.dispatch(job.provider).ok_or_else(forbidden)?;
    tx.commit()?;
    Ok(grant)
}

pub(crate) fn chatgpt_lease(
    db: &Connection,
    device: &Device,
    body: &Value,
) -> Result<(String, String)> {
    device.authenticate(db)?;
    let job = live_job(db, device, body)?;
    if job.provider != "codex"
        || job.credential_source != chatgpt::CAPABILITY
        || !matches!(job.kind.as_str(), "chat" | "followup")
    {
        return Err(Problem::forbidden("当前任务无权使用 ChatGPT 套餐连接。"));
    }
    Ok(db.query_row(
        "SELECT lease_chatgpt_account,model FROM jobs WHERE id=?1",
        [&job.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

pub(crate) struct LiveJob {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) project: Option<String>,
    pub(crate) manage_files: bool,
    pub(crate) conversation: String,
    pub(crate) workspace_id: String,
    provider: String,
    credential_source: String,
}

pub(crate) fn live_job(db: &Connection, device: &Device, body: &Value) -> Result<LiveJob> {
    let denied = || Problem::forbidden("任务没有可用的执行租约。");
    let id = uuid(&body["id"]).map_err(|_| denied())?;
    let lease = bounded(&body["lease"], 128, false).map_err(|_| denied())?;
    let (job, saved) = db.query_row(
        "SELECT kind,lease_project,manage_files,provider,credential_source,lease,conversation,workspace_id
         FROM jobs j WHERE id=?1 AND target=?2 AND (lease_device IS NULL OR lease_device=?3)
         AND status='running' AND touched>?4 AND NOT EXISTS(SELECT 1 FROM job_retries r WHERE r.original=j.id)",
        params![id, device.id, device.hash, now()-ONLINE_FOR],
        |row| Ok((LiveJob { id: id.clone(), kind:row.get(0)?, project:row.get(1)?, manage_files:row.get(2)?,
            provider:row.get(3)?, credential_source:row.get(4)?, conversation:row.get(6)?,
            workspace_id:row.get(7)? },row.get::<_, String>(5)?)),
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
    let renewed = tx.execute(
        "UPDATE jobs SET touched=?1 WHERE id=?2 AND target=?3 AND lease=?4 AND status='running'
        AND (credential_source NOT IN ('managed','chatgpt_plan') OR touched>?5)
        AND (lease_device IS NULL OR lease_device=?6)
        AND NOT EXISTS(SELECT 1 FROM job_retries WHERE original=?2)
        AND (touched>?5 OR NOT EXISTS(
            SELECT 1 FROM jobs AS other WHERE other.target=?3 AND other.id<>?2 AND other.touched>?5
            AND (other.status='running' OR (other.status='stopped' AND other.confirm_stop=1))
        ))",
        params![clock, id, device.id, lease, clock - ONLINE_FOR, device.hash],
    )?;
    let status = if body["wait_for_stop"] == true {
        let stopped = renewed == 0
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs
             WHERE id=?1 AND target=?2 AND lease=?3 AND (lease_device IS NULL OR lease_device=?4)
             AND kind='chat' AND status='stopped')",
                params![id, device.id, lease, device.hash],
                |row| row.get::<_, bool>(0),
            )?;
        json!({"ok":true,"active":renewed != 0,"stopped":stopped})
    } else {
        json!({"ok":true})
    };
    tx.commit()?;
    Ok(status)
}

struct OutcomeJob {
    kind: String,
    project: Option<String>,
    terminal: bool,
    confirm_stop: bool,
    workspace: bool,
}

fn outcome_job(db: &Connection, device: &Device, id: &str, lease: &str) -> Result<OutcomeJob> {
    let invalid = || Problem::conflict("执行凭据与任务不一致。");
    let (kind, terminal, saved_lease, project, confirm_stop, workspace) = db
        .query_row(
            "SELECT kind,status IN ('done','error','stopped') OR EXISTS(SELECT 1 FROM job_retries WHERE original=?1),
                    lease,project,status='stopped' AND confirm_stop=1,workspace_id<>''
             FROM jobs WHERE id=?1 AND target=?2 AND (lease_device IS NULL OR lease_device=?3)",
            params![id, device.id, device.hash],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, bool>(5)?,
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
        confirm_stop,
        workspace,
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
    let workspace_log = if job.workspace {
        optional_text(body, "workspace_log", 24 * 1024)?
    } else {
        ""
    };
    if job.terminal {
        if job.confirm_stop {
            let tx = write_transaction(db)?;
            device.authenticate(&tx)?;
            if outcome_job(&tx, device, &id, lease)?.confirm_stop {
                tx.execute(
                    "UPDATE jobs SET confirm_stop=0,workspace_log=?2 WHERE id=?1",
                    params![id, workspace_log],
                )?;
            }
            tx.commit()?;
        }
        return Ok(json!({"ok":true}));
    }
    if job.kind == "followup" {
        let tx = write_transaction(db)?;
        device.authenticate(&tx)?;
        if !outcome_job(&tx, device, &id, lease)?.terminal {
            dot::followup::finish(&tx, &id, body, now())?;
        }
        tx.commit()?;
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
    let effort = optional_text(body, "actual_effort", 12)?;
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
    if job.confirm_stop {
        // A stop can land while a normal receipt is being prepared.
        tx.execute(
            "UPDATE jobs SET confirm_stop=0,workspace_log=?2 WHERE id=?1",
            params![id, workspace_log],
        )?;
    }
    if !job.terminal {
        let status = if error.is_empty() { "done" } else { "error" };
        crate::research::complete(store, &tx, &id, body, error.is_empty())?;
        let sha = blob
            .map(|blob| store.publish(blob))
            .transpose()?
            .unwrap_or_default();
        let clock = now();
        // A failure before the model starts can still be retried on another device.
        tx.execute(
            "UPDATE jobs SET status=?1,touched=?2,message=?3,actual_model=?4,provider_request=?5,
            pages=?6,result_sha256=?7,model_requested=?8,failure_code=?9,
            actual_effort=CASE WHEN effort=?11 AND ?1='done' THEN ?11 ELSE '' END,workspace_log=?12,
            workspace_id=CASE WHEN workspace_id=?13 AND ?1='error' AND NOT ?8 AND ?7='' AND ?12=''
                              THEN '' ELSE workspace_id END WHERE id=?10",
            params![
                status,
                clock,
                message,
                model,
                request,
                pages,
                sha,
                requested,
                failure,
                id,
                effort,
                workspace_log,
                workspaces::CONVERSATION_DIRECTORY
            ],
        )?;
        if error.is_empty() && job.kind == "research" {
            handoff::advance(&tx, &id, clock)?;
        }
        if error.is_empty() && job.kind == "chat" {
            dot::followup::schedule(&tx, &id, clock)?;
        }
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

fn extra_image(db: &Connection, job: &str) -> Result<Option<(String, String)>> {
    Ok(db
        .query_row(
            "SELECT id,input_sha FROM job_extra_attachments
         WHERE job=coalesce((SELECT original FROM job_retries WHERE retry=?1),?1) AND image=1
         ORDER BY position LIMIT 1",
            [job],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(crate) fn leased_input(
    store: &Store,
    db: &mut Connection,
    device: &Device,
    body: &Value,
) -> Result<Artifact> {
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let job = live_job(&tx, device, body)?;
    let artifact = match job.kind.as_str() {
        "research" => crate::research::leased_input(store, &tx, &job)?,
        "chat" => {
            let source: String = tx.query_row(
                "SELECT coalesce(attachment_context,id) FROM jobs WHERE id=?1",
                [&job.id],
                |row| row.get(0),
            )?;
            let mut file = match attachments::preview(store, &tx, &source)? {
                Some((_, file)) => file,
                None => attachment(store, &tx, &source)?,
            };
            if file.length > MAX_INPUT as u64 {
                return Err(Problem::bad("图片原件超出大小限制。"));
            }
            let mime = attachments::image_mime(&mut file.blob)?;
            if mime.is_none()
                && let Some((id, _)) = extra_image(&tx, &source)?
            {
                file = attachment(store, &tx, &id)?;
            }
            file.mime = match mime {
                Some(mime) => mime,
                None => attachments::image_mime(&mut file.blob)?
                    .ok_or_else(|| Problem::forbidden("当前附件不支持作为图片发送。"))?,
            };
            file
        }
        _ => return Err(Problem::forbidden("当前任务无权读取模型或科研输入。")),
    };
    tx.commit()?;
    Ok(artifact)
}

pub(crate) fn attachment_text(db: &Connection, id: &str) -> Result<String> {
    let id = identifier(id)?;
    db.query_row(
        "SELECT input_text FROM jobs WHERE id=?1 AND filename IS NOT NULL
         UNION ALL SELECT input_text FROM job_extra_attachments WHERE id=?1",
        [id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| Problem::missing("未找到该对话附件。"))
}

pub(crate) fn attachment(store: &Store, db: &Connection, id: &str) -> Result<Artifact> {
    let id = identifier(id)?;
    let missing = || Problem::missing("未找到该对话附件。");
    let (kind, filename, sha, legacy) = db
        .query_row(
            "SELECT kind,filename,input_sha,input FROM jobs WHERE id=?1 AND filename IS NOT NULL
             UNION ALL SELECT 'chat',filename,input_sha,NULL FROM job_extra_attachments WHERE id=?1",
            [&id],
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
    if sha.is_none() && legacy.is_none() && attachments::original_size(db, &id).is_ok() {
        return Err(Problem::conflict("原图还在上传，请稍后打开或下载。"));
    }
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
