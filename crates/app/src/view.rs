use crate::api::{
    Device, ExternalSources, Job, JobReference, Material, MaterialHistory, ProjectEvent, SearchHit,
    Source, State,
};
use crate::{
    Action, ActivityItem, CitationItem, DocumentItem, Entry, EvidenceItem, LeadItem, MainWindow,
    SearchItem, TimelineItem,
};
use reqwest::Url;
use slint::{ModelRc, VecModel};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn rows<T: Clone + 'static>(values: Vec<T>) -> ModelRc<T> {
    std::rc::Rc::new(VecModel::from(values)).into()
}

pub(crate) fn render(ui: &MainWindow, state: &State, project_id: &str, conversation: &str) {
    let project = state
        .projects
        .iter()
        .find(|project| project.id == project_id);
    ui.set_selected_project(project_id.into());
    ui.set_selected_thread(conversation.into());
    ui.set_version_history_available(state.supports("material_history"));
    ui.set_timeline_available(state.supports("project_timeline"));
    ui.set_sources_available(state.supports("dot_sources"));
    ui.set_research_available(state.supports("research"));
    ui.set_assign_available(
        state.supports("conversation_move")
            || (project_id.is_empty() && state.supports("conversation_project")),
    );
    ui.set_attachments_available(state.supports("chat_attachments"));
    ui.set_project_labels(rows(
        state
            .projects
            .iter()
            .map(|item| item.name.as_str().into())
            .collect(),
    ));
    let stored = state.conversations.as_deref().unwrap_or_default();
    ui.set_history_available(state.conversations.is_some());
    ui.set_selected_thread_archived(
        stored
            .iter()
            .any(|item| item.id == conversation && item.archived),
    );
    ui.set_project_name(project.map_or("独立对话", |p| p.name.as_str()).into());
    ui.set_allow_manage(project.is_some_and(|p| p.ai_write));
    ui.set_projects(rows(
        state
            .projects
            .iter()
            .map(|project| Entry {
                id: project.id.as_str().into(),
                label: project.name.as_str().into(),
            })
            .collect(),
    ));
    ui.set_device_status(rows(
        state
            .devices
            .iter()
            .map(|device| Entry {
                id: device.id.as_str().into(),
                label: format!(
                    "{} · {}",
                    device_name(&device.id),
                    if device.online { "在线" } else { "离线" }
                )
                .into(),
            })
            .collect(),
    ));

    let placements: HashMap<_, _> = stored
        .iter()
        .map(|thread| {
            (
                thread.id.as_str(),
                thread.project.as_deref().unwrap_or_default(),
            )
        })
        .collect();
    let titles: HashMap<_, _> = state
        .jobs
        .iter()
        .map(|job| (job.conversation.as_str(), job.prompt.as_str()))
        .collect();
    let mut displayed = HashSet::new();
    let mut threads = Vec::new();
    let mut independent = Vec::new();
    let archived = ui.get_history_archived();
    for job in &state.jobs {
        let id = job.conversation.as_str();
        let placement = placements
            .get(id)
            .copied()
            .unwrap_or_else(|| job.project.as_deref().unwrap_or_default());
        if job.archived != archived
            || (placement != project_id && !placement.is_empty())
            || !displayed.insert(id)
        {
            continue;
        }
        let row = Entry {
            id: id.into(),
            label: title(titles.get(id).copied().unwrap_or(&job.prompt)).into(),
        };
        if placement.is_empty() {
            independent.push(row.clone());
        }
        if placement == project_id {
            threads.push(row);
        }
    }
    ui.set_threads(rows(threads));
    ui.set_independent_threads(rows(independent));
    ui.set_conversation_name(
        titles
            .get(conversation)
            .map_or_else(String::new, |text| title(text))
            .into(),
    );
    let available: HashMap<_, _> = state
        .materials
        .iter()
        .filter(|material| material.status == "active" && material.project == project_id)
        .map(|material| (material.id.as_str(), material))
        .collect();
    let focused_job = ui.get_focused_job();
    let visible_jobs: Vec<_> = state
        .jobs
        .iter()
        .rev()
        .filter(|job| {
            job.conversation == conversation
                && (focused_job.is_empty() || focused_job == job.id.as_str())
        })
        .collect();
    ui.set_turns(rows(
        visible_jobs
            .iter()
            .map(|job| turn(state, job, &available))
            .collect(),
    ));
    ui.set_evidence(rows(evidence(state, &visible_jobs, &available)));
    ui.set_tasks(rows(
        state
            .jobs
            .iter()
            .filter(|job| {
                job.project.as_deref().unwrap_or_default() == project_id && job.archived == archived
            })
            .map(|job| summary(state, job))
            .collect(),
    ));
    render_materials(ui, state, project_id);
    render_leads(ui, state, project_id);
}

fn evidence(
    state: &State,
    jobs: &[&Job],
    available: &HashMap<&str, &Material>,
) -> Vec<EvidenceItem> {
    let mut evidence = Vec::new();
    let mut seen_sources = HashSet::new();
    let can_open_history = state.supports("material_history");
    for job in jobs.iter().rev() {
        for (index, source) in job.sources.iter().enumerate() {
            if (can_open_history
                || available
                    .get(source.id.as_str())
                    .is_some_and(|material| material.sha == source.sha))
                && seen_sources.insert((source.id.as_str(), source.sha.as_str()))
            {
                evidence.push(EvidenceItem {
                    job: job.id.as_str().into(),
                    index: index as i32,
                    label: source.name.as_str().into(),
                    detail: source_detail(source).into(),
                    excerpt: "".into(),
                    action: if can_open_history {
                        Action::OpenMaterialReference
                    } else {
                        Action::DownloadReference
                    },
                });
            }
        }
        evidence.extend(
            job.outputs
                .iter()
                .enumerate()
                .map(|(index, output)| EvidenceItem {
                    job: job.id.as_str().into(),
                    index: index as i32,
                    label: output.name.as_str().into(),
                    detail: format!("任务产物\n{}", source_detail(output)).into(),
                    excerpt: "".into(),
                    action: Action::OpenOutput,
                }),
        );
        if let Some(name) = attachment_name(state, job) {
            evidence.push(EvidenceItem {
                job: job.id.as_str().into(),
                index: 0,
                label: name.into(),
                detail: attachment_detail(job).into(),
                excerpt: "".into(),
                action: Action::DownloadAttachment,
            });
        }
        evidence.extend(
            job.references
                .iter()
                .enumerate()
                .map(|(index, source)| EvidenceItem {
                    job: job.id.as_str().into(),
                    index: index as i32,
                    label: source.title.as_str().into(),
                    detail: citation_detail(source).into(),
                    excerpt: source.excerpt.as_str().into(),
                    action: Action::OpenCitation,
                }),
        );
    }
    evidence
}

pub(crate) fn render_search(ui: &MainWindow, hits: &[SearchHit], has_more: bool) {
    ui.set_search_results(rows(
        hits.iter()
            .map(|result| SearchItem {
                key: format!("{}:{}", result.kind, result.id).into(),
                title: result.title.as_str().into(),
                excerpt: result.excerpt.as_str().into(),
                category: match (result.kind.as_str(), result.archived) {
                    ("chat", true) => "已归档对话",
                    ("chat", false) => "对话",
                    ("material", _) => "资料",
                    ("artifact", true) => "已归档成果",
                    ("artifact", false) => "成果",
                    ("decision", _) => "决定与下一步",
                    ("notice", true) => "已归档线索",
                    ("notice", false) => "线索",
                    _ => "记录",
                }
                .into(),
            })
            .collect(),
    ));
    ui.set_search_has_more(has_more);
}

pub(crate) fn render_leads(ui: &MainWindow, state: &State, project_id: &str) {
    ui.set_dot_available(state.watches.is_some() && state.notices.is_some());
    let watches = state.watches.as_deref().unwrap_or_default();
    ui.set_watches(rows(
        watches
            .iter()
            .filter(|watch| watch.project == project_id)
            .map(|watch| Entry {
                id: watch.id.as_str().into(),
                label: watch.phrase.as_str().into(),
            })
            .collect(),
    ));
    let archived = ui.get_archived_open();
    let focus = ui.get_focused_notice();
    let notices = state.notices.as_deref().unwrap_or_default();
    ui.set_leads(rows(
        notices
            .iter()
            .filter(|notice| {
                notice.project == project_id
                    && notice.archived == archived
                    && (focus.is_empty() || focus == notice.id.as_str())
            })
            .map(|notice| {
                let available = state.materials.iter().any(|material| {
                    notice.material.as_deref() == Some(material.id.as_str())
                        && material.project == project_id
                        && material.sha == notice.sha
                        && material.status == "active"
                });
                LeadItem {
                    id: notice.id.as_str().into(),
                    phrase: notice.phrase.as_str().into(),
                    source: if notice.name.is_empty() {
                        match notice.source_kind.as_deref() {
                            Some("result") => "任务结果",
                            Some("feed") => "外部来源",
                            _ => "项目资料",
                        }
                        .into()
                    } else {
                        notice.name.as_str().into()
                    },
                    excerpt: notice.excerpt.as_str().into(),
                    source_url: safe_source_url(notice.source_url.as_deref().unwrap_or(""))
                        .unwrap_or("")
                        .into(),
                    job_id: notice
                        .source_url
                        .as_deref()
                        .and_then(|url| url.strip_prefix("job:"))
                        .and_then(|id| uuid::Uuid::parse_str(id).ok())
                        .map_or_else(String::new, |id| id.to_string())
                        .into(),
                    reason: notice.reason.as_deref().unwrap_or("").into(),
                    next_step: notice.next_step.as_deref().unwrap_or("").into(),
                    material: if available || state.supports("material_history") {
                        notice.material.as_deref().unwrap_or("").into()
                    } else {
                        "".into()
                    },
                }
            })
            .collect(),
    ));
}

pub(crate) fn render_materials(ui: &MainWindow, state: &State, project_id: &str) {
    let status = if ui.get_trash_open() {
        "trash"
    } else {
        "active"
    };
    ui.set_materials(rows(
        state
            .materials
            .iter()
            .filter(|file| file.project == project_id && file.status == status)
            .map(|file| DocumentItem {
                id: file.id.as_str().into(),
                label: file.name.as_str().into(),
                detail: format!(
                    "{} · {} KB · 第 {} 版",
                    if file.text_length > 0 {
                        "可查正文"
                    } else {
                        "仅原件"
                    },
                    file.bytes.div_ceil(1024),
                    file.revision
                )
                .into(),
            })
            .collect(),
    ));
}

pub(crate) fn device_options(state: &State, targets: &[String]) -> ModelRc<slint::SharedString> {
    let mut labels = vec!["自动选择".into()];
    labels.extend(
        targets
            .iter()
            .filter_map(|id| state.devices.iter().find(|node| node.id == *id))
            .map(|node| device_label(node).into()),
    );
    rows(labels)
}

fn device_label(device: &Device) -> String {
    if device.online {
        device_name(&device.id).to_owned()
    } else {
        format!("{}（离线）", device_name(&device.id))
    }
}

pub(crate) fn render_model_connection(ui: &MainWindow, state: &State, provider: &str) {
    let mut choices = vec!["DeepSeek API".into(), "MiniMax API".into()];
    if state.has_codex() {
        choices.push("Codex 订阅".into());
    }
    ui.set_model_settings_labels(rows(choices));
    let connection = state
        .connections
        .as_ref()
        .and_then(|items| items.get(provider));
    let configured = connection.is_some_and(|connection| connection.configured);
    ui.set_model_managed(connection.is_some());
    ui.set_model_configured(configured);
    let status = if provider == "codex" {
        let online = state
            .devices
            .iter()
            .filter(|device| device.online && device.supports("codex"))
            .map(|device| device_name(&device.id))
            .collect::<Vec<_>>();
        if online.is_empty() {
            "等待已登录 Codex 的设备上线。".to_owned()
        } else {
            format!("可用执行设备 · {}", online.join("、"))
        }
    } else if configured && state.supports("model_catalog") {
        "中心已保存 API 密钥。已配对的执行设备可以按任务使用。".to_owned()
    } else if configured {
        "中心已保存 API 密钥。此中心版本仍使用原有设备授权。".to_owned()
    } else if connection.is_some() {
        "中心尚未保存此连接的 API 密钥。".to_owned()
    } else {
        "此中心版本使用执行节点配置的凭据。".to_owned()
    };
    ui.set_model_status(status.into());
}

pub(crate) fn render_history(ui: &MainWindow, history: &MaterialHistory) {
    let focus = ui.get_focused_version_sha();
    let revision = ui.get_focused_version_revision().parse::<u64>().ok();
    let requested = history
        .versions
        .iter()
        .find(|version| {
            focus == version.sha.as_str()
                && revision.is_none_or(|number| version.revision == number)
        })
        .map(|version| version.revision);
    let entries = history
        .versions
        .iter()
        .filter(|version| Some(version.revision) == requested)
        .chain(
            history
                .versions
                .iter()
                .filter(|version| Some(version.revision) != requested),
        );
    ui.set_versions(rows(
        entries
            .map(|version| DocumentItem {
                id: version.revision.to_string().into(),
                label: format!(
                    "{}第 {} 版 · {}",
                    if Some(version.revision) == requested {
                        "命中 "
                    } else {
                        ""
                    },
                    version.revision,
                    version.name
                )
                .into(),
                detail: format!(
                    "{} · {} KB · {}\nSHA-256 {}",
                    version.actor,
                    version.bytes.div_ceil(1024),
                    age(version.created),
                    version.sha
                )
                .into(),
            })
            .collect(),
    ));
    ui.set_material_activities(rows(
        history
            .produced_by
            .iter()
            .map(|item| (item, "由此任务生成"))
            .chain(history.uses.iter().map(|item| (item, "被此任务查阅")))
            .map(|(item, label)| ActivityItem {
                id: item.job.as_str().into(),
                conversation: item.conversation.as_str().into(),
                title: item.prompt.as_str().into(),
                detail: item
                    .sha
                    .as_deref()
                    .map_or_else(String::new, |sha| format!("引用 SHA-256 {sha}"))
                    .into(),
                label: label.into(),
            })
            .collect(),
    ));
}

pub(crate) fn render_timeline(ui: &MainWindow, events: &[ProjectEvent]) {
    ui.set_project_events(rows(
        events
            .iter()
            .map(|event| {
                let kind = match event.kind.as_str() {
                    "job" | "task" => "任务",
                    "question" => "提问与交办",
                    "result" => "任务结果",
                    "decision" => "决定与下一步",
                    "material" | "version" => "资料",
                    "notice" => "线索",
                    "conversation" => "对话",
                    _ => "记录",
                };
                ActivityItem {
                    id: event.id.as_str().into(),
                    conversation: event.conversation.as_deref().unwrap_or("").into(),
                    title: event.title.as_str().into(),
                    detail: event.detail.as_deref().unwrap_or("").into(),
                    label: format!("{kind} · {}", age(event.created)).into(),
                }
            })
            .collect(),
    ));
}

pub(crate) fn render_external_sources(ui: &MainWindow, records: ExternalSources) {
    ui.set_external_sources(rows(
        records
            .sources
            .into_iter()
            .map(|source| DocumentItem {
                id: source.id.into(),
                label: source.url.into(),
                detail: if let Some(error) = source.last_error.filter(|error| !error.is_empty()) {
                    format!("检查失败 · {}", error.chars().take(180).collect::<String>())
                } else {
                    source.last_checked.map_or_else(
                        || "等待中心检查".to_owned(),
                        |time| format!("已检查 · {}", age(time)),
                    )
                }
                .into(),
            })
            .collect(),
    ));
}

pub(crate) fn safe_source_url(value: &str) -> Option<&str> {
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(value)
}

fn age(created: f64) -> String {
    if !created.is_finite() || created <= 0.0 {
        return "时间未记录".to_owned();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64());
    let elapsed = (now - created).max(0.0) as u64;
    match elapsed {
        0..=59 => "刚刚".to_owned(),
        60..=3599 => format!("{} 分钟前", elapsed / 60),
        3600..=86399 => format!("{} 小时前", elapsed / 3600),
        _ => format!("{} 天前", elapsed / 86400),
    }
}

fn title(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("对话")
        .trim()
        .chars()
        .take(64)
        .collect()
}

fn device_name(id: &str) -> &str {
    if id == "center" { "中心" } else { id }
}

pub(crate) fn provider_name(id: &str) -> &str {
    match id {
        "deepseek" => "DeepSeek",
        "minimax" => "MiniMax",
        "codex" => "Codex",
        _ => id,
    }
}

fn status(state: &State, job: &Job) -> &'static str {
    match job.status.as_str() {
        "queued" => {
            let Some(device) = state
                .devices
                .iter()
                .find(|device| device.id == job.target && device.online)
            else {
                return "等待执行端上线";
            };
            let capability = match job.kind.as_str() {
                "pdf" => "pdf",
                "research" => job.operation.as_deref().unwrap_or(""),
                _ => job.provider.as_deref().unwrap_or(""),
            };
            if device.supports(capability) {
                "等待执行"
            } else {
                "等待执行端启用所需能力"
            }
        }
        "running" => "执行中",
        "uncertain" => "执行端失联，结果待确认",
        "done" => "已完成",
        "error" => "执行失败",
        _ => "状态待同步",
    }
}

fn summary(state: &State, job: &Job) -> TimelineItem {
    let provider = job.provider.as_deref().unwrap_or("");
    let model = job
        .actual_model
        .as_deref()
        .filter(|value| !value.is_empty())
        .or(job.model.as_deref());
    let target = device_name(&job.target);
    let node = job
        .request_node
        .as_deref()
        .filter(|node| !node.is_empty())
        .map(device_name);
    let location = node.map_or_else(
        || format!("分派给 {target}"),
        |node| format!("执行端 {node}"),
    );
    let detail = if job.kind == "pdf" {
        format!("{location} · PDF 转 PNG")
    } else if job.kind == "research" {
        let operation = job.operation.as_deref().unwrap_or("");
        format!("{location} · {}", crate::session::research_title(operation))
    } else if let Some(model) = model.filter(|model| !model.is_empty()) {
        if job
            .actual_model
            .as_deref()
            .is_some_and(|name| !name.is_empty())
        {
            format!("{location} · {} · {model}", provider_name(provider))
        } else {
            format!("{location} · {} · 请求 {model}", provider_name(provider))
        }
    } else {
        location
    };
    TimelineItem {
        id: job.id.as_str().into(),
        conversation: job.conversation.as_str().into(),
        prompt: title(&job.prompt).into(),
        status: status(state, job).into(),
        detail: detail.into(),
        failure: failure(job).into(),
        retry_allowed: state.supports("job_retry")
            && matches!(job.status.as_str(), "error" | "uncertain")
            && job.retried_as.is_none(),
        retried_as: job.retried_as.as_deref().unwrap_or("").into(),
        ..Default::default()
    }
}

fn turn(state: &State, job: &Job, available: &HashMap<&str, &Material>) -> TimelineItem {
    let pages = job.pages.unwrap_or(0).min(512);
    let credential = match job.credential_source.as_deref() {
        Some("managed") => Some("中心配置的密钥"),
        Some("environment") => Some("设备配置的密钥"),
        Some("local_codex") => Some("设备本机 Codex 登录"),
        _ => None,
    };
    let billing = match job.billing_source.as_deref() {
        Some("provider_api") => Some("服务商 API 计费"),
        Some("chatgpt_subscription") => Some("ChatGPT 订阅计费"),
        _ => None,
    };
    let request = job
        .provider_request
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| format!("模型回执 {id}"));
    let mut receipt = [credential, billing, request.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    for (label, value) in [
        ("Codex 会话", job.session.as_deref()),
        ("工作目录", job.workspace.as_deref()),
        ("工作区版本", job.workspace_revision.as_deref()),
        ("重跑自任务", job.retry_of.as_deref()),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            if !receipt.is_empty() {
                receipt.push('\n');
            }
            receipt.push_str(label);
            receipt.push(' ');
            receipt.push_str(value);
        }
    }
    let attachment = attachment_name(state, job);
    TimelineItem {
        prompt: job.prompt.as_str().into(),
        result: job
            .message
            .as_deref()
            .filter(|_| job.status != "error")
            .unwrap_or("")
            .into(),
        receipt: receipt.into(),
        attachment: attachment.unwrap_or("").into(),
        attachment_detail: attachment
            .map_or_else(String::new, |_| attachment_detail(job))
            .into(),
        page_labels: rows(
            (1..=pages)
                .map(|number| format!("第 {number} 页").into())
                .collect(),
        ),
        sources: rows(
            job.sources
                .iter()
                .map(|source| {
                    let same_version = available
                        .get(source.id.as_str())
                        .is_some_and(|material| material.sha == source.sha);
                    DocumentItem {
                        id: if same_version || state.supports("material_history") {
                            source.id.as_str().into()
                        } else {
                            "".into()
                        },
                        label: source.name.as_str().into(),
                        detail: source_detail(source).into(),
                    }
                })
                .collect(),
        ),
        outputs: rows(
            job.outputs
                .iter()
                .map(|output| DocumentItem {
                    id: output.id.as_str().into(),
                    label: output.name.as_str().into(),
                    detail: source_detail(output).into(),
                })
                .collect(),
        ),
        citations: rows(
            job.references
                .iter()
                .map(|source| CitationItem {
                    title: source.title.as_str().into(),
                    detail: citation_detail(source).into(),
                    excerpt: source.excerpt.as_str().into(),
                })
                .collect(),
        ),
        ..summary(state, job)
    }
}

fn source_detail(source: &Source) -> String {
    source.revision.map_or_else(
        || format!("SHA-256 {}", source.sha),
        |revision| format!("第 {revision} 版\nSHA-256 {}", source.sha),
    )
}

fn citation_detail(source: &JobReference) -> String {
    let kind = match source.kind.as_str() {
        "chat" => "对话",
        "material" => "资料",
        "notice" => "Dot 线索",
        "artifact" => "成果",
        "decision" => "项目决定",
        _ => "记录",
    };
    let mut detail = kind.to_owned();
    if let Some(revision) = source.revision {
        detail.push_str(&format!(" · 第 {revision} 版"));
    }
    if let Some(sha) = &source.sha {
        detail.push_str(&format!("\nSHA-256 {sha}"));
    }
    detail
}

fn attachment_name<'a>(state: &State, job: &'a Job) -> Option<&'a str> {
    state
        .supports("chat_attachments")
        .then_some(job.filename.as_deref())
        .flatten()
}

fn attachment_detail(job: &Job) -> String {
    let label = if job.kind == "pdf" {
        "PDF 原件"
    } else if job.attachment_text_length > 0 {
        "对话附件 · 可查正文"
    } else {
        "对话附件 · 原件"
    };
    job.attachment_sha256
        .as_deref()
        .filter(|sha| !sha.is_empty())
        .map_or_else(|| label.to_owned(), |sha| format!("{label}\nSHA-256 {sha}"))
}

fn failure(job: &Job) -> &str {
    if job.status != "error" {
        return "";
    }
    match job.failure_code.as_deref() {
        Some("authentication") => "模型服务拒绝了凭据。请核对模型连接的密钥或设备登录状态。",
        Some("authorization") => "此模型或执行设备的授权无效。",
        Some("billing") => "模型服务的余额或额度不足。原任务已保留。",
        Some("rate_limit") => "模型服务限制了当前请求频率。",
        Some("network") => "执行设备未能连接模型服务。",
        Some("response") => "模型服务返回了无法读取的响应。",
        Some("credential") => "执行设备未获得可用的模型凭据。",
        Some("provider") => "模型服务未完成请求。",
        _ if job.kind != "chat" => job
            .message
            .as_deref()
            .filter(|message| !message.is_empty())
            .unwrap_or("执行端未回报失败原因。"),
        _ => "执行端未回报模型失败类型。请核对模型连接与设备状态。",
    }
}
