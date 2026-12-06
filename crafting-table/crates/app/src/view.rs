use crate::api::{Job, Material, SearchHit, State};
use crate::{DocumentItem, Entry, LeadItem, MainWindow, SearchItem, TimelineItem};
use slint::{ModelRc, VecModel};
use std::collections::{HashMap, HashSet};

fn rows<T: Clone + 'static>(values: Vec<T>) -> ModelRc<T> {
    std::rc::Rc::new(VecModel::from(values)).into()
}

pub(crate) fn render(ui: &MainWindow, state: &State, project_id: &str, conversation: &str) {
    let project = state
        .projects
        .iter()
        .find(|project| project.id == project_id);
    ui.set_selected_project(project_id.into());
    ui.set_selected_thread(conversation.into());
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

    let jobs: Vec<_> = state
        .jobs
        .iter()
        .filter(|job| job.project.as_deref().unwrap_or("") == project_id)
        .collect();
    let titles: HashMap<_, _> = jobs
        .iter()
        .map(|job| (job.conversation.as_str(), job.prompt.as_str()))
        .collect();
    let mut displayed = HashSet::new();
    ui.set_threads(rows(
        jobs.iter()
            .filter(|job| job.archived == ui.get_history_archived())
            .filter_map(|job| {
                let id = job.conversation.as_str();
                displayed.insert(id).then(|| Entry {
                    id: id.into(),
                    label: title(titles.get(id).copied().unwrap_or(&job.prompt)).into(),
                })
            })
            .collect(),
    ));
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
    ui.set_turns(rows(
        jobs.iter()
            .rev()
            .filter(|job| job.conversation == conversation)
            .map(|job| turn(state, job, &available))
            .collect(),
    ));
    ui.set_tasks(rows(jobs.iter().map(|job| summary(state, job)).collect()));
    render_materials(ui, state, project_id);
    render_leads(ui, state, project_id);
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
    let notices = state.notices.as_deref().unwrap_or_default();
    ui.set_leads(rows(
        notices
            .iter()
            .filter(|notice| notice.project == project_id && notice.archived == archived)
            .map(|notice| {
                let available = state.materials.iter().any(|material| {
                    material.id == notice.material
                        && material.project == project_id
                        && material.sha == notice.sha
                        && material.status == "active"
                });
                LeadItem {
                    id: notice.id.as_str().into(),
                    phrase: notice.phrase.as_str().into(),
                    source: notice.name.as_str().into(),
                    excerpt: notice.excerpt.as_str().into(),
                    material: if available {
                        notice.material.as_str().into()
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
                    "{} · {} KB",
                    if file.text_length > 0 {
                        "可查正文"
                    } else {
                        "仅原件"
                    },
                    file.bytes.div_ceil(1024)
                )
                .into(),
            })
            .collect(),
    ));
}

pub(crate) fn render_options(ui: &MainWindow, state: &State) {
    let mut targets = vec!["自动选择".into()];
    targets.extend(state.devices.iter().map(|device| {
        if device.online {
            device_name(&device.id).into()
        } else {
            format!("{}（离线）", device_name(&device.id)).into()
        }
    }));
    ui.set_target_labels(rows(targets));

    let default = provider_name(&state.default);
    let default = if default.is_empty() {
        "默认连接".into()
    } else {
        format!("默认 · {default}").into()
    };
    ui.set_provider_labels(rows(vec![
        default,
        "DeepSeek API".into(),
        "MiniMax API".into(),
    ]));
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

fn provider_name(id: &str) -> &str {
    match id {
        "deepseek" => "DeepSeek",
        "minimax" => "MiniMax",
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
            let capability = if job.kind == "pdf" {
                "pdf"
            } else {
                job.provider.as_deref().unwrap_or("")
            };
            if device.caps.iter().any(|cap| cap == capability) {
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
    let detail = if job.kind == "pdf" {
        format!("{target} · PDF 转 PNG")
    } else if let Some(model) = model.filter(|model| !model.is_empty()) {
        if job
            .actual_model
            .as_deref()
            .is_some_and(|name| !name.is_empty())
        {
            format!("{target} · {} · {model}", provider_name(provider))
        } else {
            format!("{target} · {} · 请求 {model}", provider_name(provider))
        }
    } else {
        target.to_string()
    };
    TimelineItem {
        id: job.id.as_str().into(),
        conversation: job.conversation.as_str().into(),
        prompt: title(&job.prompt).into(),
        status: status(state, job).into(),
        detail: detail.into(),
        ..Default::default()
    }
}

fn turn(state: &State, job: &Job, available: &HashMap<&str, &Material>) -> TimelineItem {
    let pages = job.pages.unwrap_or(0).min(512);
    TimelineItem {
        prompt: job.prompt.as_str().into(),
        result: job.message.as_deref().unwrap_or("").into(),
        receipt: job
            .provider_request
            .as_deref()
            .filter(|request| !request.is_empty())
            .map_or_else(String::new, |request| format!("模型回执 {request}"))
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
                        id: if same_version {
                            source.id.as_str().into()
                        } else {
                            "".into()
                        },
                        label: source.name.as_str().into(),
                        detail: "".into(),
                    }
                })
                .collect(),
        ),
        ..summary(state, job)
    }
}
