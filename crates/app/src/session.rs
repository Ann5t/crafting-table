use crate::api::{
    Error, MaterialHistory, ModelCatalog, Models, ProjectEvent, ReferenceInput, SearchHit, State,
    StateUpdate,
};
use crate::drafts::{Attempt, Drafts, Location};
use crate::view::{
    device_options, provider_name, render, render_external_sources, render_history, render_leads,
    render_materials, render_model_connection, render_search, render_timeline, rows,
    safe_source_url,
};
use crate::worker::{
    Command, Draft, Event, ExternalSourceChange, ModelConnectionChange, ResearchOrder, SearchQuery,
    Submission, Worker,
};
use crate::{Action, MainWindow, NameDialog, Pane, Platform, Settings, SettingsTab};
use slint::{ComponentHandle, Image, Timer, TimerMode};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

const SYNC_INTERVAL: Duration = Duration::from_secs(5);
const PROVIDERS: [&str; 3] = ["deepseek", "minimax", "codex"];
const MAX_REFERENCES: usize = 8;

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

struct DraftReference {
    input: ReferenceInput,
    title: String,
}

struct Origin {
    kind: String,
    id: String,
    project: String,
    conversation: String,
    sha: String,
    revision: Option<u64>,
    archived: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Flight {
    Start,
    Connect,
    User,
    Poll,
    ModelCatalog(&'static str),
}

struct Session {
    send: mpsc::SyncSender<Command>,
    active: Option<Flight>,
    deferred: Option<(Command, Flight)>,
    next_poll: Instant,
    state: State,
    drafts: Drafts,
    draft_scope: Option<String>,
    cursor: Option<String>,
    project: String,
    conversation: String,
    pending_submission: Option<Submission>,
    submit_after_draft: Option<(u64, Box<Submission>)>,
    submitted_job: Option<String>,
    draft_references: Vec<DraftReference>,
    pending_project: Option<(String, String)>,
    last_url: String,
    search_query: Option<SearchQuery>,
    search_hits: Vec<SearchHit>,
    search_offset: Option<u64>,
    targets: Vec<String>,
    model_catalogs: BTreeMap<&'static str, Option<ModelCatalog>>,
    request_model_catalogs: bool,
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
    ui.set_codex_local_login(platform.supports_local_codex());
    if ui.get_codex_local_login() {
        ui.set_codex_status_text("检查本机的 ChatGPT 登录状态。".into());
    }
    #[cfg(target_os = "android")]
    {
        ui.set_platform_font_family("Noto Sans CJK SC".into());
        ui.set_use_window_insets(true);
    }
    let (send, commands) = mpsc::sync_channel(1);
    let (report, events) = mpsc::sync_channel(1);
    let (progress, updates) = mpsc::sync_channel(1);
    let wake_ui = {
        let weak = ui.as_weak();
        move || {
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_background_ready());
        }
    };
    let drafts = Drafts::start(platform.clone(), wake_ui.clone())
        .map_err(|error| slint::PlatformError::OtherError(Box::new(error)))?;
    let codex_platform = platform.clone();
    std::thread::Builder::new()
        .name("crafting-table-network".into())
        .spawn(move || {
            let mut worker = Worker::new(platform.as_ref());
            while let Ok(command) = commands.recv() {
                let result = worker.execute(command, |message| {
                    if progress.try_send(message).is_ok() {
                        wake_ui();
                    }
                });
                if report.send(result).is_err() {
                    break;
                }
                wake_ui();
            }
        })
        .map_err(|error| slint::PlatformError::OtherError(Box::new(error)))?;
    let session = Rc::new(RefCell::new(Session {
        send,
        active: None,
        deferred: None,
        next_poll: Instant::now(),
        state: State::default(),
        drafts,
        draft_scope: None,
        cursor: None,
        project: String::new(),
        conversation: String::new(),
        pending_submission: None,
        submit_after_draft: None,
        submitted_job: None,
        draft_references: Vec::new(),
        pending_project: None,
        last_url: String::new(),
        search_query: None,
        search_hits: Vec::new(),
        search_offset: None,
        targets: Vec::new(),
        model_catalogs: BTreeMap::new(),
        request_model_catalogs: false,
        material_history: None,
        research_targets: Vec::new(),
        research_files: Vec::new(),
        historic_research_file: None,
        project_events: Vec::new(),
        timeline_before: None,
        timeline_next_offset: None,
        pending_timeline: None,
    }));

    let timer = Rc::new(Timer::default());
    let weak = ui.as_weak();
    let owner = session.clone();
    let deadline = timer.clone();
    ui.on_action(move |action, id, arg| {
        if let Some(ui) = weak.upgrade() {
            if matches!(action, Action::CodexLogin | Action::CodexStatus) {
                local_codex(&ui, codex_platform.clone(), action == Action::CodexLogin);
                return;
            }
            let mut session = owner.borrow_mut();
            session.action(&ui, action, id.as_str(), arg);
            session.arm_timer(&ui, &deadline);
        }
    });
    let weak = ui.as_weak();
    let owner = session.clone();
    let deadline = timer.clone();
    ui.on_draft_edited(move |text| {
        if let Some(ui) = weak.upgrade() {
            let mut session = owner.borrow_mut();
            session.edit_draft(&ui, text.as_str());
            session.arm_timer(&ui, &deadline);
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

    let weak = ui.as_weak();
    let owner = session.clone();
    ui.on_background_ready(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut session = owner.borrow_mut();
        if session.drafts.receive() {
            session.dispatch(&ui, Command::Restore { url: None }, Flight::Start);
        }
        if let Ok(message) = updates.try_recv() {
            notice(&ui, message, false);
        }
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
        session.drafts.flush_due();
        session.resume_submission(&ui);
        session.render_draft_status(&ui);
        if session.can_poll(&ui) && Instant::now() >= session.next_poll {
            session.dispatch(&ui, Command::Refresh(None), Flight::Poll);
        }
        session.arm_timer(&ui, &timer);
    });

    ui.set_busy(true);
    let result = ui.run();
    session.borrow_mut().drafts.finish();
    result
}

fn local_codex(ui: &MainWindow, platform: Arc<dyn Platform>, login: bool) {
    if !ui.get_codex_local_login() || ui.get_codex_checking() {
        return;
    }
    ui.set_codex_checking(true);
    ui.set_codex_status_text(
        if login {
            "正在打开官方登录。请在浏览器中完成授权。"
        } else {
            "正在检查本机登录…"
        }
        .into(),
    );
    let weak = ui.as_weak();
    if std::thread::Builder::new()
        .name("crafting-table-codex-login".into())
        .spawn(move || {
            let status = platform
                .local_codex_status(login)
                .unwrap_or_else(|error| error);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_codex_checking(false);
                ui.set_codex_status_text(status.into());
            });
        })
        .is_err()
    {
        ui.set_codex_checking(false);
        ui.set_codex_status_text("无法启动本机 Codex 登录检查。".into());
    }
}

impl Session {
    fn can_poll(&self, ui: &MainWindow) -> bool {
        self.active.is_none() && self.submit_after_draft.is_none() && ui.get_connected()
    }

    fn arm_timer(&self, ui: &MainWindow, timer: &Timer) {
        let next = self.can_poll(ui).then_some(self.next_poll);
        if let Some(due) = self.drafts.due().into_iter().chain(next).min() {
            let weak = ui.as_weak();
            timer.start(
                TimerMode::SingleShot,
                due.saturating_duration_since(Instant::now()),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_background_ready();
                    }
                },
            );
        } else {
            timer.stop();
        }
    }

    fn draft_location(&self) -> Option<Location> {
        Some(Location {
            scope: self.draft_scope.clone()?,
            project: self.project.clone(),
            conversation: self.conversation.clone(),
        })
    }

    fn edit_draft(&mut self, ui: &MainWindow, text: &str) {
        if let Some(location) = self.draft_location() {
            self.drafts.edit(location, text);
        }
        self.render_draft_status(ui);
    }

    fn reveal_draft(&self, ui: &MainWindow) {
        let text = self
            .draft_location()
            .map_or("", |key| self.drafts.text(&key));
        ui.set_draft(text.into());
        self.render_draft_status(ui);
    }

    fn render_draft_status(&self, ui: &MainWindow) {
        let status = if ui.get_draft().is_empty() || self.draft_scope.is_none() {
            ""
        } else {
            self.drafts.status()
        };
        ui.set_draft_status(status.into());
    }

    fn action(&mut self, ui: &MainWindow, action: Action, id: &str, arg: i32) {
        if ui.get_busy() {
            return;
        }
        let command = match action {
            Action::CodexLogin | Action::CodexStatus => return,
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
            Action::Refresh => Command::Refresh(None),
            Action::SelectProject => {
                self.open_chat(ui, Some(id.to_owned()), "");
                return;
            }
            Action::NewChat => {
                ui.set_history_archived(false);
                let project = if arg == 1 {
                    self.project.clone()
                } else {
                    String::new()
                };
                self.open_chat(ui, Some(project), "");
                return;
            }
            Action::SelectChat => {
                self.open_chat(ui, None, id);
                return;
            }
            Action::Attach => Command::PickAttachment,
            Action::ClearAttachment => {
                ui.set_attachment("".into());
                self.pending_submission = None;
                self.update_dispatch_options(ui, None);
                return;
            }
            Action::RemoveDraftReference => {
                if let Ok(index) = usize::try_from(arg)
                    && index < self.draft_references.len()
                {
                    self.draft_references.remove(index);
                    self.pending_submission = None;
                    self.render_draft_references(ui);
                }
                return;
            }
            Action::ChooseRequestModel => {
                let options = self.request_models(ui);
                let Some((provider, model)) = selected(&options, arg) else {
                    return;
                };
                let index = PROVIDERS.iter().position(|value| value == provider);
                ui.set_provider_choice(combo_index(index));
                ui.set_override_model(model.as_str().into());
                ui.set_codex_session("".into());
                self.pending_submission = None;
                self.update_dispatch_options(ui, None);
                return;
            }
            Action::LoadRequestModels => {
                self.request_model_catalogs = true;
                self.load_model_catalog(ui, false);
                return;
            }
            Action::Submit => {
                let Some(submission) = self.submission(ui) else {
                    return;
                };
                // Save the id before a request can reach the center and lose its reply.
                if let Some(location) = self.draft_location()
                    && let Some(revision) = self.drafts.mark_attempt(
                        &location,
                        Attempt {
                            id: submission.id.clone(),
                            retry_key: submission.draft.retry_key(),
                        },
                    )
                {
                    self.submit_after_draft = Some((revision, Box::new(submission)));
                    ui.set_busy(true);
                    notice(ui, "正在提交任务…", false);
                    return;
                }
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
                let Some(command) = self.material_download(id) else {
                    return;
                };
                command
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
            Action::DownloadAttachment => {
                let Some(job) = self.state.jobs.iter().find(|job| job.id == id) else {
                    return;
                };
                let Some(name) = &job.filename else { return };
                Command::Download {
                    path: vec![
                        "api".into(),
                        "jobs".into(),
                        id.to_owned(),
                        "attachment".into(),
                    ],
                    name: name.clone(),
                }
            }
            Action::SaveModels => {
                let provider = setting_provider(ui.get_default_provider());
                let model = selected_model(ui, provider).trim().to_owned();
                if (model.is_empty() && provider != "codex") || model.chars().count() > 120 {
                    notice(ui, "请选择型号或填写 120 个字符以内的模型 ID。", true);
                    return;
                }
                Command::SaveModels {
                    provider,
                    model,
                    legacy: (!self.state.supports("model_catalog"))
                        .then(|| self.state.models.clone()),
                }
            }
            Action::ChooseDefaultProvider => {
                ui.set_default_provider(arg);
                ui.set_model_key("".into());
                ui.set_custom_model(false);
                self.render_connection(ui);
                self.load_model_catalog(ui, false);
                return;
            }
            Action::ChooseDefaultModel => {
                let provider = setting_provider(ui.get_default_provider());
                let choices = self.setting_models(provider);
                let model = selected(&choices, arg);
                ui.set_custom_model(model.is_none());
                if let Some(model) = model {
                    set_selected_model(ui, provider, model);
                }
                self.render_connection(ui);
                return;
            }
            Action::RefreshModels => {
                self.load_model_catalog(ui, arg == 0);
                return;
            }
            Action::SaveModelKey | Action::ClearModelKey => {
                let Some(change) = self.model_connection_change(ui, action) else {
                    return;
                };
                Command::ChangeModelConnection {
                    provider: setting_provider(ui.get_default_provider()),
                    change,
                }
            }
            Action::MaterialHistory => {
                ui.set_focused_version_sha("".into());
                ui.set_focused_version_revision("".into());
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
            Action::OpenMaterialReference | Action::OpenOutput => {
                if let Some(job) = self.state.jobs.iter().find(|job| job.id == id)
                    && let Some(project) = &job.project
                    && let Some(source) = selected(
                        if action == Action::OpenOutput {
                            &job.outputs
                        } else {
                            &job.sources
                        },
                        arg,
                    )
                {
                    let (project, material, sha, revision) = (
                        project.clone(),
                        source.id.clone(),
                        source.sha.clone(),
                        source.revision,
                    );
                    self.open_material(ui, project, material, sha, revision);
                }
                return;
            }
            Action::OpenCitation => {
                if let Some(job) = self.state.jobs.iter().find(|job| job.id == id)
                    && let Some(source) = selected(&job.references, arg)
                {
                    let origin = Origin {
                        kind: source.kind.clone(),
                        id: source.id.clone(),
                        project: source.project.clone().unwrap_or_default(),
                        conversation: source.conversation.clone().unwrap_or_default(),
                        sha: source.sha.clone().unwrap_or_default(),
                        revision: source.revision,
                        archived: false,
                    };
                    self.open_origin(ui, origin);
                }
                return;
            }
            Action::OpenLeadMaterial => {
                let Some(lead) = self
                    .state
                    .notices
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|lead| lead.id == id)
                else {
                    return;
                };
                let Some(material) = &lead.material else {
                    return;
                };
                if self.state.supports("material_history") {
                    self.open_material(
                        ui,
                        lead.project.clone(),
                        material.clone(),
                        lead.sha.clone(),
                        None,
                    );
                    return;
                }
                let Some(command) = self.material_download(material) else {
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
            Action::ProjectTimeline => {
                ui.set_focused_timeline_event("".into());
                self.first_timeline_page(None)
            }
            Action::MoreProjectTimeline => {
                let Some(offset) = self.timeline_next_offset else {
                    return;
                };
                Command::ProjectTimeline {
                    project: self.project.clone(),
                    before: self.timeline_before,
                    offset,
                    focus: None,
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
                if arg == 2 && self.state.conversation_project(id).is_some() {
                    self.open_chat(ui, None, id);
                    ui.set_assign_choice(0);
                    ui.set_pane(Pane::Assign);
                    return;
                }
                if self.conversation.is_empty() {
                    return;
                }
                let project = match arg {
                    0 => {
                        let Some(target) = selected(&self.state.projects, ui.get_assign_choice())
                        else {
                            return;
                        };
                        Some(target.id.clone())
                    }
                    1 if self.state.supports("conversation_move") => None,
                    _ => return,
                };
                Command::AssignConversation {
                    id: self.conversation.clone(),
                    project,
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
        let attachment = nonempty(attachment.as_str());
        let prompt = ui.get_draft().trim().to_owned();
        let prompt = if prompt.is_empty() {
            attachment
                .as_ref()
                .map_or(prompt, |name| format!("请概括附件「{name}」的主要内容。"))
        } else {
            prompt
        };
        if prompt.is_empty() || prompt.chars().count() > 12_000 {
            notice(ui, "问题需包含 1 到 12000 个字符。", true);
            return None;
        }
        let target = self.target_id(ui).unwrap_or("auto").to_owned();
        let provider = composer_provider(ui.get_provider_choice());
        let model = ui.get_override_model().trim().to_owned();
        if model.chars().count() > 120 {
            notice(ui, "模型 ID 长度不能超过 120 个字符。", true);
            return None;
        }
        let codex_session = ui.get_codex_session();
        let use_codex =
            provider == "codex" || (provider.is_empty() && self.state.default == "codex");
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
            attachment,
            manage_files: ui.get_manage_files() && ui.get_allow_manage(),
            codex_session,
            research: None,
            references: self
                .draft_references
                .iter()
                .map(|reference| reference.input.clone())
                .collect(),
        };
        Some(self.pending(draft))
    }

    fn pending(&mut self, draft: Draft) -> Submission {
        let submission = match self.pending_submission.take() {
            Some(pending) if pending.draft == draft => pending,
            _ => {
                let id = self
                    .draft_location()
                    .and_then(|location| {
                        self.drafts
                            .retry_id(&location, &draft.retry_key()?)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                Submission { id, draft }
            }
        };
        self.pending_submission = Some(submission.clone());
        submission
    }

    fn target_id(&self, ui: &MainWindow) -> Option<&str> {
        selected(&self.targets, ui.get_target_choice().checked_sub(1)?).map(String::as_str)
    }

    fn update_dispatch_options(&mut self, ui: &MainWindow, preserve: Option<&str>) {
        let selected_provider = composer_provider(ui.get_provider_choice());
        let capability = if selected_provider.is_empty() {
            &self.state.default
        } else {
            selected_provider
        };
        let has_attachment = !ui.get_attachment().is_empty();
        self.targets = self
            .state
            .devices
            .iter()
            .filter(|device| {
                has_attachment
                    || self.state.connections.is_none() && capability != "codex"
                    || device.supports(capability)
            })
            .map(|device| device.id.clone())
            .collect();
        ui.set_target_labels(device_options(&self.state, &self.targets));
        self.render_request_models(ui);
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
    ) -> Option<ModelConnectionChange> {
        let provider = setting_provider(ui.get_default_provider());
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
            _ => None,
        }
    }

    fn provider_models(&self, provider: &str) -> Vec<String> {
        let mut ids = self
            .model_catalogs
            .get(provider)
            .and_then(Option::as_ref)
            .map_or_else(Vec::new, |catalog| catalog.ids.clone());
        let saved = self.state.models.get(provider);
        if (!saved.is_empty() || provider == "codex") && !ids.iter().any(|id| id == saved) {
            ids.insert(0, saved.to_owned());
        }
        ids
    }

    fn request_models(&self, ui: &MainWindow) -> Vec<(&'static str, String)> {
        let mut choices = vec![("", String::new())];
        for provider in PROVIDERS {
            if provider != "codex" || self.state.has_codex() {
                choices.extend(
                    self.provider_models(provider)
                        .into_iter()
                        .map(|id| (provider, id)),
                );
            }
        }
        let current = composer_provider(ui.get_provider_choice());
        let model = ui.get_override_model();
        if !current.is_empty()
            && !choices
                .iter()
                .any(|(provider, id)| *provider == current && id == model.as_str())
        {
            choices.push((current, model.as_str().to_owned()));
        }
        choices
    }

    fn render_request_models(&self, ui: &MainWindow) {
        let choices = self.request_models(ui);
        let provider = composer_provider(ui.get_provider_choice());
        let override_model = ui.get_override_model();
        let selected = choices
            .iter()
            .position(|(value, model)| *value == provider && model == override_model.as_str());
        let default_model = self.state.models.get(&self.state.default);
        ui.set_request_model_labels(rows(
            choices
                .into_iter()
                .map(|(provider, id)| {
                    if provider.is_empty() && default_model.is_empty() {
                        "使用默认模型".into()
                    } else if provider.is_empty() {
                        format!("默认 · {}", model_name(&self.state.default, default_model)).into()
                    } else {
                        let name = provider_name(provider);
                        let model = if id.is_empty() {
                            "执行端默认型号"
                        } else {
                            model_name(provider, &id)
                        };
                        format!("{name} · {model}").into()
                    }
                })
                .collect(),
        ));
        ui.set_request_model_choice(selected.unwrap_or(0) as i32);
        let connection = if provider.is_empty() {
            self.state.default.as_str()
        } else {
            provider
        };
        let needs_key = self
            .state
            .connections
            .as_ref()
            .and_then(|connections| connections.get(connection))
            .is_some_and(|model| !model.configured)
            && !self
                .state
                .devices
                .iter()
                .any(|device| device.supports(connection));
        let status = if matches!(self.active, Some(Flight::ModelCatalog(_))) {
            "正在更新可选型号…".into()
        } else if needs_key {
            format!(
                "请在模型连接中保存 {} 的 API 密钥。",
                provider_name(connection)
            )
        } else {
            String::new()
        };
        ui.set_request_model_status(status.into());
    }

    fn setting_models(&self, provider: &str) -> Vec<String> {
        let mut ids = self.provider_models(provider);
        if provider == "codex" && !ids.iter().any(String::is_empty) {
            ids.insert(0, String::new());
        }
        ids
    }

    fn render_connection(&self, ui: &MainWindow) {
        if ui.get_default_provider() == 2 && !self.state.has_codex() {
            ui.set_default_provider(0);
            ui.set_custom_model(false);
        }
        let provider = setting_provider(ui.get_default_provider());
        render_model_connection(ui, &self.state, provider);
        let ids = self.setting_models(provider);
        let value = selected_model(ui, provider);
        let choice = ids.iter().position(|id| id == value.as_str());
        let custom = ui.get_custom_model() || choice.is_none();
        ui.set_default_model_labels(rows(
            ids.iter()
                .map(|id| {
                    let name = model_name(provider, id);
                    if id.is_empty() {
                        "执行端默认型号".into()
                    } else if id == name {
                        name.into()
                    } else {
                        format!("{name} · {id}").into()
                    }
                })
                .chain(["自定义型号".into()])
                .collect(),
        ));
        ui.set_custom_model(custom);
        ui.set_default_model_choice(if custom {
            ids.len()
        } else {
            choice.unwrap_or(0)
        } as i32);
        ui.set_model_catalog_available(provider != "codex" && self.state.supports("model_catalog"));
        let status = match self.model_catalogs.get(provider) {
            Some(Some(catalog)) => match catalog.source.as_str() {
                "provider" => "已从服务商读取型号。",
                "official" => "型号来自官方文档。保存密钥后可以读取实时列表。",
                "fallback" => "暂时无法读取服务商列表，已显示官方文档型号。",
                _ => "",
            },
            Some(None) if self.active == Some(Flight::ModelCatalog(provider)) || ui.get_busy() => {
                "正在更新型号…"
            }
            Some(None) => "未能更新型号，可重试或继续使用当前型号。",
            None => "",
        };
        ui.set_model_catalog_status(status.into());
    }

    fn load_model_catalog(&mut self, ui: &MainWindow, retry: bool) {
        if !ui.get_connected() || !self.state.supports("model_catalog") {
            return;
        }
        let in_settings = ui.get_settings_open() && ui.get_settings_tab() == SettingsTab::Models;
        let settings_provider = in_settings
            .then(|| setting_provider(ui.get_default_provider()))
            .filter(|provider| *provider != "codex");
        let provider = if retry {
            settings_provider.filter(|provider| self.active != Some(Flight::ModelCatalog(provider)))
        } else if self.active.is_some() {
            None
        } else {
            settings_provider
                .filter(|provider| !self.model_catalogs.contains_key(provider))
                .or_else(|| {
                    PROVIDERS.into_iter().find(|provider| {
                        self.request_model_catalogs
                            && *provider != "codex"
                            && !self.model_catalogs.contains_key(provider)
                    })
                })
        };
        let Some(provider) = provider else { return };
        self.model_catalogs.entry(provider).or_insert(None);
        let flight = if retry {
            Flight::User
        } else {
            Flight::ModelCatalog(provider)
        };
        self.dispatch(ui, Command::ReadModels(provider), flight);
        self.render_connection(ui);
        self.render_request_models(ui);
    }

    fn material_download(&self, id: &str) -> Option<Command> {
        let file = self.state.materials.iter().find(|material| {
            material.id == id && material.project == self.project && material.status == "active"
        })?;
        Some(Command::Download {
            path: vec![
                "api".into(),
                "projects".into(),
                self.project.clone(),
                "materials".into(),
                id.to_owned(),
            ],
            name: file.name.clone(),
        })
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
                revision: source.revision,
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
            attachment: None,
            manage_files: false,
            codex_session: None,
            research: Some(ResearchOrder {
                operation: operation.capability,
                input,
            }),
            references: Vec::new(),
        }))
    }

    fn open_chat(&mut self, ui: &MainWindow, project: Option<String>, conversation: &str) {
        let project = self
            .state
            .conversation_project(conversation)
            .map(str::to_owned)
            .or(project)
            .unwrap_or_else(|| self.project.clone());
        if self.project != project || self.conversation != conversation {
            self.project = project;
            self.conversation = conversation.to_owned();
            self.reset_composer(ui);
            self.reveal_draft(ui);
        }
        ui.set_follow_latest(true);
        ui.set_nav_open(false);
        ui.set_pane(Pane::Conversation);
        ui.set_trash_open(false);
        ui.set_archived_open(false);
        ui.set_watch_phrase("".into());
        ui.set_focused_notice("".into());
        ui.set_focused_job("".into());
        ui.set_focused_version_sha("".into());
        ui.set_focused_version_revision("".into());
        ui.set_focused_timeline_event("".into());
        ui.set_timeline_note_open(false);
        ui.set_timeline_note_title("".into());
        ui.set_timeline_note_detail("".into());
        self.material_history = None;
        render(ui, &self.state, &self.project, &self.conversation);
        notice(ui, "", false);
    }

    fn follow_moved_conversation(&mut self, ui: &MainWindow) {
        let Some(project) = self
            .state
            .conversation_project(&self.conversation)
            .filter(|project| *project != self.project)
            .map(str::to_owned)
        else {
            return;
        };
        let conversation = self.conversation.clone();
        if let Some(from) = self.draft_location() {
            let to = Location {
                scope: from.scope.clone(),
                project: project.clone(),
                conversation: conversation.clone(),
            };
            self.drafts.move_to(from, to);
        }
        self.open_chat(ui, Some(project), &conversation);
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
        let origin = Origin {
            kind: hit.kind.clone(),
            id: hit.material.clone().unwrap_or_else(|| id.to_owned()),
            project: hit.project.clone().unwrap_or_default(),
            conversation: hit.conversation.clone().unwrap_or_default(),
            sha: hit.sha.clone().unwrap_or_default(),
            revision: hit.revision,
            archived: hit.archived,
        };
        self.open_origin(ui, origin);
    }

    fn open_origin(&mut self, ui: &MainWindow, origin: Origin) {
        let Origin {
            kind,
            id,
            project,
            conversation,
            sha,
            revision,
            archived,
        } = origin;
        match kind.as_str() {
            "chat" | "artifact" if self.open_job(ui, &id) => return,
            "material" => {
                self.open_material(ui, project, id, sha, revision);
                return;
            }
            _ => {}
        }
        ui.set_history_archived(matches!(kind.as_str(), "chat" | "artifact") && archived);
        self.open_chat(ui, Some(project), &conversation);
        match kind.as_str() {
            "notice" => {
                let archived = self
                    .state
                    .notices
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|notice| notice.id == id)
                    .map_or(archived, |notice| notice.archived);
                ui.set_archived_open(archived);
                ui.set_focused_notice(id.into());
                ui.set_pane(Pane::Leads);
                render_leads(ui, &self.state, &self.project);
            }
            "decision" => {
                ui.set_focused_timeline_event(id.as_str().into());
                self.dispatch(ui, self.first_timeline_page(Some(id)), Flight::User);
            }
            _ => {}
        }
    }

    fn open_material(
        &mut self,
        ui: &MainWindow,
        project: String,
        material: String,
        sha: String,
        revision: Option<u64>,
    ) {
        if self.project != project {
            ui.set_history_archived(false);
            self.open_chat(ui, Some(project.to_owned()), "");
        }
        ui.set_pane(Pane::Materials);
        if self.state.supports("material_history") {
            ui.set_focused_version_sha(sha.into());
            ui.set_focused_version_revision(
                revision
                    .map_or_else(String::new, |number| number.to_string())
                    .into(),
            );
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

    fn open_job(&mut self, ui: &MainWindow, id: &str) -> bool {
        let Some(job) = self.state.jobs.iter().find(|job| job.id == id) else {
            return false;
        };
        let conversation = job.conversation.clone();
        let project = job.project.clone().unwrap_or_default();
        ui.set_history_archived(job.archived);
        self.open_chat(ui, Some(project), &conversation);
        ui.set_focused_job(id.into());
        ui.set_follow_latest(false);
        ui.set_conversation_offset(0.);
        render(ui, &self.state, &self.project, &self.conversation);
        true
    }

    fn first_timeline_page(&self, focus: Option<String>) -> Command {
        Command::ProjectTimeline {
            project: self.project.clone(),
            before: None,
            offset: 0,
            focus,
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
        if self.state.supports("structured_references") {
            let input = ReferenceInput {
                kind: kind.to_owned(),
                id: id.to_owned(),
                revision: hit.revision,
                excerpt: excerpt.to_owned(),
            };
            if self
                .draft_references
                .iter()
                .any(|reference| reference.input == input)
            {
                ui.set_pane(Pane::Conversation);
                return;
            }
            if self.draft_references.len() >= MAX_REFERENCES {
                notice(ui, "每次最多随任务发送 8 条引用。", true);
                return;
            }
            self.draft_references.push(DraftReference {
                input,
                title: hit.title.clone(),
            });
            self.pending_submission = None;
            self.render_draft_references(ui);
            ui.set_pane(Pane::Conversation);
            notice(ui, "引用已添加，提交时会一并发送。", false);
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
        ui.set_draft(combined.as_str().into());
        self.edit_draft(ui, &combined);
        ui.set_pane(Pane::Conversation);
        notice(ui, "引用已放入当前对话输入框。", false);
    }

    fn render_draft_references(&self, ui: &MainWindow) {
        ui.set_draft_references(rows(
            self.draft_references
                .iter()
                .map(|reference| reference.title.as_str().into())
                .collect(),
        ));
    }

    fn reset_composer(&mut self, ui: &MainWindow) {
        self.pending_submission = None;
        self.draft_references.clear();
        self.render_draft_references(ui);
        ui.set_draft("".into());
        ui.set_attachment("".into());
        ui.set_override_model("".into());
        ui.set_codex_session("".into());
        ui.set_target_choice(0);
        ui.set_provider_choice(0);
        ui.set_manage_files(false);
        self.update_dispatch_options(ui, None);
    }

    fn resume_submission(&mut self, ui: &MainWindow) {
        if self
            .submit_after_draft
            .as_ref()
            .is_some_and(|(revision, _)| !self.drafts.awaiting(*revision))
            && let Some((_, submission)) = self.submit_after_draft.take()
        {
            self.dispatch(ui, Command::Submit(submission), Flight::User);
        }
    }

    fn dispatch(&mut self, ui: &MainWindow, mut command: Command, flight: Flight) {
        if !matches!(flight, Flight::Poll | Flight::ModelCatalog(_)) {
            ui.set_busy(true);
            let label = match &command {
                Command::Connect(_) | Command::Restore { .. } => "正在检查中心连接…",
                Command::Refresh(_) => "正在同步…",
                Command::Submit(_) => "正在提交任务…",
                Command::Upload { .. } => "请选择要上传的资料。",
                Command::PickAttachment => "请选择要添加的附件。",
                Command::Download { .. } | Command::DownloadReference { .. } => "正在准备文件…",
                Command::PreviewPage { .. } => "正在读取页图…",
                Command::Search { .. } => "正在搜索…",
                Command::ReadModels(_) => "正在更新型号…",
                _ => "正在处理…",
            };
            notice(ui, label, false);
        }
        if self.active.is_some() {
            self.deferred = Some((command, flight));
            return;
        }
        if let Command::Refresh(cursor) = &mut command {
            *cursor = self.cursor.clone();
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
        ui.set_busy(self.submit_after_draft.is_some());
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
                if let Some((mut state, scope)) = snapshot {
                    self.drafts
                        .acknowledge(&scope, |id| state.jobs.iter().any(|job| job.id == id));
                    if self.draft_scope.as_deref() != Some(scope.as_str()) || !ui.get_connected() {
                        self.model_catalogs.clear();
                        self.request_model_catalogs = false;
                        let draft = self.drafts.most_recent(&scope, |location| {
                            (location.project.is_empty()
                                || state.projects.iter().any(|p| p.id == location.project))
                                && (location.conversation.is_empty()
                                    || state.conversation_project(&location.conversation).is_some())
                        });
                        let latest = state.jobs.iter().find(|job| !job.archived);
                        (self.project, self.conversation) = match draft {
                            Some(location) => (location.project, location.conversation),
                            None => (
                                latest
                                    .and_then(|job| state.conversation_project(&job.conversation))
                                    .unwrap_or_default()
                                    .to_owned(),
                                latest.map_or_else(String::new, |job| job.conversation.clone()),
                            ),
                        };
                        self.draft_scope = Some(scope);
                        self.reset_composer(ui);
                        self.reveal_draft(ui);
                        self.clear_search(ui);
                        ui.set_pane(Pane::Conversation);
                        ui.set_trash_open(false);
                        ui.set_nav_open(false);
                        ui.set_history_archived(
                            state
                                .jobs
                                .iter()
                                .any(|job| job.conversation == self.conversation && job.archived),
                        );
                        ui.set_follow_latest(true);
                        self.submitted_job = None;
                    } else if !ui.get_attachment().is_empty() {
                        // Re-authentication discards the worker's open file handle.
                        ui.set_attachment("".into());
                        self.pending_submission = None;
                    }
                    ui.set_connected(true);
                    ui.set_reconnecting(false);
                    ui.set_settings_open(false);
                    ui.set_connection_label("中心已连接".into());
                    self.set_models(ui, &state.default, &state.models, true);
                    self.cursor = state
                        .cursor
                        .take()
                        .filter(|_| state.supports("state_cursor"));
                    self.state = state;
                    self.follow_moved_conversation(ui);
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
            Ok(Event::Snapshot(update)) => {
                ui.set_reconnecting(false);
                ui.set_connection_label("中心已连接".into());
                if self.apply_state(ui, update) {
                    self.follow_moved_conversation(ui);
                    let target = self.target_id(ui).map(str::to_owned);
                    self.report_submitted_job(ui);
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
                let target = self.target_id(ui).map(str::to_owned);
                ui.set_attachment(name.into());
                self.pending_submission = None;
                self.update_dispatch_options(ui, target.as_deref());
                notice(ui, "", false);
            }
            Ok(Event::Submitted { id, conversation }) => {
                let composer = self
                    .pending_submission
                    .take()
                    .is_some_and(|item| item.draft.research.is_none());
                if composer && let Some(location) = self.draft_location() {
                    self.drafts.edit(location, "");
                    self.drafts.flush();
                }
                if composer || self.conversation != conversation {
                    self.conversation = conversation;
                    self.reset_composer(ui);
                    self.reveal_draft(ui);
                }
                if !ui.get_focused_job().is_empty() {
                    ui.set_focused_job("".into());
                    ui.set_follow_latest(true);
                }
                ui.set_selected_thread(self.conversation.as_str().into());
                ui.set_pane(Pane::Conversation);
                self.submitted_job = Some(id);
                notice(ui, "任务已提交。稍后可回到此对话查看结果。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::CreatedProject(id)) => {
                self.pending_project = None;
                ui.set_history_archived(false);
                self.open_chat(ui, Some(id), "");
                notice(ui, "项目已创建。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::CreatedWatch) => {
                ui.set_watch_phrase("".into());
                notice(ui, "已添加关注。", false);
                self.next_poll = Instant::now();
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
                    ui.set_focused_timeline_event("".into());
                    self.dispatch(ui, self.first_timeline_page(None), Flight::User);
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
                self.submitted_job = Some(id);
                notice(ui, "已提交重跑。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::AssignedConversation { id, project }) => {
                if let Some(thread) = self
                    .state
                    .conversations
                    .as_mut()
                    .and_then(|threads| threads.iter_mut().find(|thread| thread.id == id))
                {
                    thread.project = nonempty(&project);
                }
                self.follow_moved_conversation(ui);
                ui.set_pane(Pane::Conversation);
                render(ui, &self.state, &self.project, &self.conversation);
                notice(
                    ui,
                    if project.is_empty() {
                        "已移回独立对话。"
                    } else {
                        "已移入项目。"
                    },
                    false,
                );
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
            }
            Ok(Event::ModelCatalog { provider, catalog }) => {
                self.model_catalogs.insert(provider, Some(catalog));
                self.render_connection(ui);
                self.render_request_models(ui);
                if flight == Flight::User {
                    notice(ui, "", false);
                }
            }
            Ok(Event::ModelConnectionChanged { provider, message }) => {
                self.model_catalogs.remove(provider);
                self.render_connection(ui);
                self.render_request_models(ui);
                notice(ui, message, false);
                self.next_poll = Instant::now();
            }
            Ok(Event::Downloaded) => notice(ui, "文件已保存。", false),
            Ok(Event::Cancelled) => notice(ui, "", false),
            Err(error) => {
                if error.unauthorized() && flight != Flight::Connect {
                    self.disconnect(ui);
                    notice(ui, &error.message, true);
                    self.deferred = None;
                } else if matches!(flight, Flight::ModelCatalog(_)) {
                    self.render_connection(ui);
                    self.render_request_models(ui);
                } else if flight == Flight::Poll {
                    ui.set_connection_label("暂无法同步".into());
                    ui.set_reconnecting(true);
                } else {
                    notice(ui, &error.message, true);
                }
            }
        }
        if let Some((command, flight)) = self.deferred.take() {
            self.dispatch(ui, command, flight);
        } else if Instant::now() < self.next_poll {
            self.load_model_catalog(ui, false);
        }
    }

    fn apply_state(&mut self, ui: &MainWindow, update: StateUpdate) -> bool {
        match update {
            StateUpdate::Full(mut state) => {
                self.cursor = state
                    .cursor
                    .take()
                    .filter(|_| state.supports("state_cursor"));
                if state == self.state {
                    return false;
                }
                if state.default != self.state.default || state.models != self.state.models {
                    self.set_models(ui, &state.default, &state.models, false);
                }
                self.state = state;
                true
            }
            StateUpdate::Delta { cursor, patch } => {
                if self.cursor.is_none() {
                    self.next_poll = Instant::now();
                    return false;
                }
                if patch.default.is_some() || patch.models.is_some() {
                    self.set_models(
                        ui,
                        patch.default.as_deref().unwrap_or(&self.state.default),
                        patch.models.as_ref().unwrap_or(&self.state.models),
                        false,
                    );
                }
                let changed = patch.apply(&mut self.state);
                self.cursor = self.state.supports("state_cursor").then_some(cursor);
                changed
            }
        }
    }

    fn report_submitted_job(&mut self, ui: &MainWindow) {
        let Some(id) = &self.submitted_job else {
            return;
        };
        let Some(job) = self.state.jobs.iter().find(|job| &job.id == id) else {
            return;
        };
        let (message, alert) = match job.status.as_str() {
            "done" => ("任务已完成。", false),
            "error" => ("任务执行失败。请查看任务记录。", true),
            "uncertain" => ("执行端失联，结果待确认。", true),
            _ => return,
        };
        self.submitted_job = None;
        if job.conversation == self.conversation
            && self.deferred.is_none()
            && !ui.get_settings_open()
        {
            notice(ui, message, alert);
        }
    }

    fn set_models(&self, ui: &MainWindow, provider: &str, models: &Models, force: bool) {
        let preserve_edits =
            !force && ui.get_settings_open() && ui.get_settings_tab() == SettingsTab::Models;
        let provider_index = |provider: &str| {
            PROVIDERS
                .iter()
                .position(|value| *value == provider)
                .unwrap_or(0) as i32
        };
        if !preserve_edits || ui.get_default_provider() == provider_index(&self.state.default) {
            let index = provider_index(provider);
            if ui.get_default_provider() != index || force {
                ui.set_model_key("".into());
                ui.set_custom_model(false);
            }
            ui.set_default_provider(index);
        }
        if !preserve_edits || ui.get_default_deepseek() == self.state.models.deepseek.as_str() {
            ui.set_default_deepseek(models.deepseek.as_str().into());
        }
        if !preserve_edits || ui.get_default_minimax() == self.state.models.minimax.as_str() {
            ui.set_default_minimax(models.minimax.as_str().into());
        }
        if !preserve_edits || ui.get_default_codex() == self.state.models.codex.as_str() {
            ui.set_default_codex(models.codex.as_str().into());
        }
    }

    fn disconnect(&mut self, ui: &MainWindow) {
        self.state = State::default();
        self.model_catalogs.clear();
        self.request_model_catalogs = false;
        self.cursor = None;
        self.project.clear();
        self.conversation.clear();
        self.submitted_job = None;
        self.pending_project = None;
        self.material_history = None;
        self.project_events.clear();
        self.pending_timeline = None;
        self.draft_scope = None;
        self.submit_after_draft = None;
        ui.set_busy(false);
        self.reset_composer(ui);
        self.render_draft_status(ui);
        self.clear_search(ui);
        ui.set_connected(false);
        ui.set_reconnecting(false);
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
        ui.set_search_in_project(false);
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

fn model_name<'a>(provider: &str, id: &'a str) -> &'a str {
    match (provider, id) {
        ("deepseek", "deepseek-flash") => "V4.1 Flash",
        ("deepseek", "deepseek-v4-pro") => "V4 Pro",
        ("deepseek", "deepseek-v4-flash") => "V4 Flash（旧别名）",
        ("deepseek", "deepseek-v4-flash-vision-exp") => "V4 Flash Vision（旧别名）",
        _ => id,
    }
}

fn selected_model(ui: &MainWindow, provider: &str) -> slint::SharedString {
    match provider {
        "minimax" => ui.get_default_minimax(),
        "codex" => ui.get_default_codex(),
        _ => ui.get_default_deepseek(),
    }
}

fn set_selected_model(ui: &MainWindow, provider: &str, model: &str) {
    match provider {
        "minimax" => ui.set_default_minimax(model.into()),
        "codex" => ui.set_default_codex(model.into()),
        _ => ui.set_default_deepseek(model.into()),
    }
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
