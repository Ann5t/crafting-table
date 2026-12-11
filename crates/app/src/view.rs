use crate::MediaKind;
use crate::api::{
    Device, DeviceCapabilities, ExternalSources, Job, JobReference, Material, MaterialHistory,
    ProjectEvent, SearchHit, Source, State,
};
use crate::model_providers::{self, ANTHROPIC_MESSAGES, COMPATIBLE_API, PROVIDERS, Route};
use crate::{
    ActivityItem, CapabilityItem, CitationItem, DeviceItem, DocumentItem, Entry, MainWindow,
    OutputFileItem, PageFile, ProviderSection, SearchItem, SourceItem, TimelineItem, VersionItem,
};
use crate::{media, rich_chat};
use reqwest::Url;
use slint::{Model, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn rows<T: Clone + 'static>(values: Vec<T>) -> ModelRc<T> {
    std::rc::Rc::new(VecModel::from(values)).into()
}

fn update_navigation_rows(
    current: ModelRc<Entry>,
    next: Vec<Entry>,
    update: impl FnOnce(ModelRc<Entry>),
) {
    // Keep rows mounted when a sync only changes replies, devices, or other unrelated data.
    if current.row_count() != next.len()
        || current
            .iter()
            .zip(&next)
            .any(|(existing, new)| &existing != new)
    {
        update(rows(next));
    }
}

fn reuse_matching_rows<T: PartialEq + 'static>(next: &mut ModelRc<T>, previous: &ModelRc<T>) {
    if next.row_count() == previous.row_count() && next.iter().eq(previous.iter()) {
        *next = previous.clone();
    }
}

fn update_turns(ui: &MainWindow, current: ModelRc<TimelineItem>, next: Vec<TimelineItem>) {
    if let Some(model) = current.as_any().downcast_ref::<VecModel<TimelineItem>>()
        && model.row_count() <= next.len()
        && model.iter().zip(&next).all(|(a, b)| a.id == b.id)
    {
        // Preserve existing item geometry and the ongoing fling during a sync.
        for (index, turn) in next.into_iter().enumerate() {
            match model.row_data(index) {
                Some(old) if old == turn => {}
                Some(_) => model.set_row_data(index, turn),
                None => model.push(turn),
            }
        }
    } else {
        ui.set_turns(rows(next));
    }
}

pub(crate) fn render(
    ui: &MainWindow,
    state: &State,
    project_id: &str,
    conversation: &str,
    local_client: Option<&str>,
) {
    let current_turns = ui.get_turns();
    let previous: HashMap<_, _> = current_turns
        .iter()
        .map(|row| (row.id.clone(), row))
        .collect();
    let project = state
        .projects
        .iter()
        .find(|project| project.id == project_id);
    ui.set_selected_project(project_id.into());
    ui.set_selected_thread(conversation.into());
    let dot = state
        .dot
        .as_ref()
        .map_or("", |dot| dot.conversation.as_str());
    ui.set_dot_conversation(dot.into());
    let unread = state
        .dot
        .as_ref()
        .and_then(|dot| dot.unread_update())
        .map_or("", |(_, conversation)| conversation);
    ui.set_assistant_unread_conversation(unread.into());
    render_status_panels(ui, state, local_client);
    ui.set_version_history_available(state.supports("material_history"));
    ui.set_timeline_available(state.supports("project_timeline"));
    ui.set_sources_available(state.supports("dot_sources"));
    ui.set_project_delete_available(state.supports("project_delete"));
    ui.set_research_available(state.supports("research"));
    ui.set_assign_available(
        state.supports("conversation_move")
            || (project_id.is_empty() && state.supports("conversation_project")),
    );
    ui.set_move_available(state.supports("conversation_move"));
    ui.set_assign_independent(state.supports("conversation_project"));
    ui.set_attachments_available(state.supports("chat_attachments"));
    ui.set_activity_available(state.supports("workspace_activity"));
    ui.set_subagents_available(state.supports("subagents"));
    ui.set_file_messages(state.supports("file_messages"));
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
    update_navigation_rows(
        ui.get_projects(),
        state
            .projects
            .iter()
            .map(|project| Entry {
                id: project.id.as_str().into(),
                label: project.name.as_str().into(),
            })
            .collect(),
        |projects| ui.set_projects(projects),
    );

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
        .map(|job| (job.conversation.as_str(), turn_title(job)))
        .collect();
    ui.set_assistant_unread_title(
        titles
            .get(unread)
            .map_or_else(|| "对话".to_owned(), |text| title(text))
            .into(),
    );
    render_followup(ui, state, conversation);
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
        if id == dot
            || job.archived != archived
            || (placement != project_id && !placement.is_empty())
            || !displayed.insert(id)
        {
            continue;
        }
        let row = Entry {
            id: id.into(),
            label: title(titles.get(id).copied().unwrap_or_else(|| turn_title(job))).into(),
        };
        if placement.is_empty() {
            independent.push(row.clone());
        }
        if placement == project_id {
            threads.push(row);
        }
    }
    update_navigation_rows(ui.get_threads(), threads, |threads| ui.set_threads(threads));
    update_navigation_rows(ui.get_independent_threads(), independent, |threads| {
        ui.set_independent_threads(threads)
    });
    ui.set_conversation_name(if !dot.is_empty() && conversation == dot {
        "助手".into()
    } else {
        titles
            .get(conversation)
            .map_or_else(String::new, |text| title(text))
            .into()
    });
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
    update_turns(
        ui,
        current_turns,
        visible_jobs
            .iter()
            .map(|job| {
                let mut row = turn(state, job, project_id, &available);
                let saved = previous.get(&row.id);
                if let Some(saved) = saved {
                    if row.media == saved.media && saved.thumbnail_requested {
                        row.thumbnail_requested = true;
                        row.thumbnail = saved.thumbnail.clone();
                        row.media_pages = saved.media_pages;
                    }
                    if row.page_files.row_count() == saved.page_files.row_count() {
                        row.page_files = saved.page_files.clone();
                    }
                    for (index, mut file) in row.extra_attachments.iter().enumerate() {
                        if let Some(previous) =
                            saved.extra_attachments.row_data(index).filter(|old| {
                                old.id == file.id
                                    && old.kind == file.kind
                                    && old.thumbnail_requested
                            })
                        {
                            file.thumbnail_requested = true;
                            file.thumbnail = previous.thumbnail;
                            row.extra_attachments.set_row_data(index, file);
                        }
                    }
                    reuse_matching_rows(&mut row.extra_attachments, &saved.extra_attachments);
                    reuse_matching_rows(&mut row.sources, &saved.sources);
                    for (index, mut output) in row.outputs.iter().enumerate() {
                        if let Some(previous) = saved
                            .outputs
                            .row_data(index)
                            .filter(|old| old.id == output.id && old.thumbnail_requested)
                        {
                            output.thumbnail_requested = true;
                            output.thumbnail = previous.thumbnail;
                            row.outputs.set_row_data(index, output);
                        }
                    }
                    reuse_matching_rows(&mut row.outputs, &saved.outputs);
                    reuse_matching_rows(&mut row.citations, &saved.citations);
                    if matches!(job.status.as_str(), "queued" | "running") {
                        row.live_reply = saved.live_reply.clone();
                        row.live_blocks = saved.live_blocks.clone();
                        row.thinking = saved.thinking;
                        row.reasoning_preview = saved.reasoning_preview.clone();
                    }
                }
                row.prompt_blocks =
                    if let Some(saved) = saved.filter(|saved| saved.prompt == row.prompt) {
                        saved.prompt_blocks.clone()
                    } else {
                        rich_chat::render(row.prompt.as_str(), None)
                    };
                row.result_blocks = match saved {
                    Some(saved) if saved.result == row.result => saved.result_blocks.clone(),
                    Some(saved) if saved.live_reply == row.result => saved.live_blocks.clone(),
                    _ => {
                        rich_chat::render(row.result.as_str(), saved.map(|turn| &turn.live_blocks))
                    }
                };
                row
            })
            .collect(),
    );
    render_materials(ui, state, project_id);
    render_notice_source(ui, state, project_id);
}

pub(crate) fn render_search(ui: &MainWindow, state: &State, hits: &[SearchHit], has_more: bool) {
    let assistant = state.dot.as_ref().map(|dot| dot.conversation.as_str());
    let query = ui.get_search_text().trim().to_ascii_lowercase();
    ui.set_search_results(rows(
        hits.iter()
            .map(|result| {
                let category = match (result.kind.as_str(), result.archived) {
                    ("chat", true) => "已归档对话",
                    ("chat", false) => "对话",
                    ("material", _) => "资料",
                    ("artifact", true) => "已归档成果",
                    ("artifact", false) => "成果",
                    ("decision", _) => "决定与下一步",
                    ("notice", true) => "已归档线索",
                    ("notice", false) => "线索",
                    _ => "记录",
                };
                let scope = match result.project.as_deref().filter(|id| !id.is_empty()) {
                    Some(id) => state
                        .projects
                        .iter()
                        .find(|project| project.id == id)
                        .map(|project| project.name.as_str()),
                    None if result.conversation.is_some()
                        && result.conversation.as_deref() == assistant =>
                    {
                        Some("助手")
                    }
                    None if result.conversation.is_some() => Some("独立对话"),
                    None => None,
                };
                let excerpt = result.excerpt.trim();
                SearchItem {
                    key: format!("{}:{}", result.kind, result.id).into(),
                    title: result.title.as_str().into(),
                    excerpt: visible_search_excerpt(&result.title, excerpt, &query).into(),
                    category: match scope {
                        Some("独立对话") if category == "对话" => "独立对话".into(),
                        Some(scope) => format!("{scope} · {category}").into(),
                        None => category.into(),
                    },
                    can_cite: !excerpt.is_empty(),
                }
            })
            .collect(),
    ));
    ui.set_search_has_more(has_more);
}

fn visible_search_excerpt(title: &str, excerpt: &str, query: &str) -> String {
    const CONTEXT_CHARS: usize = 24;
    let title_words = title.split_whitespace();
    if title_words.clone().eq(excerpt.split_whitespace()) {
        return String::new();
    }
    let excerpt = match excerpt.split_once('\n') {
        Some((first_line, remaining)) if title_words.eq(first_line.split_whitespace()) => {
            remaining.trim_start()
        }
        _ => excerpt,
    };
    let preview = rich_chat::preview_text(excerpt);
    if query.is_empty() || preview.chars().nth(2 * CONTEXT_CHARS).is_none() {
        return preview;
    }
    let lower = preview.to_ascii_lowercase();
    let matched = lower
        .find(query)
        .or_else(|| query.split_whitespace().find_map(|term| lower.find(term)));
    let start = matched
        .and_then(|index| preview[..index].char_indices().nth_back(CONTEXT_CHARS - 1))
        .map_or(0, |(index, _)| index);
    if start == 0 {
        preview
    } else {
        format!("…{}", preview[start..].trim_start())
    }
}

pub(crate) fn render_notice_source(ui: &MainWindow, state: &State, project_id: &str) {
    let focus = ui.get_focused_notice();
    let Some(notice) = state
        .notices
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|notice| notice.project == project_id && focus == notice.id.as_str())
    else {
        ui.set_notice_source(SourceItem::default());
        return;
    };
    let available = state.supports("material_history")
        || state.materials.iter().any(|material| {
            notice.material.as_deref() == Some(material.id.as_str())
                && material.project == project_id
                && material.sha == notice.sha
                && material.status == "active"
        });
    let url = notice.source_url.as_deref().unwrap_or("");
    ui.set_notice_source(SourceItem {
        id: notice.id.as_str().into(),
        name: if notice.name.is_empty() {
            match notice.source_kind.as_deref() {
                Some("result") => "执行结果",
                Some("feed") => "外部来源",
                _ => "项目资料",
            }
            .into()
        } else {
            notice.name.as_str().into()
        },
        excerpt: notice.excerpt.as_str().into(),
        source_url: safe_source_url(url).unwrap_or("").into(),
        job_id: url
            .strip_prefix("job:")
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .map_or_else(String::new, |id| id.to_string())
            .into(),
        material: notice
            .material
            .as_deref()
            .filter(|_| available)
            .unwrap_or("")
            .into(),
    });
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
                can_save: false,
                source_index: 0,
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

pub(crate) fn render_device_capabilities(ui: &MainWindow, report: DeviceCapabilities) {
    let mut hardware = Vec::new();
    if !report.platform.is_empty() {
        hardware.push(
            match report.platform.as_str() {
                "windows" => "Windows",
                "linux" => "Linux",
                "macos" => "macOS",
                other => other,
            }
            .to_owned(),
        );
    }
    if !report.hardware_model.is_empty() {
        hardware.push(report.hardware_model);
    }
    if !report.architecture.is_empty() {
        hardware.push(report.architecture);
    }
    if report.cpu_threads != 0 {
        hardware.push(format!("{} 个逻辑 CPU", report.cpu_threads));
    }
    ui.set_capability_hardware(hardware.join(" · ").into());
    let checked = report
        .checked_at
        .filter(|time| time.is_finite() && *time > 0.0)
        .and_then(|time| chrono::DateTime::from_timestamp(time as i64, 0))
        .map(|time| {
            format!(
                "最近核验 {}",
                time.with_timezone(&chrono::Local).format("%m月%d日 %H:%M")
            )
        })
        .unwrap_or_default();
    ui.set_capability_checked(checked.into());
    ui.set_capability_rows(rows(
        report
            .capabilities
            .into_iter()
            .map(|item| {
                let status = match (item.enabled, report.online, item.available, item.verified) {
                    (false, ..) => "已停用",
                    (true, false, ..) => "设备离线",
                    (true, true, false, _) => "当前不可用",
                    (true, true, true, true) => "已核验",
                    (true, true, true, false) => "已上报 · 待核验",
                };
                CapabilityItem {
                    id: item.id.into(),
                    label: item.label.into(),
                    alias: item.alias.into(),
                    status: status.into(),
                    detail: item.detail.into(),
                    enabled: item.enabled,
                    ready: item.enabled && report.online && item.available && item.verified,
                }
            })
            .collect(),
    ));
    ui.set_capability_loaded(true);
}

fn render_status_panels(ui: &MainWindow, state: &State, local_client: Option<&str>) {
    ui.set_display_icons_available(state.supports("display_icons"));
    let local_executor = ui.get_local_executor_id();
    ui.set_local_executor_pairing_available(state.supports("windows_executor_pairing"));
    ui.set_local_executor_online(
        state
            .devices
            .iter()
            .any(|device| device.id == local_executor.as_str() && device.online),
    );
    ui.set_device_overview_available(state.supports("device_recovery"));
    ui.set_device_names_available(state.supports("device_names"));
    ui.set_device_capabilities_available(state.supports("device_capabilities"));
    ui.set_execution_devices(rows(
        state
            .devices
            .iter()
            .map(|device| {
                let status = if device.id == local_executor.as_str() && device.online {
                    "本机 · 在线"
                } else if device.online {
                    "在线"
                } else if device.started {
                    "离线"
                } else if device.registered {
                    "等首次上线"
                } else {
                    "待接入"
                };
                DeviceItem {
                    id: device.id.as_str().into(),
                    label: device_name(state, &device.id).into(),
                    status: status.into(),
                    online: device.online,
                    registered: device.registered,
                    icon: device_icon(device).into(),
                    custom_icon: device.custom_icon.as_str().into(),
                }
            })
            .collect(),
    ));
    ui.set_client_devices(rows(
        state
            .clients
            .iter()
            .map(|device| {
                let label = if device.name.is_empty() {
                    let platform = match device.platform.as_str() {
                        "windows" => "Windows 客户端",
                        "android" => "Android 客户端",
                        _ => "桌面客户端",
                    };
                    let suffix = device.id.rsplit('-').next().unwrap_or_default();
                    let code: String = suffix.chars().take(4).collect();
                    format!("{platform} · {code}").into()
                } else {
                    device.name.as_str().into()
                };
                DeviceItem {
                    id: device.id.as_str().into(),
                    label,
                    status: match (local_client == Some(device.id.as_str()), device.online) {
                        (true, true) => "本机 · 在线",
                        (true, false) => "本机 · 离线",
                        (false, true) => "在线",
                        (false, false) => "离线",
                    }
                    .into(),
                    online: device.online,
                    registered: true,
                    ..DeviceItem::default()
                }
            })
            .collect(),
    ));
}

fn render_followup(ui: &MainWindow, state: &State, conversation: &str) {
    let check = state
        .assistant_followups
        .iter()
        .find(|check| check.conversation == conversation);
    let status = match check.map(|check| check.status.as_str()) {
        Some("paused") => "助手 · 跟进已暂停",
        Some("checking") => "助手 · 正在复查",
        Some("complete") => "助手 · 跟进已完成",
        Some("failed") => "助手 · 复查失败",
        Some(_) => "助手 · 等待复查",
        None if state.supports("followup_controls")
            && state
                .jobs
                .iter()
                .any(|job| job.conversation == conversation) =>
        {
            "助手 · 未跟进"
        }
        None => "",
    };
    let mut detail = Vec::new();
    if let Some(check) = check {
        if let Some(last) = followup_time(check.last_check) {
            let outcome = match check.last_result.as_deref() {
                Some("no_change") => "无新进展",
                Some("progress") => "新进展已发回对话",
                Some("closed") => "事项已结束",
                Some("failed") => "失败",
                _ => "",
            };
            detail.push(if outcome.is_empty() {
                format!("上次 {last}")
            } else {
                format!("上次 {last}，{outcome}")
            });
        }
        if let Some(next) = followup_time(check.next_check) {
            detail.push(format!("下次 {next}"));
        }
        if let Some(reason) = &check.detail {
            detail.push(reason.clone());
        }
    }
    ui.set_followup_status(status.into());
    ui.set_followup_detail(detail.join(" · ").into());
    ui.set_followup_check_id(
        check
            .and_then(|check| check.check_id.as_deref())
            .unwrap_or("")
            .into(),
    );
    ui.set_followup_paused(check.is_some_and(|check| check.status == "paused"));
    ui.set_followup_can_toggle(check.is_some_and(|check| check.status != "complete"));
    ui.set_followup_tracked(check.is_some());
}

fn followup_time(timestamp: Option<f64>) -> Option<String> {
    let datetime = chrono::DateTime::from_timestamp(timestamp? as i64, 0)?;
    Some(
        datetime
            .with_timezone(&chrono::Local)
            .format("%m月%d日 %H:%M")
            .to_string(),
    )
}

pub(crate) fn device_options(state: &State, targets: &[String]) -> ModelRc<slint::SharedString> {
    let mut labels = vec![format!("自动（优先{}）", device_name(state, "center")).into()];
    labels.extend(
        targets
            .iter()
            .filter_map(|id| state.devices.iter().find(|node| node.id == *id))
            .map(|node| device_label(state, node).into()),
    );
    rows(labels)
}

fn device_icon(device: &Device) -> &str {
    if device.icon.is_empty() {
        crate::display_icons::executor(&device.id, "", "", "")
    } else {
        &device.icon
    }
}

pub(crate) fn chat_devices(
    state: &State,
    targets: &[String],
    preferred: Option<&str>,
) -> ModelRc<crate::DeviceChoice> {
    rows(
        std::iter::once(crate::DeviceChoice {
            label: format!(
                "自动（优先 {}）",
                device_name(state, preferred.unwrap_or("center"))
            )
            .into(),
            short: "自动".into(),
            icon: "auto".into(),
        })
        .chain(targets.iter().map(|id| {
            let Some(device) = state.devices.iter().find(|device| device.id == *id) else {
                return crate::DeviceChoice {
                    label: "已保存的设备（不可用）".into(),
                    short: "不可用".into(),
                    icon: "auto".into(),
                };
            };
            crate::DeviceChoice {
                label: device_label(state, device).into(),
                short: if id == "center" {
                    "中枢"
                } else {
                    device_name(state, id).rsplit(" · ").next().unwrap_or(id)
                }
                .into(),
                icon: device_icon(device).into(),
            }
        }))
        .collect(),
    )
}

pub(crate) fn provider_icon<'a>(state: &'a State, provider: &str) -> &'a str {
    state.provider_icons.get(provider).map_or_else(
        || match provider {
            "codex" => "code",
            "gemini" => "spark",
            "anthropic" => "triangle",
            "deepseek" => "wave",
            "minimax" => "bars",
            "kimi" => "moon",
            "qwen" => "grid",
            "glm" => "diamond",
            "openai" | "openrouter" | "xai" => "globe",
            _ => "link",
        },
        String::as_str,
    )
}

pub(crate) fn device_label(state: &State, device: &Device) -> String {
    if device.online {
        device_name(state, &device.id).to_owned()
    } else {
        format!("{}（离线）", device_name(state, &device.id))
    }
}

const PROVIDER_SECTIONS: &[(&str, &[&str])] = &[
    ("国内", &["deepseek", "minimax", "kimi", "glm", "qwen"]),
    ("海外常用", &["gemini", "codex"]),
    ("更多海外", &["anthropic", "openai", "openrouter", "xai"]),
    ("自定义 API", &["custom"]),
];

fn has_saved_key(state: &State, provider: &str) -> bool {
    state
        .connections
        .as_ref()
        .and_then(|connections| connections.get(provider))
        .is_some_and(|status| status.configured)
}

pub(crate) fn model_provider_visible(state: &State, provider: &str) -> bool {
    if matches!(provider, "openai" | "openrouter" | "xai") && !has_saved_key(state, provider) {
        return false;
    }
    let route = model_providers::get(provider).map(|definition| definition.route);
    match route {
        Some(Route::Compatible(_)) => state.supports(COMPATIBLE_API),
        Some(Route::Anthropic) => state.supports(ANTHROPIC_MESSAGES),
        _ => true,
    }
}

pub(crate) fn model_providers_in_order(state: &State) -> impl Iterator<Item = &'static str> {
    PROVIDER_SECTIONS
        .iter()
        .flat_map(|(_, ids)| ids.iter().copied())
        .filter(|provider| model_provider_visible(state, provider))
}

pub(crate) fn render_model_connection(ui: &MainWindow, state: &State, provider: &str) {
    ui.set_setting_provider_id(provider.into());
    ui.set_setting_provider_name(provider_name(provider).into());
    ui.set_setting_provider_icon(provider_icon(state, provider).into());
    ui.set_setting_provider_custom_icon(
        state
            .provider_icons
            .get(provider)
            .map_or("", String::as_str)
            .into(),
    );
    ui.set_model_provider_sections(rows(
        PROVIDER_SECTIONS
            .iter()
            .filter_map(|(label, ids)| {
                let mut choices = Vec::new();
                let mut configured = Vec::new();
                let mut indices = Vec::new();
                for &id in *ids {
                    if model_provider_visible(state, id)
                        && let Some(index) = PROVIDERS.iter().position(|provider| provider.id == id)
                    {
                        choices.push(PROVIDERS[index].name.into());
                        indices.push(index as i32);
                        configured.push(if id == "codex" {
                            state.devices.iter().any(|device| device.supports("codex"))
                        } else {
                            has_saved_key(state, id)
                        });
                    }
                }
                (!choices.is_empty()).then(|| ProviderSection {
                    label: (*label).into(),
                    choices: rows(choices),
                    configured: rows(configured),
                    indices: rows(indices),
                })
            })
            .collect(),
    ));
    let connection = state
        .connections
        .as_ref()
        .and_then(|items| items.get(provider));
    let configured = connection.is_some_and(|connection| connection.configured);
    ui.set_model_configured(configured);
    let route = model_providers::get(provider).map(|definition| definition.route);
    let managed_route = matches!(route, Some(Route::Compatible(_) | Route::Anthropic));
    let managed = connection.is_some() || managed_route && model_provider_visible(state, provider);
    ui.set_model_managed(managed);
    ui.set_model_custom_endpoint(route == Some(Route::Compatible(None)));
    ui.set_model_can_save(!managed_route || configured);
    ui.set_model_saved_base_url(
        connection
            .and_then(|connection| connection.base_url.as_deref())
            .unwrap_or("")
            .into(),
    );
    let status = if managed || provider == "codex" {
        ""
    } else {
        "此中枢版本使用执行端配置的密钥。"
    };
    ui.set_model_status(status.into());
}

pub(crate) fn render_history(ui: &MainWindow, history: &MaterialHistory, version_preview: bool) {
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
            .map(|version| VersionItem {
                id: version.revision.to_string().into(),
                label: format!(
                    "{}第 {} 版 · {}",
                    if Some(version.revision) == requested {
                        "已定位 · "
                    } else {
                        ""
                    },
                    version.revision,
                    version.name
                )
                .into(),
                detail: format!(
                    "{} · {} KB · {}",
                    version.actor,
                    version.bytes.div_ceil(1024),
                    age(version.created),
                )
                .into(),
                checksum: version.sha.as_str().into(),
                previewable: crate::media::stored_kind(&version.name, version_preview)
                    != MediaKind::File,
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
                    .revision
                    .map_or_else(String::new, |revision| format!("第 {revision} 版"))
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
                can_save: false,
                source_index: 0,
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
    parse_source_url(value).map(|_| value)
}

pub(crate) fn parse_source_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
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

fn turn_title(job: &Job) -> &str {
    if job.prompt.trim().is_empty() {
        job.filename.as_deref().unwrap_or("对话")
    } else {
        &job.prompt
    }
}

fn device_name<'a>(state: &'a State, id: &'a str) -> &'a str {
    state
        .devices
        .iter()
        .find(|device| device.id == id && !device.name.is_empty())
        .map_or_else(
            || match id {
                "center" => "中枢",
                "windows" => "Windows 执行端",
                "rpi4b" => "树莓派 4B",
                _ => id,
            },
            |device| device.name.as_str(),
        )
}

pub(crate) fn provider_name(id: &str) -> &str {
    model_providers::get(id).map_or(id, |provider| provider.name)
}

pub(crate) fn model_name<'a>(provider: &str, id: &'a str) -> &'a str {
    match (provider, id) {
        ("deepseek", "deepseek-flash") => "V4.1 Flash",
        ("deepseek", "deepseek-v4-pro") => "V4 Pro",
        ("deepseek", "deepseek-v4-flash") => "V4 Flash（旧别名）",
        ("deepseek", "deepseek-v4-flash-vision-exp") => "V4 Flash Vision（旧别名）",
        _ => id,
    }
}

pub(crate) fn effort_name(effort: &str) -> &str {
    match effort {
        "" | "auto" => "由模型决定",
        "none" => "关闭",
        "on" => "开启",
        "minimal" => "极低",
        "low" => "低",
        "medium" => "中",
        "high" => "高",
        "xhigh" => "很高",
        "max" => "最高",
        "ultra" => "超强",
        _ => effort,
    }
}

fn status(state: &State, job: &Job) -> SharedString {
    if let Some(step) = job.handoff_step
        && job.status == "running"
    {
        let operation = crate::session::research_title(job.operation.as_deref().unwrap_or(""));
        return format!("接力 {step}/2 · {operation}执行中").into();
    }
    match job.status.as_str() {
        "queued" => {
            if job.handoff_step.is_some() && job.target.is_empty() {
                let capability =
                    crate::session::research_title(job.operation.as_deref().unwrap_or(""));
                return format!("等待可执行「{capability}」的设备").into();
            }
            let Some(device) = state
                .devices
                .iter()
                .find(|device| device.id == job.target && device.online)
            else {
                return format!("等待 {} 上线", device_name(state, &job.target)).into();
            };
            let capability = match job.kind.as_str() {
                "pdf" => "pdf",
                "research" => job.operation.as_deref().unwrap_or(""),
                _ => job.provider.as_deref().unwrap_or(""),
            };
            if !job.workspace_id.is_empty()
                && !device.caps.iter().any(|cap| {
                    crate::workspaces::directory(cap).is_some_and(|(id, _)| id == job.workspace_id)
                })
            {
                return "等待执行端开放所选工作目录".into();
            }
            if device.supports(capability) {
                return format!("在 {} 排队", device_name(state, &job.target)).into();
            }
            "等待执行端启用所需能力"
        }
        "running" => "执行中",
        "uncertain" => "执行端失联，结果待确认",
        "done" => "已完成",
        "error" => "执行失败",
        "stopped" => "已停止回复",
        _ => "状态待同步",
    }
    .into()
}

fn summary(state: &State, job: &Job) -> TimelineItem {
    let provider = job.provider.as_deref().unwrap_or("");
    let model = job
        .actual_model
        .as_deref()
        .filter(|value| !value.is_empty())
        .or(job.model.as_deref().filter(|value| !value.is_empty()));
    let target = device_name(state, &job.target);
    let node = job
        .request_node
        .as_deref()
        .filter(|node| !node.is_empty())
        .map(|id| device_name(state, id));
    let location = match node {
        Some(actual) => actual.to_owned(),
        None if job.status == "done" => target.to_owned(),
        None => format!("分派给 {target}"),
    };
    let detail = if let Some(step) = job.handoff_step {
        let operation = crate::session::research_title(job.operation.as_deref().unwrap_or(""));
        if target.is_empty() {
            format!("接力 {step}/2 · {operation}")
        } else {
            format!("接力 {step}/2 · {operation} · {target}")
        }
    } else if job.kind == "dot" || target.is_empty() {
        String::new()
    } else if job.kind == "pdf" {
        format!("{location} · PDF 转 PNG")
    } else if job.kind == "research" {
        let operation = job.operation.as_deref().unwrap_or("");
        format!("{location} · {}", crate::session::research_title(operation))
    } else if let Some(model) = model {
        let attribution = format!(
            "{location} · {} {}",
            provider_name(provider),
            model_name(provider, model)
        );
        if job.status == "done" {
            format!("{attribution} · 思考 {}", effort_name(&job.actual_effort))
        } else {
            attribution
        }
    } else {
        location
    };
    TimelineItem {
        id: job.id.as_str().into(),
        conversation: job.conversation.as_str().into(),
        prompt: title(turn_title(job)).into(),
        status: status(state, job),
        detail: detail.into(),
        failure: failure(job).into(),
        recovery_hint: job.recovery_hint.as_str().into(),
        stop_reply: state.supports("stop_reply")
            && job.kind == "chat"
            && matches!(job.status.as_str(), "queued" | "running" | "uncertain")
            && job.retried_as.is_none(),
        retry_elsewhere: job.can_retry_elsewhere,
        workspace_log: job.workspace_log.as_str().into(),
        retry_allowed: job.workspace_id.is_empty()
            && state.supports("job_retry")
            && matches!(job.status.as_str(), "error" | "uncertain")
            && job.retried_as.is_none(),
        retried_as: job.retried_as.as_deref().unwrap_or("").into(),
        ..Default::default()
    }
}

fn turn(
    state: &State,
    job: &Job,
    project: &str,
    available: &HashMap<&str, &Material>,
) -> TimelineItem {
    let attachment = attachment_name(state, job);
    let project_chat = !project.is_empty() && state.supports("chat_material_saves");
    let can_save = |part: &str| {
        project_chat
            && !job
                .saved_parts
                .iter()
                .any(|saved| saved.project == project && saved.part == part)
    };
    let media = attachment.map_or(MediaKind::None, |name| {
        let ext = name
            .rsplit_once('.')
            .map_or("", |(_, ext)| ext)
            .to_ascii_lowercase();
        match ext.as_str() {
            "pdf" if state.supports("attachment_preview") => MediaKind::Pdf,
            "png" | "jpg" | "jpeg" | "webp" | "gif" if state.supports("attachment_preview") => {
                MediaKind::Image
            }
            _ if state.supports("attachment_text_preview") && job.attachment_text_length > 0 => {
                MediaKind::Document
            }
            _ => MediaKind::File,
        }
    });
    let page_files = rows(
        (1..=job.pages.unwrap_or(0))
            .map(|page| PageFile {
                name: page_name(job.filename.as_deref(), i32::from(page)).into(),
                ..PageFile::default()
            })
            .collect(),
    );
    TimelineItem {
        prompt: if job.prompt.trim().is_empty() {
            "".into()
        } else {
            job.prompt.as_str().into()
        },
        assistant_update: job.kind == "dot" && job.prompt.is_empty(),
        result: job
            .message
            .as_deref()
            .filter(|_| job.status != "error")
            .unwrap_or("")
            .into(),
        attachment: attachment.unwrap_or("").into(),
        attachment_format: attachment.map_or_else(SharedString::default, media::file_format),
        attachment_pending: job.attachment_pending,
        extra_attachments: rows(
            job.extra_attachments
                .iter()
                .map(|file| {
                    let kind = if file.image {
                        MediaKind::Image
                    } else if file
                        .name
                        .rsplit_once('.')
                        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf"))
                    {
                        MediaKind::Pdf
                    } else if file.text_length > 0 {
                        MediaKind::Document
                    } else {
                        MediaKind::File
                    };
                    crate::ExtraChatFile {
                        id: file.id.as_str().into(),
                        name: file.name.as_str().into(),
                        kind,
                        format: media::file_format(&file.name),
                        ..Default::default()
                    }
                })
                .collect(),
        ),
        attachment_excerpt: if media == MediaKind::Document {
            job.attachment_excerpt.as_str().into()
        } else {
            "".into()
        },
        media,
        media_pages: 1,
        save_attachment: attachment.is_some() && !job.attachment_pending && can_save("attachment"),
        save_reply: job.kind == "chat"
            && job.status == "done"
            && job
                .message
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
            && can_save("reply"),
        save_pages: job.pages.unwrap_or(0) > 0 && can_save("pages"),
        page_files,
        sources: rows(
            job.sources
                .iter()
                .enumerate()
                .filter(|(_, source)| {
                    !job.references
                        .iter()
                        .any(|citation| same_material_version(source, citation))
                })
                .map(|(index, source)| {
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
                        can_save: false,
                        source_index: index as i32,
                    }
                })
                .collect(),
        ),
        outputs: rows(
            job.outputs
                .iter()
                .map(|output| OutputFileItem {
                    id: output.id.as_str().into(),
                    name: output.name.as_str().into(),
                    format: media::file_format(&output.name),
                    can_save: can_save(&output.id) && !available.contains_key(output.id.as_str()),
                    ..Default::default()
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

pub(crate) fn page_name(filename: Option<&str>, page: i32) -> String {
    let stem = filename
        .and_then(|name| name.rsplit_once('.'))
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("pdf"))
        .map_or_else(|| filename.unwrap_or("PDF"), |(stem, _)| stem);
    format!("{stem}-{page:04}.png")
}

pub(crate) fn source_detail(source: &Source) -> String {
    source
        .revision
        .map_or_else(|| "原件".to_owned(), |revision| format!("第 {revision} 版"))
}

fn same_material_version(source: &Source, citation: &JobReference) -> bool {
    if citation.kind != "material"
        || source.id != citation.id
        || citation.project.as_deref().is_none_or(str::is_empty)
    {
        return false;
    }
    match (source.revision, citation.revision) {
        (Some(read), Some(cited)) => read == cited,
        _ => !source.sha.is_empty() && citation.sha.as_deref() == Some(source.sha.as_str()),
    }
}

pub(crate) fn citation_detail(source: &JobReference) -> String {
    let kind = match source.kind.as_str() {
        "chat" => "对话",
        "material" => "资料",
        "notice" => "助手发现",
        "artifact" => "成果",
        "decision" => "项目决定",
        "web" => "公开来源",
        _ => "记录",
    };
    let mut detail = kind.to_owned();
    if let Some(revision) = source.revision {
        detail.push_str(&format!(" · 第 {revision} 版"));
    }
    detail
}

fn attachment_name<'a>(state: &State, job: &'a Job) -> Option<&'a str> {
    state
        .supports("chat_attachments")
        .then_some(job.filename.as_deref())
        .flatten()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_requested_presets_are_listed_until_a_legacy_connection_is_present() {
        let mut state = State {
            features: vec![COMPATIBLE_API.into(), ANTHROPIC_MESSAGES.into()],
            ..Default::default()
        };
        let presets = [
            "deepseek",
            "minimax",
            "kimi",
            "glm",
            "qwen",
            "gemini",
            "codex",
            "anthropic",
            "custom",
        ];
        assert_eq!(
            model_providers_in_order(&state).collect::<Vec<_>>(),
            presets
        );
        state.connections = Some(std::collections::BTreeMap::from([(
            "openrouter".into(),
            crate::api::ModelConnection {
                configured: true,
                base_url: None,
            },
        )]));
        assert_eq!(
            model_providers_in_order(&state).collect::<Vec<_>>(),
            presets[..presets.len() - 1]
                .iter()
                .copied()
                .chain(["openrouter", "custom"])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn search_excerpt_skips_a_repeated_title_but_keeps_the_rest() {
        let title = "Reading-practice.pdf";
        assert_eq!(visible_search_excerpt(title, title, ""), "");
        assert_eq!(
            visible_search_excerpt(title, "Reading-practice.pdf\r\n\r\nPAGE 1\nPAGE 2", ""),
            "PAGE 1 PAGE 2"
        );
        assert_eq!(
            visible_search_excerpt(title, "Reading-practice.pdf is ready.\nPAGE 1", ""),
            "Reading-practice.pdf is ready. PAGE 1"
        );
    }

    #[test]
    fn search_excerpt_compacts_markdown_and_keeps_the_match_near_the_start() {
        let markdown = "### 附件核对\n\n# 阳台收纳试摆\n\n靠窗位置宽 **68 厘米**，三只花盆直径 **18 厘米**。先留出开窗空间，再决定是否加一个窄盆。\n\n记录编号 BALCONY-6818。";
        let preview = visible_search_excerpt("这次试摆有多宽？", markdown, "balcony");
        assert!(preview.starts_with('…'));
        assert!(!preview.contains(['#', '*', '\n']));
        assert!(preview.ends_with("记录编号 BALCONY-6818。"));
        assert!(preview.split("BALCONY").next().unwrap().chars().count() <= 25);
        let short = "可用宽度请照着测量时的原始位置和开窗空间来核对。记录号 BALCONY-6818。";
        assert_eq!(visible_search_excerpt("确认数据", short, "balcony"), short);
    }
}
