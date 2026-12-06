use crate::api::{Error, MaterialHistory, ProjectEvent, SearchHit, State};
use crate::view::{
    device_options, render, render_external_sources, render_history, render_leads,
    render_materials, render_model_connection, render_options, render_search, render_timeline,
    rows, safe_source_url,
};
use crate::worker::{
    Command, Draft, Event, ExternalSourceChange, ModelConnectionChange, ResearchOrder, SearchQuery,
    Submission, Worker,
};
use crate::{Action, MainWindow, NameDialog, Pane, Platform, Settings, SettingsTab};
use slint::{ComponentHandle, Image, Timer, TimerMode};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

const SYNC_INTERVAL: Duration = Duration::from_secs(5);
const PROVIDERS: [&str; 3] = ["deepseek", "minimax", "codex"];

struct ResearchOperation {
    capability: &'static str,
    title: &'static str,
    description: &'static str,
    needs_input: bool,
}

const RESEARCH: [ResearchOperation; 7] = [
    ResearchOperation {
        capability: "thermal-sim",
        title: "MATLAB 热仿真",
        description: "在具备 MATLAB 的设备上运行固定热仿真。计算结果和输入说明回存项目。",
        needs_input: false,
    },
    ResearchOperation {
        capability: "thermal-test",
        title: "ARM 热实测",
        description: "选择 Windows 热仿真的产物版本，由配置了实测接口的 ARM 节点读取并执行。",
        needs_input: true,
    },
    ResearchOperation {
        capability: "node-info",
        title: "硬件与存储清单",
        description: "在指定设备采集 CPU、内存与磁盘容量并回存。",
        needs_input: false,
    },
    ResearchOperation {
        capability: "gpu-info",
        title: "GPU 资源清单",
        description: "在指定设备核对 GPU、驱动与显存。",
        needs_input: false,
    },
    ResearchOperation {
        capability: "gpu-compute",
        title: "MATLAB GPU FFT 基准",
        description: "在支持 MATLAB GPU 的设备执行固定 FFT 基准，回存耗时和运行记录。",
        needs_input: false,
    },
    ResearchOperation {
        capability: "storage-store",
        title: "写入扩展存储",
        description: "选择要保存的资料版本。设备写入已配置的扩展存储路径并回存校验回执。",
        needs_input: true,
    },
    ResearchOperation {
        capability: "storage-fetch",
        title: "取回扩展存储原件",
        description: "选择前次写入任务的回执资料，由对应设备校验并取回原件。",
        needs_input: true,
    },
];

pub(crate) fn research_title(capability: &str) -> &'static str {
    RESEARCH
        .iter()
        .find(|item| item.capability == capability)
        .map_or("科研任务", |item| item.title)
}

#[derive(Clone)]
struct ResearchFile {
    id: String,
    revision: u64,
    name: String,
}

struct TimelineDraft {
    id: String,
    project: String,
    title: String,
    detail: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Flight {
    Start,
    Connect,
    User,
    Poll,
}

struct Session {
    send: mpsc::SyncSender<Command>,
    active: Option<Flight>,
    deferred: Option<(Command, Flight)>,
    next_poll: Instant,
    state: State,
    project: String,
    conversation: String,
    pending_submission: Option<Submission>,
    pending_project: Option<(String, String)>,
    last_url: String,
    search_query: Option<SearchQuery>,
    search_hits: Vec<SearchHit>,
    search_offset: Option<u64>,
    targets: Vec<String>,
    material_history: Option<(String, MaterialHistory)>,
    research_targets: Vec<String>,
    research_files: Vec<ResearchFile>,
    historic_research_file: Option<ResearchFile>,
    project_events: Vec<ProjectEvent>,
    timeline_before: Option<f64>,
    timeline_next_offset: Option<u32>,
    pending_timeline: Option<TimelineDraft>,
}

pub(crate) fn run(platform: Arc<dyn Platform>) -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    #[cfg(target_os = "android")]
    {
        ui.set_platform_font_family("Noto Sans CJK SC".into());
        ui.set_use_window_insets(true);
    }
    let (send, commands) = mpsc::sync_channel(1);
    let (report, events) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("antou-network".into())
        .spawn(move || {
            let mut worker = Worker::new(platform.as_ref());
            while let Ok(command) = commands.recv() {
                if report.send(worker.execute(command)).is_err() {
                    break;
                }
            }
        })
        .map_err(|error| slint::PlatformError::OtherError(Box::new(error)))?;
    let session = Rc::new(RefCell::new(Session {
        send,
        active: None,
        deferred: None,
        next_poll: Instant::now(),
        state: State::default(),
        project: String::new(),
        conversation: String::new(),
        pending_submission: None,
        pending_project: None,
        last_url: String::new(),
        search_query: None,
        search_hits: Vec::new(),
        search_offset: None,
        targets: Vec::new(),
        material_history: None,
        research_targets: Vec::new(),
        research_files: Vec::new(),
        historic_research_file: None,
        project_events: Vec::new(),
        timeline_before: None,
        timeline_next_offset: None,
        pending_timeline: None,
    }));

    let weak = ui.as_weak();
    let owner = session.clone();
    ui.on_action(move |action, id, arg| {
        if let Some(ui) = weak.upgrade() {
            owner.borrow_mut().action(&ui, action, id.as_str(), arg);
        }
    });
    let weak = ui.as_weak();
    let owner = session.clone();
    ui.on_toggle_trash(move || {
        if let Some(ui) = weak.upgrade() {
            let session = owner.borrow();
            ui.set_trash_open(!ui.get_trash_open());
            render_materials(&ui, &session.state, &session.project);
        }
    });
    let weak = ui.as_weak();
    let owner = session.clone();
    ui.on_toggle_archived(move || {
        if let Some(ui) = weak.upgrade() {
            let session = owner.borrow();
            ui.set_archived_open(!ui.get_archived_open());
            render_leads(&ui, &session.state, &session.project);
        }
    });
    let weak = ui.as_weak();
    let owner = session.clone();
    ui.on_toggle_history(move || {
        if let Some(ui) = weak.upgrade() {
            let session = owner.borrow();
            ui.set_history_archived(!ui.get_history_archived());
            render(&ui, &session.state, &session.project, &session.conversation);
        }
    });

    let timer = Timer::default();
    let weak = ui.as_weak();
    let owner = session.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(90), move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut session = owner.borrow_mut();
        match events.try_recv() {
            Ok(event) => session.complete(&ui, event),
            Err(mpsc::TryRecvError::Disconnected) => {
                if session.active.take().is_some() {
                    ui.set_busy(false);
                    notice(&ui, "连接服务已停止。请重新启动工作台。", true);
                }
                return;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if session.active.is_none()
            && ui.get_connected()
            && !ui.get_settings_open()
            && Instant::now() >= session.next_poll
        {
            session.dispatch(&ui, Command::Refresh, Flight::Poll);
        }
    });

    session
        .borrow_mut()
        .dispatch(&ui, Command::Restore { url: None }, Flight::Start);
    ui.run()
}

impl Session {
    fn action(&mut self, ui: &MainWindow, action: Action, id: &str, arg: i32) {
        if ui.get_busy() {
            return;
        }
        let command = match action {
            Action::Connect => {
                let url = ui.get_center_url().trim().to_owned();
                let token = ui.get_center_token().trim().to_owned();
                let command = if token.is_empty() {
                    Command::Restore { url: Some(url) }
                } else {
                    Command::Connect(Settings { url, token })
                };
                self.dispatch(ui, command, Flight::Connect);
                return;
            }
            Action::SignOut => Command::SignOut(self.last_url.clone()),
            Action::Refresh => Command::Refresh,
            Action::SelectProject => {
                self.project = id.to_owned();
                ui.set_history_archived(false);
                self.open_chat(ui, "");
                return;
            }
            Action::NewChat => {
                ui.set_history_archived(false);
                self.open_chat(ui, "");
                return;
            }
            Action::SelectChat => {
                self.open_chat(ui, id);
                return;
            }
            Action::Attach => Command::PickPdf,
            Action::ClearAttachment => {
                ui.set_attachment("".into());
                self.pending_submission = None;
                self.update_dispatch_options(ui, None);
                return;
            }
            Action::ChooseProvider => {
                ui.set_provider_choice(arg);
                ui.set_override_model("".into());
                ui.set_codex_session("".into());
                self.update_dispatch_options(ui, None);
                return;
            }
            Action::Submit => {
                let Some(submission) = self.submission(ui) else {
                    return;
                };
                Command::Submit(Box::new(submission))
            }
            Action::CreateProject => {
                let name = ui.get_item_name().trim().to_owned();
                if name.is_empty() || name.chars().count() > 100 {
                    ui.set_name_dialog(NameDialog::Closed);
                    notice(ui, "项目名称需包含 1 到 100 个字符。", true);
                    return;
                }
                let id = self
                    .pending_project
                    .as_ref()
                    .filter(|(previous, _)| previous == &name)
                    .map_or_else(|| Uuid::new_v4().to_string(), |(_, id)| id.clone());
                self.pending_project = Some((name.clone(), id.clone()));
                ui.set_name_dialog(NameDialog::Closed);
                Command::CreateProject { name, id }
            }
            Action::Upload => Command::Upload {
                project: self.project.clone(),
                previous: None,
                streaming: self.state.supports("streamed_materials"),
            },
            Action::DownloadMaterial => {
                let Some(file) = self.state.materials.iter().find(|material| {
                    material.id == id
                        && material.project == self.project
                        && material.status == "active"
                }) else {
                    return;
                };
                Command::Download {
                    path: vec![
                        "api".into(),
                        "projects".into(),
                        file.project.clone(),
                        "materials".into(),
                        file.id.clone(),
                    ],
                    name: file.name.clone(),
                }
            }
            Action::RenameMaterial | Action::TrashMaterial | Action::RestoreMaterial => {
                let Some(file) = self
                    .state
                    .materials
                    .iter()
                    .find(|material| material.id == id && material.project == self.project)
                else {
                    return;
                };
                let operation = match action {
                    Action::RenameMaterial => "rename",
                    Action::TrashMaterial => "trash",
                    _ => "restore",
                };
                let name = if operation == "rename" {
                    ui.set_name_dialog(NameDialog::Closed);
                    let name = ui.get_item_name().trim().to_owned();
                    if name.is_empty() || name.chars().count() > 220 {
                        notice(ui, "资料名称需包含 1 到 220 个字符。", true);
                        return;
                    }
                    name
                } else {
                    String::new()
                };
                Command::ChangeMaterial {
                    project: file.project.clone(),
                    id: file.id.clone(),
                    revision: file.revision,
                    action: operation,
                    name,
                }
            }
            Action::SetAccess => Command::SetAccess {
                project: self.project.clone(),
                granted: arg == 1,
            },
            Action::PreviewPage => {
                let Some(job) = self.state.jobs.iter().find(|job| job.id == id) else {
                    return;
                };
                let Ok(page) = u16::try_from(arg) else { return };
                if !(1..=job.pages.unwrap_or(0)).contains(&page) {
                    return;
                }
                Command::PreviewPage {
                    job: job.id.clone(),
                    page,
                }
            }
            Action::DownloadZip | Action::DownloadPage => {
                let Some(job) = self.state.jobs.iter().find(|job| job.id == id) else {
                    return;
                };
                let filename = job.filename.as_deref().unwrap_or("PDF");
                let stem = filename
                    .strip_suffix(".pdf")
                    .or_else(|| filename.strip_suffix(".PDF"))
                    .unwrap_or(filename);
                let (source, name) = if action == Action::DownloadZip {
                    ("pages.zip".to_owned(), format!("{stem}-PNG.zip"))
                } else {
                    if !(1..=i32::from(job.pages.unwrap_or(0))).contains(&arg) {
                        return;
                    }
                    (format!("page-{arg:04}.png"), format!("{stem}-{arg:04}.png"))
                };
                Command::Download {
                    path: vec!["api".into(), "artifacts".into(), job.id.clone(), source],
                    name,
                }
            }
            Action::SaveModels => Command::SaveModels {
                provider: setting_provider(ui.get_default_provider()),
                deepseek: ui.get_default_deepseek().trim().to_owned(),
                minimax: ui.get_default_minimax().trim().to_owned(),
                codex: self
                    .state
                    .has_codex()
                    .then(|| ui.get_default_codex().trim().to_owned()),
            },
            Action::ChooseModelConnection => {
                ui.set_model_connection_choice(arg);
                ui.set_model_key("".into());
                self.render_connection(ui);
                return;
            }
            Action::SaveModelKey | Action::ClearModelKey | Action::GrantModelDevice => {
                let Some(change) = self.model_connection_change(ui, action, id, arg == 1) else {
                    return;
                };
                Command::ChangeModelConnection {
                    provider: setting_provider(ui.get_model_connection_choice()),
                    change,
                }
            }
            Action::MaterialHistory => {
                ui.set_focused_version_sha("".into());
                Command::MaterialHistory {
                    project: self.project.clone(),
                    id: id.to_owned(),
                }
            }
            Action::ReplaceMaterial => {
                let Some((id, history)) = &self.material_history else {
                    return;
                };
                let Some(revision) = history
                    .versions
                    .iter()
                    .map(|version| version.revision)
                    .max()
                else {
                    return;
                };
                Command::Upload {
                    project: self.project.clone(),
                    previous: Some((id.clone(), revision)),
                    streaming: self.state.supports("streamed_materials"),
                }
            }
            Action::DownloadVersion | Action::ResearchWithVersion => {
                let Some((material, history)) = &self.material_history else {
                    return;
                };
                let Ok(revision) = id.parse::<u64>() else {
                    return;
                };
                let Some(version) = history
                    .versions
                    .iter()
                    .find(|version| version.revision == revision)
                else {
                    return;
                };
                if action == Action::ResearchWithVersion {
                    let file = ResearchFile {
                        id: material.clone(),
                        revision,
                        name: version.name.clone(),
                    };
                    self.begin_research(ui, Some(file));
                    return;
                }
                Command::Download {
                    path: vec![
                        "api".into(),
                        "projects".into(),
                        self.project.clone(),
                        "materials".into(),
                        material.clone(),
                        "versions".into(),
                        revision.to_string(),
                    ],
                    name: version.name.clone(),
                }
            }
            Action::DownloadReference => {
                let Some(command) = self.reference_download(id, arg) else {
                    return;
                };
                command
            }
            Action::RetryJob => Command::RetryJob {
                previous: id.to_owned(),
                id: Uuid::new_v4().to_string(),
            },
            Action::OpenJob => {
                self.open_job(ui, id);
                return;
            }
            Action::ShowFullChat => {
                ui.set_focused_job("".into());
                render(ui, &self.state, &self.project, &self.conversation);
                return;
            }
            Action::ProjectTimeline => self.first_timeline_page(),
            Action::MoreProjectTimeline => {
                let Some(offset) = self.timeline_next_offset else {
                    return;
                };
                Command::ProjectTimeline {
                    project: self.project.clone(),
                    before: self.timeline_before,
                    offset,
                }
            }
            Action::RecordTimeline => {
                let title = ui.get_timeline_note_title().trim().to_owned();
                let detail = ui.get_timeline_note_detail().trim().to_owned();
                if title.is_empty() || detail.is_empty() {
                    notice(ui, "请填写标题和项目记录。", true);
                    return;
                }
                let id = self
                    .pending_timeline
                    .as_ref()
                    .filter(|draft| {
                        draft.project == self.project
                            && draft.title == title
                            && draft.detail == detail
                    })
                    .map_or_else(|| Uuid::new_v4().to_string(), |draft| draft.id.clone());
                self.pending_timeline = Some(TimelineDraft {
                    id: id.clone(),
                    project: self.project.clone(),
                    title: title.clone(),
                    detail: detail.clone(),
                });
                Command::RecordTimeline {
                    project: self.project.clone(),
                    id,
                    title,
                    detail,
                }
            }
            Action::AssignConversation => {
                let Some(project) = selected(&self.state.projects, ui.get_assign_choice()) else {
                    return;
                };
                if self.conversation.is_empty() || !self.project.is_empty() {
                    return;
                }
                Command::AssignConversation {
                    id: self.conversation.clone(),
                    project: project.id.clone(),
                }
            }
            Action::BeginResearch => {
                self.begin_research(ui, None);
                return;
            }
            Action::ChooseResearchOperation => {
                ui.set_operation_choice(arg);
                ui.set_research_target_choice(0);
                self.update_research(ui);
                return;
            }
            Action::SubmitResearch => {
                let Some(submission) = self.research_submission(ui) else {
                    return;
                };
                Command::Submit(Box::new(submission))
            }
            Action::ShowLeads => {
                ui.set_focused_notice("".into());
                ui.set_pane(Pane::Leads);
                render_leads(ui, &self.state, &self.project);
                return;
            }
            Action::BrowseExternalSources => Command::ReadExternalSources(self.project.clone()),
            Action::AddExternalSource => {
                let url = ui.get_external_source_url();
                let Some(url) = safe_source_url(url.trim()) else {
                    notice(ui, "请输入有效的 HTTP 或 HTTPS 资料网址。", true);
                    return;
                };
                Command::ChangeExternalSource {
                    project: self.project.clone(),
                    change: ExternalSourceChange::Add(url.to_owned()),
                }
            }
            Action::RemoveExternalSource => Command::ChangeExternalSource {
                project: self.project.clone(),
                change: ExternalSourceChange::Remove(id.to_owned()),
            },
            Action::CreateWatch => {
                let phrase = ui.get_watch_phrase().trim().to_owned();
                if phrase.is_empty() {
                    notice(ui, "请输入要关注的词组。", true);
                    return;
                }
                Command::CreateWatch {
                    project: self.project.clone(),
                    phrase,
                }
            }
            Action::ArchiveNotice => Command::ArchiveNotice {
                id: id.to_owned(),
                archived: arg == 1,
            },
            Action::ArchiveConversation => Command::ArchiveConversation {
                id: id.to_owned(),
                archived: arg == 1,
            },
            Action::Search | Action::SearchMore => {
                let text = ui.get_search_text().trim().to_owned();
                if text.is_empty() {
                    notice(ui, "请输入搜索关键词。", true);
                    return;
                }
                let project = if ui.get_search_in_project() {
                    nonempty(&self.project)
                } else {
                    None
                };
                let query = SearchQuery { text, project };
                let offset =
                    if action == Action::SearchMore && self.search_query.as_ref() == Some(&query) {
                        self.search_offset.unwrap_or(0)
                    } else {
                        0
                    };
                Command::Search { query, offset }
            }
            Action::OpenSearchResult => {
                self.open_search_result(ui, id);
                return;
            }
            Action::CiteSearchResult => {
                self.cite_search_result(ui, id);
                return;
            }
        };
        self.dispatch(ui, command, Flight::User);
    }

    fn submission(&mut self, ui: &MainWindow) -> Option<Submission> {
        let attachment = ui.get_attachment();
        let pdf = !attachment.is_empty();
        let prompt = ui.get_draft().trim().to_owned();
        let prompt = if pdf && prompt.is_empty() {
            format!("将 {attachment} 逐页转为 PNG")
        } else {
            prompt
        };
        if prompt.is_empty() || prompt.chars().count() > 12_000 {
            notice(ui, "问题需包含 1 到 12000 个字符，也可以选择 PDF。", true);
            return None;
        }
        let target = self.target_id(ui).unwrap_or("auto").to_owned();
        let provider = if pdf {
            ""
        } else {
            composer_provider(ui.get_provider_choice())
        };
        let model = if pdf {
            String::new()
        } else {
            ui.get_override_model().trim().to_owned()
        };
        if model.chars().count() > 120 {
            notice(ui, "模型 ID 长度不能超过 120 个字符。", true);
            return None;
        }
        let codex_session = ui.get_codex_session();
        let use_codex =
            !pdf && (provider == "codex" || (provider.is_empty() && self.state.default == "codex"));
        let codex_session = if use_codex && !codex_session.trim().is_empty() {
            match Uuid::parse_str(codex_session.trim()) {
                Ok(id) => Some(id.to_string()),
                Err(_) => {
                    notice(
                        ui,
                        "请输入已绑定的 Codex 会话 UUID，或留空开启新会话。",
                        true,
                    );
                    return None;
                }
            }
        } else {
            None
        };
        let draft = Draft {
            prompt,
            project: nonempty(&self.project),
            conversation: nonempty(&self.conversation),
            target,
            provider: provider.to_owned(),
            model,
            pdf,
            manage_files: ui.get_manage_files() && ui.get_allow_manage(),
            codex_session,
            research: None,
        };
        Some(self.pending(draft))
    }

    fn pending(&mut self, draft: Draft) -> Submission {
        let submission = match self.pending_submission.take() {
            Some(pending) if pending.draft == draft => pending,
            _ => Submission {
                id: Uuid::new_v4().to_string(),
                draft,
            },
        };
        self.pending_submission = Some(submission.clone());
        submission
    }

    fn target_id(&self, ui: &MainWindow) -> Option<&str> {
        selected(&self.targets, ui.get_target_choice().checked_sub(1)?).map(String::as_str)
    }

    fn update_dispatch_options(&mut self, ui: &MainWindow, preserve: Option<&str>) {
        let pdf = !ui.get_attachment().is_empty();
        let selected_provider = composer_provider(ui.get_provider_choice());
        let capability = if pdf {
            "pdf"
        } else if selected_provider.is_empty() {
            &self.state.default
        } else {
            selected_provider
        };
        let managed = self
            .state
            .connections
            .as_ref()
            .and_then(|connections| connections.get(capability))
            .filter(|item| item.configured);
        self.targets = self
            .state
            .devices
            .iter()
            .filter(|device| {
                self.state.connections.is_none() && capability != "codex"
                    || device.supports(capability)
                    || managed.is_some_and(|item| item.devices.contains(&device.id))
            })
            .map(|device| device.id.clone())
            .collect();
        render_options(ui, &self.state, &self.targets);
        let keep = preserve.and_then(|target| self.targets.iter().position(|id| id == target));
        ui.set_target_choice(
            keep.and_then(|index| i32::try_from(index + 1).ok())
                .unwrap_or(0),
        );
        ui.set_codex_choice(capability == "codex");
    }

    fn model_connection_change(
        &self,
        ui: &MainWindow,
        action: Action,
        id: &str,
        granted: bool,
    ) -> Option<ModelConnectionChange> {
        let provider = setting_provider(ui.get_model_connection_choice());
        let current = self.state.connections.as_ref()?.get(provider)?;
        match action {
            Action::SaveModelKey => {
                let key = Zeroizing::new(ui.get_model_key().trim().to_owned());
                ui.set_model_key("".into());
                if key.is_empty()
                    || key.len() > 4096
                    || !key.bytes().all(|byte| byte.is_ascii_graphic())
                {
                    notice(ui, "请输入完整的 API 密钥，密钥中不能有空格或换行。", true);
                    return None;
                }
                Some(ModelConnectionChange::Save(key))
            }
            Action::ClearModelKey if current.configured => {
                ui.set_name_dialog(NameDialog::Closed);
                Some(ModelConnectionChange::Clear)
            }
            Action::GrantModelDevice
                if current.configured
                    && self.state.devices.iter().any(|device| device.id == id) =>
            {
                let mut devices = current.devices.clone();
                devices.retain(|device| device != id);
                if granted {
                    devices.push(id.to_owned());
                }
                Some(ModelConnectionChange::Grant(devices))
            }
            _ => None,
        }
    }

    fn render_connection(&self, ui: &MainWindow) {
        if ui.get_model_connection_choice() == 2 && !self.state.has_codex() {
            ui.set_model_connection_choice(0);
        }
        render_model_connection(
            ui,
            &self.state,
            setting_provider(ui.get_model_connection_choice()),
        );
    }

    fn reference_download(&self, job_id: &str, index: i32) -> Option<Command> {
        let job = self.state.jobs.iter().find(|job| job.id == job_id)?;
        let project = job.project.as_ref()?;
        let source = selected(&job.sources, index)?;
        if self.state.supports("material_history") {
            return Some(Command::DownloadReference {
                project: project.clone(),
                id: source.id.clone(),
                sha: source.sha.clone(),
            });
        }
        let file = self.state.materials.iter().find(|material| {
            material.id == source.id
                && &material.project == project
                && material.sha == source.sha
                && material.status == "active"
        })?;
        Some(Command::Download {
            path: vec![
                "api".into(),
                "projects".into(),
                project.clone(),
                "materials".into(),
                file.id.clone(),
            ],
            name: file.name.clone(),
        })
    }

    fn begin_research(&mut self, ui: &MainWindow, file: Option<ResearchFile>) {
        if self.project.is_empty() {
            return;
        }
        ui.set_operation_choice(if file.is_some() { 1 } else { 0 });
        ui.set_research_target_choice(0);
        ui.set_research_material_choice(0);
        ui.set_research_note("".into());
        self.historic_research_file = file;
        self.research_targets.clear();
        self.research_files.clear();
        ui.set_pane(Pane::Research);
        self.update_research(ui);
    }

    fn update_research(&mut self, ui: &MainWindow) {
        let operation = selected(&RESEARCH, ui.get_operation_choice()).unwrap_or(&RESEARCH[0]);
        let preserve_target =
            selected(&self.research_targets, ui.get_research_target_choice() - 1).cloned();
        self.research_targets = self
            .state
            .devices
            .iter()
            .filter(|device| device.supports(operation.capability))
            .map(|device| device.id.clone())
            .collect();
        let preserve_file = selected(&self.research_files, ui.get_research_material_choice() - 1)
            .or(self.historic_research_file.as_ref())
            .cloned();
        self.research_files = self
            .state
            .materials
            .iter()
            .filter(|file| file.project == self.project && file.status == "active")
            .map(|file| ResearchFile {
                id: file.id.clone(),
                revision: file.revision,
                name: file.name.clone(),
            })
            .collect();
        if let Some(file) = &self.historic_research_file
            && !self
                .research_files
                .iter()
                .any(|candidate| candidate.id == file.id && candidate.revision == file.revision)
        {
            self.research_files.push(file.clone());
        }
        ui.set_operation_labels(rows(
            RESEARCH.iter().map(|item| item.title.into()).collect(),
        ));
        ui.set_research_description(operation.description.into());
        ui.set_research_needs_input(operation.needs_input);
        ui.set_research_can_run(!self.research_targets.is_empty());
        ui.set_research_target_labels(device_options(&self.state, &self.research_targets));
        let mut files = vec!["选择资料版本".into()];
        files.extend(
            self.research_files
                .iter()
                .map(|file| format!("{} · 第 {} 版", file.name, file.revision).into()),
        );
        ui.set_research_material_labels(rows(files));
        let target_index = preserve_target
            .as_ref()
            .and_then(|target| self.research_targets.iter().position(|id| id == target));
        let file_index = preserve_file.as_ref().and_then(|file| {
            self.research_files.iter().position(|candidate| {
                candidate.id == file.id && candidate.revision == file.revision
            })
        });
        ui.set_research_target_choice(combo_index(target_index));
        ui.set_research_material_choice(combo_index(file_index));
    }

    fn research_submission(&mut self, ui: &MainWindow) -> Option<Submission> {
        let operation = selected(&RESEARCH, ui.get_operation_choice())?;
        if self.project.is_empty() || self.research_targets.is_empty() {
            return None;
        }
        let input = if operation.needs_input {
            let file = selected(&self.research_files, ui.get_research_material_choice() - 1)?;
            Some((file.id.clone(), file.revision))
        } else {
            None
        };
        let target = selected(&self.research_targets, ui.get_research_target_choice() - 1)
            .map_or_else(|| "auto".to_owned(), String::clone);
        if target == "auto"
            && !self
                .state
                .devices
                .iter()
                .any(|device| device.online && self.research_targets.contains(&device.id))
        {
            notice(
                ui,
                "当前可执行设备已离线。可明确选择设备等待上线，或稍后自动选择。",
                true,
            );
            return None;
        }
        let note = ui.get_research_note();
        if note.chars().count() > 11_900 {
            notice(ui, "科研任务说明过长，请缩短后提交。", true);
            return None;
        }
        let prompt = if note.trim().is_empty() {
            operation.title.to_owned()
        } else {
            format!("{}\n{}", operation.title, note.trim())
        };
        Some(self.pending(Draft {
            prompt,
            project: nonempty(&self.project),
            conversation: nonempty(&self.conversation),
            target,
            provider: String::new(),
            model: String::new(),
            pdf: false,
            manage_files: false,
            codex_session: None,
            research: Some(ResearchOrder {
                operation: operation.capability,
                input,
            }),
        }))
    }

    fn open_chat(&mut self, ui: &MainWindow, conversation: &str) {
        self.conversation = conversation.to_owned();
        self.clear_draft(ui);
        ui.set_nav_open(false);
        ui.set_pane(Pane::Conversation);
        ui.set_trash_open(false);
        ui.set_archived_open(false);
        ui.set_watch_phrase("".into());
        ui.set_focused_notice("".into());
        ui.set_focused_job("".into());
        ui.set_focused_version_sha("".into());
        ui.set_timeline_note_open(false);
        ui.set_timeline_note_title("".into());
        ui.set_timeline_note_detail("".into());
        self.material_history = None;
        render(ui, &self.state, &self.project, &self.conversation);
        notice(ui, "", false);
    }

    fn open_search_result(&mut self, ui: &MainWindow, key: &str) {
        let Some((kind, id)) = key.split_once(':') else {
            return;
        };
        let Some(hit) = self
            .search_hits
            .iter()
            .find(|hit| hit.kind == kind && hit.id == id)
        else {
            return;
        };
        let archived = hit.archived;
        let conversation = hit.conversation.clone().unwrap_or_default();
        let material = hit.material.clone().unwrap_or_else(|| id.to_owned());
        let sha = hit.sha.clone().unwrap_or_default();
        let project = hit.project.clone().unwrap_or_default();
        if kind == "chat" && self.open_job(ui, id) {
            return;
        }
        self.project = project;
        ui.set_history_archived(kind == "chat" && archived);
        self.open_chat(ui, &conversation);
        match kind {
            "material" => {
                ui.set_pane(Pane::Materials);
                if self.state.supports("material_history") {
                    ui.set_focused_version_sha(sha.into());
                    self.dispatch(
                        ui,
                        Command::MaterialHistory {
                            project: self.project.clone(),
                            id: material,
                        },
                        Flight::User,
                    );
                }
            }
            "notice" => {
                ui.set_archived_open(archived);
                ui.set_focused_notice(id.into());
                ui.set_pane(Pane::Leads);
                render_leads(ui, &self.state, &self.project);
            }
            _ => {}
        }
    }

    fn open_job(&mut self, ui: &MainWindow, id: &str) -> bool {
        let Some(job) = self.state.jobs.iter().find(|job| job.id == id) else {
            return false;
        };
        let conversation = job.conversation.clone();
        self.project = job.project.clone().unwrap_or_default();
        ui.set_history_archived(job.archived);
        self.open_chat(ui, &conversation);
        ui.set_focused_job(id.into());
        render(ui, &self.state, &self.project, &self.conversation);
        true
    }

    fn first_timeline_page(&self) -> Command {
        Command::ProjectTimeline {
            project: self.project.clone(),
            before: None,
            offset: 0,
        }
    }

    fn cite_search_result(&mut self, ui: &MainWindow, key: &str) {
        let Some((kind, id)) = key.split_once(':') else {
            return;
        };
        let Some(hit) = self
            .search_hits
            .iter()
            .find(|hit| hit.kind == kind && hit.id == id)
        else {
            return;
        };
        let excerpt = hit.excerpt.trim();
        if excerpt.is_empty() {
            return;
        }
        let project = hit
            .project
            .as_deref()
            .and_then(|id| self.state.projects.iter().find(|item| item.id == id));
        let origin = project.map_or("独立对话", |item| item.name.as_str());
        let kind = match kind {
            "chat" => "对话",
            "material" => "资料",
            "notice" => "线索",
            _ => "记录",
        };
        let mut citation = format!("引用「{}」 · {origin} · {kind} {id}\n", hit.title);
        if let Some(sha) = &hit.sha {
            citation.push_str(&format!("版本 SHA-256 {sha}\n"));
        }
        citation.push_str(
            &excerpt
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let draft = ui.get_draft();
        let draft = draft.trim_end();
        let combined = if draft.is_empty() {
            citation
        } else {
            format!("{draft}\n\n{citation}")
        };
        self.pending_submission = None;
        ui.set_draft(combined.into());
        ui.set_pane(Pane::Conversation);
        notice(ui, "引用已放入当前对话输入框。", false);
    }

    fn clear_draft(&mut self, ui: &MainWindow) {
        self.pending_submission = None;
        ui.set_draft("".into());
        ui.set_attachment("".into());
        ui.set_override_model("".into());
        ui.set_codex_session("".into());
        ui.set_target_choice(0);
        ui.set_provider_choice(0);
        ui.set_manage_files(false);
        self.update_dispatch_options(ui, None);
    }

    fn dispatch(&mut self, ui: &MainWindow, command: Command, flight: Flight) {
        if flight != Flight::Poll {
            ui.set_busy(true);
            let label = match &command {
                Command::Connect(_) | Command::Restore { .. } => "正在检查中心连接…",
                Command::Refresh => "正在同步…",
                Command::Submit(_) => "正在提交任务…",
                Command::Upload { .. } => "请选择要上传的资料。",
                Command::PickPdf => "请选择要添加的 PDF。",
                Command::Download { .. } | Command::DownloadReference { .. } => "正在准备文件…",
                Command::PreviewPage { .. } => "正在读取页图…",
                Command::Search { .. } => "正在搜索…",
                _ => "正在处理…",
            };
            notice(ui, label, false);
        }
        if self.active.is_some() {
            self.deferred = Some((command, flight));
            return;
        }
        if self.send.try_send(command).is_ok() {
            self.active = Some(flight);
        } else {
            ui.set_busy(false);
            notice(ui, "连接服务未能接收请求。请重新启动工作台。", true);
        }
    }

    fn complete(&mut self, ui: &MainWindow, result: Result<Event, Error>) {
        let flight = self.active.take().unwrap_or(Flight::Poll);
        self.next_poll = Instant::now() + SYNC_INTERVAL;
        ui.set_busy(false);
        match result {
            Ok(Event::Link {
                url,
                saved,
                snapshot,
                notice: warning,
            }) => {
                ui.set_saved_login(saved);
                ui.set_center_url(url.as_str().into());
                ui.set_center_token("".into());
                if let Some(state) = snapshot {
                    self.clear_draft(ui);
                    if !ui.get_connected() || self.last_url != url {
                        let latest = state.jobs.iter().find(|job| !job.archived);
                        self.project = latest
                            .and_then(|job| job.project.clone())
                            .unwrap_or_default();
                        self.conversation =
                            latest.map_or_else(String::new, |job| job.conversation.clone());
                        self.clear_search(ui);
                        ui.set_pane(Pane::Conversation);
                        ui.set_trash_open(false);
                        ui.set_nav_open(false);
                        ui.set_history_archived(false);
                    }
                    ui.set_connected(true);
                    ui.set_settings_open(false);
                    ui.set_connection_label("中心已连接".into());
                    self.set_models(ui, &state);
                    self.state = state;
                    self.update_dispatch_options(ui, None);
                    self.render_connection(ui);
                    render(ui, &self.state, &self.project, &self.conversation);
                }
                self.last_url = url;
                notice(
                    ui,
                    warning.as_ref().map_or("", |error| &error.message),
                    warning.is_some(),
                );
            }
            Ok(Event::SignedOut(warning)) => {
                self.disconnect(ui);
                ui.set_saved_login(warning.is_some() && ui.get_saved_login());
                ui.set_center_url(self.last_url.as_str().into());
                notice(
                    ui,
                    warning.as_deref().unwrap_or("已退出登录。"),
                    warning.is_some(),
                );
            }
            Ok(Event::Snapshot(state)) => {
                ui.set_connection_label("中心已连接".into());
                if state != self.state {
                    let target = self.target_id(ui).map(str::to_owned);
                    if state.default != self.state.default || state.models != self.state.models {
                        self.set_models(ui, &state);
                    }
                    self.state = state;
                    self.update_dispatch_options(ui, target.as_deref());
                    self.render_connection(ui);
                    render(ui, &self.state, &self.project, &self.conversation);
                    if ui.get_pane() == Pane::Research {
                        self.update_research(ui);
                    }
                }
                if flight == Flight::User {
                    notice(ui, "已同步。", false);
                }
            }
            Ok(Event::Attached(name)) => {
                ui.set_attachment(name.into());
                self.pending_submission = None;
                self.update_dispatch_options(ui, None);
                notice(ui, "", false);
            }
            Ok(Event::Submitted { id, conversation }) => {
                self.conversation = conversation;
                self.clear_draft(ui);
                ui.set_selected_thread(self.conversation.as_str().into());
                ui.set_pane(Pane::Conversation);
                notice(ui, &format!("已提交任务 · {id}"), false);
                self.next_poll = Instant::now();
            }
            Ok(Event::CreatedProject(id)) => {
                self.pending_project = None;
                self.project = id;
                ui.set_history_archived(false);
                self.open_chat(ui, "");
                notice(ui, "项目已创建。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::CreatedWatch) => {
                ui.set_watch_phrase("".into());
                notice(ui, "已添加关注。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::ModelConnectionChanged {
                provider,
                state,
                message,
            }) => {
                if let Some(connections) = &mut self.state.connections {
                    connections.insert(provider.to_owned(), state);
                }
                let target = self.target_id(ui).map(str::to_owned);
                self.update_dispatch_options(ui, target.as_deref());
                self.render_connection(ui);
                notice(ui, message, false);
            }
            Ok(Event::MaterialHistory {
                project,
                id,
                history,
            }) => {
                if project == self.project {
                    let material = self
                        .state
                        .materials
                        .iter()
                        .find(|item| item.id == id && item.project == project);
                    let name = material
                        .map(|file| file.name.as_str())
                        .or_else(|| {
                            history
                                .versions
                                .first()
                                .map(|version| version.name.as_str())
                        })
                        .unwrap_or("资料");
                    ui.set_material_name(name.into());
                    ui.set_material_active(material.is_some_and(|file| file.status == "active"));
                    render_history(ui, &history);
                    self.material_history = Some((id, history));
                    ui.set_pane(Pane::Versions);
                }
                notice(ui, "", false);
            }
            Ok(Event::MaterialReplaced { project, id }) => {
                self.dispatch(ui, Command::MaterialHistory { project, id }, Flight::User);
                self.next_poll = Instant::now();
            }
            Ok(Event::ProjectTimeline {
                project,
                offset,
                timeline,
            }) => {
                if project == self.project {
                    if offset == 0 {
                        self.project_events.clear();
                        self.timeline_before = timeline.before;
                    }
                    self.timeline_next_offset = timeline.next_offset;
                    self.project_events.extend(timeline.events);
                    render_timeline(ui, &self.project_events);
                    ui.set_timeline_has_more(self.timeline_next_offset.is_some());
                    ui.set_pane(Pane::Timeline);
                }
                notice(ui, "", false);
            }
            Ok(Event::TimelineRecorded(project)) => {
                self.pending_timeline = None;
                ui.set_timeline_note_open(false);
                ui.set_timeline_note_title("".into());
                ui.set_timeline_note_detail("".into());
                if project == self.project {
                    self.dispatch(ui, self.first_timeline_page(), Flight::User);
                }
                notice(ui, "项目记录已保存。", false);
            }
            Ok(Event::PagePreview { page, image }) => {
                ui.set_preview_image(Image::from_rgba8(image));
                ui.set_preview_title(format!("第 {page} 页").into());
                ui.set_preview_open(true);
                notice(ui, "", false);
            }
            Ok(Event::Retried(id)) => {
                ui.set_focused_job("".into());
                notice(ui, &format!("已提交重跑 · {id}"), false);
                self.next_poll = Instant::now();
            }
            Ok(Event::AssignedConversation { id, project }) => {
                self.project = project;
                self.conversation = id;
                ui.set_pane(Pane::Conversation);
                render(ui, &self.state, &self.project, &self.conversation);
                notice(ui, "已归入项目，正在同步对话。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::ExternalSources { project, sources }) => {
                if project == self.project {
                    render_external_sources(ui, sources);
                    ui.set_pane(Pane::Sources);
                }
                notice(ui, "", false);
            }
            Ok(Event::ExternalSourcesChanged { project, message }) => {
                ui.set_external_source_url("".into());
                self.dispatch(ui, Command::ReadExternalSources(project), Flight::User);
                notice(ui, message, false);
            }
            Ok(Event::Search {
                query,
                offset,
                page,
            }) => {
                if offset == 0 || self.search_query.as_ref() != Some(&query) {
                    self.search_hits.clear();
                }
                self.search_query = Some(query);
                self.search_offset = page.next_offset;
                self.search_hits.extend(page.results);
                ui.set_search_done(true);
                render_search(ui, &self.search_hits, self.search_offset.is_some());
                notice(ui, "", false);
            }
            Ok(Event::Changed(message)) => {
                notice(ui, message, false);
                self.next_poll = Instant::now();
                if ui.get_settings_open() && ui.get_connected() {
                    // Configuration can be edited without waiting for the background polling interval.
                    self.dispatch(ui, Command::Refresh, Flight::Poll);
                }
            }
            Ok(Event::Downloaded) => notice(ui, "文件已保存。", false),
            Ok(Event::Cancelled) => notice(ui, "", false),
            Err(error) => {
                if error.unauthorized() && flight != Flight::Connect {
                    self.disconnect(ui);
                    notice(ui, &error.message, true);
                    self.deferred = None;
                } else if flight == Flight::Poll {
                    ui.set_connection_label("暂无法同步".into());
                } else {
                    notice(ui, &error.message, true);
                }
            }
        }
        if let Some((command, flight)) = self.deferred.take() {
            self.dispatch(ui, command, flight);
        }
    }

    fn set_models(&self, ui: &MainWindow, state: &State) {
        let selected = PROVIDERS.iter().position(|value| *value == state.default);
        ui.set_default_provider(
            selected
                .and_then(|index| i32::try_from(index).ok())
                .unwrap_or(0),
        );
        ui.set_default_deepseek(state.models.deepseek.as_str().into());
        ui.set_default_minimax(state.models.minimax.as_str().into());
        ui.set_default_codex(state.models.codex.as_str().into());
    }

    fn disconnect(&mut self, ui: &MainWindow) {
        self.state = State::default();
        self.project.clear();
        self.conversation.clear();
        self.pending_project = None;
        self.material_history = None;
        self.project_events.clear();
        self.pending_timeline = None;
        self.clear_draft(ui);
        self.clear_search(ui);
        ui.set_connected(false);
        ui.set_settings_open(true);
        ui.set_settings_tab(SettingsTab::Center);
        ui.set_nav_open(false);
        ui.set_center_token("".into());
        ui.set_model_key("".into());
        ui.set_focused_notice("".into());
        ui.set_focused_job("".into());
        ui.set_preview_open(false);
        ui.set_connection_label("未连接中心".into());
        render(ui, &self.state, "", "");
    }

    fn clear_search(&mut self, ui: &MainWindow) {
        self.search_query = None;
        self.search_offset = None;
        self.search_hits.clear();
        ui.set_search_text("".into());
        ui.set_search_done(false);
        ui.set_search_in_project(true);
        render_search(ui, &[], false);
    }
}

fn nonempty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

fn selected<T>(items: &[T], index: i32) -> Option<&T> {
    items.get(usize::try_from(index).ok()?)
}

fn combo_index(index: Option<usize>) -> i32 {
    index
        .and_then(|index| i32::try_from(index + 1).ok())
        .unwrap_or(0)
}

fn setting_provider(index: i32) -> &'static str {
    selected(&PROVIDERS, index).copied().unwrap_or("deepseek")
}

fn composer_provider(index: i32) -> &'static str {
    index
        .checked_sub(1)
        .and_then(|index| selected(&PROVIDERS, index))
        .copied()
        .unwrap_or("")
}

fn notice(ui: &MainWindow, label: &str, alert: bool) {
    ui.set_notice(label.into());
    ui.set_alert(alert);
}
