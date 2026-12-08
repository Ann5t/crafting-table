use crate::api::{
    CloudCodex, Error, MaterialHistory, ModelCatalog, Models, ProjectEvent, ReferenceInput,
    SearchHit, Source, State, StateUpdate, connection_code,
};
use crate::drafts::{Attempt, ComposerDraft, DraftReference, Drafts, Location};
use crate::media::{self, Gallery, MediaItem};
use crate::model_providers::{self, COMPATIBLE_API, PROVIDERS, Route};
use crate::replies::Replies;
use crate::view::{
    device_options, effort_name, model_name, page_name, provider_name, render,
    render_external_sources, render_history, render_materials, render_model_connection,
    render_search, render_timeline, rows, safe_source_url,
};
use crate::worker::{
    AttachmentInput, Command, Draft, DraftAttachment, Event, ExternalSourceChange,
    ModelConnectionChange, ResearchOrder, SearchQuery, Submission, Worker,
};
use crate::{
    Action, ConversationTransfer, FileDrop, MainWindow, ModelGroup, NameDialog, Pane, Platform,
    Settings, SettingsTab,
};
use slint::{ComponentHandle, DataTransfer, Image, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

const SYNC_INTERVAL: Duration = Duration::from_secs(5);
const MAX_REFERENCES: usize = 8;

struct DraggedConversation {
    id: SharedString,
    project: SharedString,
}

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
    CloudCodex,
    Preview(u64),
    Thumbnail,
}

struct Session {
    send: mpsc::SyncSender<Command>,
    platform: Arc<dyn Platform>,
    local_client: Option<String>,
    last_assistant_alert: Option<String>,
    active: Option<Flight>,
    deferred: Option<(Command, Flight)>,
    next_poll: Instant,
    replies: Replies,
    replies_refresh: bool,
    state: State,
    drafts: Drafts,
    draft_scope: Option<String>,
    cursor: Option<String>,
    project: String,
    conversation: String,
    pending_submission: Option<Submission>,
    submit_after_draft: Option<(u64, Box<Submission>)>,
    submitted_job: Option<String>,
    attachment: Option<DraftAttachment>,
    draft_references: Vec<DraftReference>,
    pending_project: Option<(String, String)>,
    last_url: String,
    search_query: Option<SearchQuery>,
    search_hits: Vec<SearchHit>,
    search_offset: Option<u64>,
    targets: Vec<String>,
    model_catalogs: BTreeMap<&'static str, Option<ModelCatalog>>,
    cloud_codex: CloudCodex,
    next_cloud_poll: Instant,
    request_model_catalogs: bool,
    material_history: Option<(String, MaterialHistory)>,
    research_targets: Vec<String>,
    research_files: Vec<ResearchFile>,
    historic_research_file: Option<ResearchFile>,
    project_events: Vec<ProjectEvent>,
    timeline_before: Option<f64>,
    timeline_next_offset: Option<u32>,
    pending_timeline: Option<TimelineDraft>,
    gallery: Option<Gallery>,
    preview_version: u64,
    pending_thumbnail: Option<MediaItem>,
    pending_drop: Option<(i64, Location)>,
}

pub(crate) fn run(platform: Arc<dyn Platform>) -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    ui.set_assistant_notification_control(cfg!(target_os = "android"));
    ui.set_codex_local_login(platform.supports_local_codex());
    if ui.get_codex_local_login() {
        ui.set_codex_status_text("检查本机的 ChatGPT 登录状态。".into());
    }
    #[cfg(target_os = "android")]
    {
        ui.set_platform_font_family("Noto Sans CJK SC".into());
        ui.set_use_window_insets(true);
        ui.global::<crate::Theme>().set_mobile(true);
        let preview_platform = Arc::clone(&platform);
        let weak = ui.as_weak();
        let dismiss: crate::PreviewBackHandler = Arc::new(move || {
            let _ = weak.upgrade_in_event_loop(|ui| ui.set_preview_open(false));
        });
        ui.on_preview_visibility_changed(move |open| {
            preview_platform.set_preview_back_handler(open.then(|| Arc::clone(&dismiss)));
        });
    }
    let (send, commands) = mpsc::sync_channel(1);
    let (report, events) = mpsc::sync_channel(1);
    let (progress, updates) = mpsc::sync_channel(1);
    let (drop_events, dropped) = mpsc::sync_channel(8);
    let wake_ui = {
        let weak = ui.as_weak();
        move || {
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_background_ready());
        }
    };
    let drafts = Drafts::start(platform.clone(), wake_ui.clone())
        .map_err(|error| slint::PlatformError::OtherError(Box::new(error)))?;
    let replies = Replies::new(wake_ui.clone());
    platform.set_file_drop_handler(Arc::new({
        let wake_ui = wake_ui.clone();
        move |event| {
            if drop_events.try_send(event).is_ok() {
                wake_ui();
            }
        }
    }));
    let codex_platform = platform.clone();
    let session_platform = platform.clone();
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
        platform: session_platform,
        local_client: None,
        last_assistant_alert: None,
        active: None,
        deferred: None,
        next_poll: Instant::now(),
        replies,
        replies_refresh: false,
        state: State::default(),
        drafts,
        draft_scope: None,
        cursor: None,
        project: String::new(),
        conversation: String::new(),
        pending_submission: None,
        submit_after_draft: None,
        submitted_job: None,
        attachment: None,
        draft_references: Vec::new(),
        pending_project: None,
        last_url: String::new(),
        search_query: None,
        search_hits: Vec::new(),
        search_offset: None,
        targets: Vec::new(),
        model_catalogs: BTreeMap::new(),
        cloud_codex: CloudCodex::default(),
        next_cloud_poll: Instant::now(),
        request_model_catalogs: false,
        material_history: None,
        research_targets: Vec::new(),
        research_files: Vec::new(),
        historic_research_file: None,
        project_events: Vec::new(),
        timeline_before: None,
        timeline_next_offset: None,
        pending_timeline: None,
        gallery: None,
        preview_version: 0,
        pending_thumbnail: None,
        pending_drop: None,
    }));

    let timer = Rc::new(Timer::default());
    let transfer = ui.global::<ConversationTransfer>();
    transfer.on_start(|id, project| {
        let mut data = DataTransfer::default();
        data.set_user_data(Rc::new(DraggedConversation { id, project }));
        data
    });
    transfer.on_for_project(|data, project| {
        data.user_data()
            .and_then(|value| value.downcast::<DraggedConversation>().ok())
            .filter(|drag| drag.project != project)
            .map_or_else(SharedString::default, |drag| drag.id.clone())
    });
    #[cfg(not(target_os = "android"))]
    watch_desktop_events(&ui, session.clone(), timer.clone());
    ui.on_open_message_link({
        let weak = ui.as_weak();
        let platform = codex_platform.clone();
        move |url| {
            if let (Some(ui), Some(url)) = (weak.upgrade(), safe_source_url(url.as_str())) {
                if cfg!(target_os = "android") {
                    if let Err(error) = platform.open_browser(url) {
                        notice(&ui, &error, true);
                    }
                } else {
                    ui.invoke_show_web_source(url.into());
                }
            }
        }
    });
    let weak = ui.as_weak();
    let owner = session.clone();
    let deadline = timer.clone();
    ui.on_action(move |action, id, arg| {
        if let Some(ui) = weak.upgrade() {
            if action == Action::OpenCitation
                && let Some(url) = owner
                    .borrow()
                    .state
                    .jobs
                    .iter()
                    .find(|job| job.id == id.as_str())
                    .and_then(|job| selected(&job.references, arg))
                    .and_then(|source| source.url.as_deref())
                    .filter(|url| url.starts_with("https://"))
                    .and_then(safe_source_url)
            {
                if cfg!(target_os = "android") {
                    if let Err(error) = codex_platform.open_browser(url) {
                        notice(&ui, &error, true);
                    }
                } else {
                    ui.invoke_show_web_source(url.into());
                }
                return;
            }
            if action == Action::CloudCodexOpen {
                if !ui.get_cloud_codex_code().is_empty()
                    && let Err(error) =
                        codex_platform.open_browser("https://auth.openai.com/codex/device")
                {
                    notice(&ui, &error, true);
                }
                return;
            }
            if matches!(action, Action::CodexLogin | Action::CodexStatus) {
                local_codex(&ui, codex_platform.clone(), action == Action::CodexLogin);
                return;
            }
            let mut session = owner.borrow_mut();
            session.action(&ui, action, id.as_str(), arg);
            session.load_thumbnail(&ui);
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
    #[cfg(all(windows, target_arch = "x86_64"))]
    let dictation = crate::dictation::bind(&ui, {
        let session = session.clone();
        move || session.borrow().draft_location()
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
    ui.on_toggle_history(move || {
        if let Some(ui) = weak.upgrade() {
            let mut session = owner.borrow_mut();
            ui.set_history_archived(!ui.get_history_archived());
            let navigation = ui.get_nav_open();
            let project = session.project.clone();
            session.open_project(&ui, &project);
            ui.set_nav_open(navigation);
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
        for event in dropped.try_iter() {
            session.file_drop(&ui, event);
        }
        session.receive_replies(&ui);
        session.drafts.flush_due();
        session.resume_submission(&ui);
        session.render_draft_status(&ui);
        if session.can_poll(&ui) && (session.replies_refresh || Instant::now() >= session.next_poll)
        {
            session.replies_refresh = false;
            session.dispatch(&ui, Command::Refresh(None, None), Flight::Poll);
        } else {
            session.poll_cloud_codex(&ui);
        }
        session.load_thumbnail(&ui);
        session.arm_timer(&ui, &timer);
    });

    ui.set_busy(true);
    let result = ui.run();
    #[cfg(all(windows, target_arch = "x86_64"))]
    drop(dictation);
    session.borrow_mut().drafts.finish();
    result
}

#[cfg(not(target_os = "android"))]
fn watch_desktop_events(ui: &MainWindow, session: Rc<RefCell<Session>>, timer: Rc<Timer>) {
    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::event::{ElementState, Ime, MouseButton, WindowEvent},
    };

    let weak = ui.as_weak();
    let mut mouse_move = None;
    ui.window().on_winit_window_event(move |_, event| {
        if let Some(ui) = weak.upgrade() {
            match event {
                WindowEvent::Ime(Ime::Preedit(text, _)) => ui.set_ime_composing(!text.is_empty()),
                WindowEvent::Ime(Ime::Commit(_) | Ime::Disabled) => {
                    ui.set_ime_composing(false);
                }
                WindowEvent::Focused(false) => {
                    ui.set_ime_composing(false);
                    let transfer = ui.global::<ConversationTransfer>();
                    transfer.set_pointer_pressed(false);
                    transfer.set_drag_title(SharedString::default());
                    transfer.set_drag_from_project(false);
                    mouse_move = None;
                }
                WindowEvent::CursorMoved { position, .. } => {
                    let transfer = ui.global::<ConversationTransfer>();
                    if transfer.get_pointer_pressed() {
                        let position = position.to_logical(f64::from(ui.window().scale_factor()));
                        transfer.set_pointer_x(position.x);
                        transfer.set_pointer_y(position.y);
                        mouse_move = Some(slint::LogicalPosition::new(position.x, position.y));
                    }
                }
                WindowEvent::CursorLeft { .. } => mouse_move = None,
                WindowEvent::MouseInput {
                    state,
                    button: MouseButton::Left,
                    ..
                } => {
                    let transfer = ui.global::<ConversationTransfer>();
                    if *state == ElementState::Released
                        && transfer.get_pointer_pressed()
                        && let Some(position) = mouse_move
                    {
                        // Winit may coalesce a quick drag to one move. Slint needs a second
                        // move to visit the drop area before the release is dispatched.
                        ui.window()
                            .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                                position,
                            });
                    }
                    transfer.set_pointer_pressed(false);
                    transfer.set_drag_title(SharedString::default());
                    transfer.set_drag_from_project(false);
                    mouse_move = None;
                }
                WindowEvent::HoveredFile(_) => ui.set_file_hovered(true),
                WindowEvent::HoveredFileCancelled => ui.set_file_hovered(false),
                WindowEvent::DroppedFile(path) => {
                    let mut session = session.borrow_mut();
                    session.attach_dropped(&ui, Ok(AttachmentInput::Path(path.clone())));
                    session.arm_timer(&ui, &timer);
                }
                _ => {}
            }
        }
        EventResult::Propagate
    });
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
    fn render(&self, ui: &MainWindow) {
        render(
            ui,
            &self.state,
            &self.project,
            &self.conversation,
            self.local_client.as_deref(),
        );
        self.replies.render(ui);
    }

    fn receive_replies(&mut self, ui: &MainWindow) {
        self.replies_refresh |= self.replies.receive(&self.state, ui);
    }

    fn file_drop(&mut self, ui: &MainWindow, event: FileDrop) {
        match event {
            FileDrop::Hover(active) => ui.set_file_hovered(active),
            FileDrop::Started(ticket) => {
                self.pending_drop = self
                    .draft_location()
                    .filter(|_| ui.get_can_drop_attachment())
                    .map(|location| (ticket, location));
            }
            FileDrop::Finished(ticket, file) => {
                if self
                    .pending_drop
                    .as_ref()
                    .is_some_and(|(id, _)| *id == ticket)
                    && self.pending_drop.take().map(|(_, location)| location)
                        == self.draft_location()
                {
                    self.attach_dropped(ui, file.map(AttachmentInput::Stream));
                }
            }
        }
    }

    fn attach_dropped(&mut self, ui: &MainWindow, file: Result<AttachmentInput, String>) {
        ui.set_file_hovered(false);
        if !ui.get_can_drop_attachment() {
            return;
        }
        if !ui.get_attachment().is_empty() {
            notice(ui, "一次可添加一个附件，请先移除当前附件。", true);
            return;
        }
        match file {
            Ok(input) => self.dispatch(ui, Command::Attach(input), Flight::User),
            Err(error) => notice(ui, &error, true),
        }
    }

    fn load_thumbnail(&mut self, ui: &MainWindow) {
        if self.can_poll(ui)
            && !self.replies_refresh
            && !ui.get_settings_open()
            && !ui.get_nav_open()
            && ui.get_pane() == Pane::Conversation
            && !ui.get_preview_open()
            && self.state.supports("attachment_preview")
            && let Some((item, command)) = media::next_thumbnail(ui)
        {
            self.pending_thumbnail = Some(item);
            self.dispatch(ui, command, Flight::Thumbnail);
        }
    }

    fn request_preview(&mut self, ui: &MainWindow) {
        if let Some(gallery) = &self.gallery {
            self.preview_version = self.preview_version.wrapping_add(1);
            let command = gallery.request(ui, self.state.supports("attachment_preview"));
            ui.set_preview_open(true);
            if let Some(command) = command {
                self.dispatch(ui, command, Flight::Preview(self.preview_version));
            }
        }
    }

    fn can_poll(&self, ui: &MainWindow) -> bool {
        self.active.is_none() && self.submit_after_draft.is_none() && ui.get_connected()
    }

    fn arm_timer(&self, ui: &MainWindow, timer: &Timer) {
        let next = self.can_poll(ui).then(|| {
            if self.replies_refresh {
                Instant::now()
            } else {
                self.next_poll
            }
        });
        let cloud =
            (self.can_poll(ui) && self.cloud_codex_visible(ui)).then_some(self.next_cloud_poll);
        if let Some(due) = self.drafts.due().into_iter().chain(next).chain(cloud).min() {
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
        if self
            .pending_submission
            .as_ref()
            .is_some_and(|pending| pending.draft.prompt != text)
        {
            self.pending_submission = None;
        }
        self.render_draft_status(ui);
    }

    fn invalidate_submission(&mut self) {
        self.pending_submission = None;
        if let Some(location) = self.draft_location() {
            self.drafts.clear_attempt(&location);
        }
    }

    fn set_attachment(&mut self, ui: &MainWindow, attachment: Option<DraftAttachment>) {
        ui.set_attachment(attachment.as_ref().map_or("", DraftAttachment::name).into());
        self.attachment = attachment;
    }

    fn stash_composer(&mut self, ui: &MainWindow) {
        let Some(location) = self.draft_location() else {
            return;
        };
        let target = self.target_id(ui).map(str::to_owned);
        let codex_session = ui.get_codex_session().to_string();
        let manage_files = ui.get_manage_files();
        // These controls bind directly to the UI, so compare their current choices before
        // retaining a request ID for a send whose acknowledgment may have been lost.
        let pending = self.pending_submission.take().filter(|pending| {
            let draft = &pending.draft;
            if draft.research.is_some() {
                return false;
            }
            let unchanged = draft.target == target.as_deref().unwrap_or("auto")
                && draft.manage_files == (manage_files && ui.get_allow_manage())
                && draft
                    .codex_session
                    .as_deref()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(codex_session.trim());
            if !unchanged {
                self.drafts.clear_attempt(&location);
            }
            unchanged
        });
        self.drafts.stash_composer(
            location,
            ComposerDraft {
                attachment: self.attachment.take(),
                references: std::mem::take(&mut self.draft_references),
                target,
                provider: ui.get_provider_choice(),
                model: ui.get_override_model().to_string(),
                effort: ui.get_request_effort().to_string(),
                codex_session,
                manage_files,
                pending,
            },
        );
    }

    fn reveal_draft(&mut self, ui: &MainWindow) {
        let location = self.draft_location();
        let text = location.as_ref().map_or("", |key| self.drafts.text(key));
        ui.set_draft(text.into());
        let draft = location
            .as_ref()
            .and_then(|key| self.drafts.take_composer(key))
            .unwrap_or_default();
        self.pending_submission = draft.pending;
        self.draft_references = draft.references;
        self.render_draft_references(ui);
        self.set_attachment(ui, draft.attachment);
        ui.set_provider_choice(draft.provider);
        ui.set_override_model(draft.model.into());
        ui.set_request_effort(draft.effort.into());
        ui.set_codex_session(draft.codex_session.into());
        ui.set_manage_files(draft.manage_files);
        self.update_dispatch_options(ui, draft.target.as_deref());
        self.render_draft_status(ui);
    }

    fn render_draft_status(&self, ui: &MainWindow) {
        let status = if ui.get_draft().is_empty() || self.draft_scope.is_none() {
            ""
        } else {
            self.drafts.status(ui.get_use_window_insets())
        };
        ui.set_draft_status(status.into());
    }

    fn action(&mut self, ui: &MainWindow, action: Action, id: &str, arg: i32) {
        if ui.get_busy() {
            return;
        }
        let command = match action {
            Action::CodexLogin | Action::CodexStatus | Action::CloudCodexOpen => return,
            Action::Connect => {
                let url = ui.get_center_url().trim().to_owned();
                let credential = ui.get_center_token();
                let credential = credential.trim();
                let command = match connection_code(credential) {
                    Some(Ok(settings)) => Command::Connect(settings),
                    Some(Err(error)) => {
                        notice(ui, &error.message, true);
                        return;
                    }
                    None if credential.is_empty() => Command::Restore { url: Some(url) },
                    None => Command::Connect(Settings {
                        url,
                        token: credential.to_owned(),
                    }),
                };
                self.dispatch(ui, command, Flight::Connect);
                return;
            }
            Action::SignOut => Command::SignOut(self.last_url.clone()),
            Action::Refresh => Command::Refresh(None, None),
            Action::StopReply => Command::StopReply(id.to_owned()),
            Action::RenameDevice => {
                let name = ui.get_item_name();
                let name = name.trim();
                if name.is_empty()
                    || name.chars().count() > 48
                    || name.chars().any(char::is_control)
                {
                    notice(ui, "设备名称需为 1 到 48 个字符。", true);
                    return;
                }
                Command::RenameDevice {
                    client: arg == 1,
                    id: id.to_owned(),
                    name: name.to_owned(),
                }
            }
            Action::OpenAssistant => {
                self.open_assistant(ui);
                return;
            }
            Action::OpenAssistantUpdate => {
                self.open_assistant_update(ui);
                return;
            }
            Action::SetFollowup => Command::SetFollowup {
                conversation: id.to_owned(),
                paused: arg != 0,
            },
            Action::EnableAssistantNotifications => {
                self.platform.enable_assistant_notifications();
                return;
            }
            Action::SelectProject => {
                self.open_project(ui, id);
                return;
            }
            Action::NewChat => {
                if !id.is_empty() && !self.state.projects.iter().any(|project| project.id == id) {
                    return;
                }
                ui.set_history_archived(false);
                self.open_chat(ui, Some(id.to_owned()), "");
                return;
            }
            Action::SelectChat => {
                if let Some(archived) = self.state.conversation_archived(id) {
                    ui.set_history_archived(archived);
                }
                self.open_chat(ui, None, id);
                return;
            }
            Action::Attach => Command::Attach(AttachmentInput::Picker),
            Action::ClearAttachment => {
                let target = self.target_id(ui).map(str::to_owned);
                self.set_attachment(ui, None);
                self.invalidate_submission();
                self.update_dispatch_options(ui, target.as_deref());
                return;
            }
            Action::RemoveDraftReference => {
                if let Ok(index) = usize::try_from(arg)
                    && index < self.draft_references.len()
                {
                    self.draft_references.remove(index);
                    self.invalidate_submission();
                    self.render_draft_references(ui);
                }
                return;
            }
            Action::ChooseRequestProvider => {
                let provider = composer_provider(arg);
                if arg != 0 && !self.provider_ready(provider) {
                    return;
                }
                let target = self.target_id(ui).map(str::to_owned);
                ui.set_provider_choice(arg);
                ui.set_override_model("".into());
                ui.set_request_effort("".into());
                ui.set_codex_session("".into());
                self.invalidate_submission();
                self.update_dispatch_options(ui, target.as_deref());
                self.request_model_catalogs = true;
                self.load_model_catalog(ui, false);
                return;
            }
            Action::ChooseRequestModel => {
                let Some(index) = PROVIDERS.iter().position(|provider| provider.id == id) else {
                    return;
                };
                if !self.provider_ready(id) {
                    return;
                }
                let prior = composer_provider(ui.get_provider_choice());
                let current = ui.get_override_model();
                let options =
                    self.request_models(id, if prior == id { current.as_str() } else { "" });
                let Some(model) = selected(&options, arg) else {
                    return;
                };
                let target = self.target_id(ui).map(str::to_owned);
                if id != prior {
                    ui.set_codex_session("".into());
                }
                ui.set_provider_choice(index as i32 + 1);
                ui.set_override_model(model.as_str().into());
                ui.set_request_effort("".into());
                self.invalidate_submission();
                self.update_dispatch_options(ui, target.as_deref());
                return;
            }
            Action::ChooseRequestEffort => {
                let effort = match arg {
                    0 => "",
                    1 => "auto",
                    _ => {
                        let (provider, model) = self.request_connection(ui);
                        let Some(value) = selected(self.efforts(provider, &model), arg - 2) else {
                            return;
                        };
                        value.as_str()
                    }
                };
                ui.set_request_effort(effort.into());
                self.invalidate_submission();
                self.render_request_models(ui);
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
            Action::OpenMaterial => {
                if let Some((name, path)) = self.material_file(id) {
                    self.gallery = Some(Gallery::stored_file(
                        name,
                        path,
                        self.state.supports("material_preview"),
                    ));
                    self.request_preview(ui);
                }
                return;
            }
            Action::DownloadMaterial => {
                let Some(command) = self.material_download(id) else {
                    return;
                };
                command
            }
            Action::CiteMaterial => {
                if self.state.supports("structured_references")
                    && let Some(material) = self.state.materials.iter().find(|material| {
                        material.id == id
                            && material.project == self.project
                            && material.status == "active"
                    })
                {
                    let input = ReferenceInput {
                        kind: String::from("material"),
                        id: material.id.clone(),
                        revision: Some(material.revision),
                        excerpt: String::new(),
                    };
                    self.add_draft_reference(ui, input, material.name.clone());
                }
                return;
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
            Action::PreviewMedia => {
                if let Some(gallery) = Gallery::open(ui, id, arg) {
                    self.gallery = Some(gallery);
                    self.request_preview(ui);
                }
                return;
            }
            Action::TurnPreview => {
                if ui.get_preview_open()
                    && !ui.get_preview_loading()
                    && let Some(gallery) = &mut self.gallery
                    && gallery.step(arg)
                {
                    self.request_preview(ui);
                }
                return;
            }
            Action::SavePreview => {
                let Some(gallery) = self.gallery.as_ref().filter(|_| ui.get_preview_open()) else {
                    return;
                };
                if let Some(command) = gallery.stored_download() {
                    command
                } else {
                    let (action, id, page) = gallery.attachment_download();
                    self.action(ui, action, id.as_str(), page);
                    return;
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
                    (
                        format!("page-{arg:04}.png"),
                        page_name(job.filename.as_deref(), arg),
                    )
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
                if !ui.get_model_can_save() {
                    return;
                }
                let model = selected_model(ui, provider).trim().to_owned();
                if (model.is_empty() && provider != "codex") || model.chars().count() > 120 {
                    notice(ui, "请选择模型或填写 120 个字符以内的模型 ID。", true);
                    return;
                }
                Command::SaveModels {
                    provider,
                    default: if arg == 1 || self.state.default.is_empty() {
                        provider.to_owned()
                    } else {
                        self.state.default.clone()
                    },
                    model,
                    effort: ui
                        .get_default_effort_edited()
                        .then(|| ui.get_default_effort().to_string()),
                    legacy: (!self.state.supports("model_catalog"))
                        .then(|| self.state.models.clone()),
                }
            }
            Action::ChooseDefaultProvider => {
                ui.set_default_provider(arg);
                ui.set_model_key("".into());
                ui.set_model_base_url("".into());
                let provider = setting_provider(arg);
                if compatible(provider) {
                    set_selected_model(ui, provider, self.state.models.get(provider));
                }
                ui.set_custom_model(false);
                ui.set_default_effort_edited(false);
                self.next_cloud_poll = Instant::now();
                self.render_connection(ui);
                self.load_model_catalog(ui, false);
                return;
            }
            Action::ChooseDefaultModel => {
                let provider = setting_provider(ui.get_default_provider());
                let choices = self.setting_models(provider);
                let model = selected(&choices, arg);
                ui.set_custom_model(model.is_none());
                ui.set_default_effort_edited(false);
                if let Some(model) = model {
                    set_selected_model(ui, provider, model);
                }
                self.render_connection(ui);
                return;
            }
            Action::ChooseDefaultEffort => {
                let provider = setting_provider(ui.get_default_provider());
                let model = selected_model(ui, provider);
                let effort = if arg == 0 {
                    ""
                } else {
                    let Some(value) = selected(self.efforts(provider, &model), arg - 1) else {
                        return;
                    };
                    value.as_str()
                };
                ui.set_default_effort(effort.into());
                ui.set_default_effort_edited(true);
                self.render_connection(ui);
                return;
            }
            Action::RefreshModels => {
                self.load_model_catalog(ui, arg == 0);
                return;
            }
            Action::CloudCodexLogin => {
                if !self.cloud_codex_visible(ui) || self.cloud_codex.pending() {
                    return;
                }
                Command::StartCloudCodex
            }
            Action::CloudCodexCancel => {
                let Some(attempt) = self.cloud_codex.attempt.clone() else {
                    return;
                };
                Command::CancelCloudCodex(attempt)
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
            Action::PreviewVersion | Action::DownloadVersion | Action::ResearchWithVersion => {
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
                let path = vec![
                    "api".into(),
                    "projects".into(),
                    self.project.clone(),
                    "materials".into(),
                    material.clone(),
                    "versions".into(),
                    revision.to_string(),
                ];
                if action == Action::PreviewVersion {
                    self.gallery = Some(Gallery::stored_file(
                        &version.name,
                        path,
                        self.state.supports("material_preview"),
                    ));
                    self.request_preview(ui);
                    return;
                }
                Command::Download {
                    path,
                    name: version.name.clone(),
                }
            }
            Action::DownloadReference => {
                let Some(command) = self.reference_download(id, arg) else {
                    return;
                };
                command
            }
            Action::SaveReplyMaterial
            | Action::SaveAttachmentMaterial
            | Action::SavePagesMaterial
            | Action::SaveOutputMaterial => {
                let Some(job) = self.state.jobs.iter().find(|job| job.id == id) else {
                    return;
                };
                if self.project.is_empty()
                    || self.state.conversation_project(&job.conversation)
                        != Some(self.project.as_str())
                    || !self.state.supports("chat_material_saves")
                {
                    return;
                }
                let part = match action {
                    Action::SaveReplyMaterial => "reply",
                    Action::SaveAttachmentMaterial => "attachment",
                    Action::SavePagesMaterial => "pages",
                    _ => {
                        let Some(output) = selected(&job.outputs, arg) else {
                            return;
                        };
                        &output.id
                    }
                };
                Command::SaveChatMaterial {
                    project: self.project.clone(),
                    job: job.id.clone(),
                    part: part.to_owned(),
                }
            }
            Action::OpenOutput => {
                if let Some((file, path)) = self.output_version(id, arg) {
                    self.gallery = Some(Gallery::stored_file(
                        &file.name,
                        path,
                        self.state.supports("material_preview"),
                    ));
                    self.request_preview(ui);
                }
                return;
            }
            Action::OpenMaterialReference => {
                if let Some(job) = self.state.jobs.iter().find(|job| job.id == id)
                    && let Some(project) = job.project.as_ref().or(job.dot_project.as_ref())
                    && let Some(source) = selected(&job.sources, arg)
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
            Action::RetryJob | Action::RetryElsewhere => Command::RetryJob {
                previous: id.to_owned(),
                id: Uuid::new_v4().to_string(),
                elsewhere: action == Action::RetryElsewhere,
            },
            Action::OpenJob => {
                self.open_job(ui, id);
                return;
            }
            Action::ShowFullChat => {
                ui.set_focused_job("".into());
                self.render(ui);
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
            Action::MoveChatToProject | Action::MoveChatToIndependent => {
                let Some(current) = self.state.conversation_project(id) else {
                    return;
                };
                let project = if action == Action::MoveChatToProject {
                    let Some(target) = selected(&self.state.projects, arg) else {
                        return;
                    };
                    Some(target.id.as_str())
                } else if self.state.supports("conversation_move") {
                    None
                } else {
                    return;
                };
                if project.unwrap_or_default() == current || !self.can_assign(id, current) {
                    return;
                }
                Command::AssignConversation {
                    id: id.to_owned(),
                    project: project.map(str::to_owned),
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
        let attachment = self.attachment.clone();
        let prompt = ui.get_draft().to_string();
        if (prompt.trim().is_empty() && attachment.is_none()) || prompt.chars().count() > 12_000 {
            notice(ui, "问题需包含 1 到 12000 个字符。", true);
            return None;
        }
        if prompt.trim().is_empty() && !self.state.supports("file_messages") {
            notice(ui, "升级中枢后可以只发送附件。", true);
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
            effort: ui.get_request_effort().to_string(),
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
        let current = self
            .state
            .connections
            .as_ref()
            .and_then(|items| items.get(provider));
        if current.is_none() && !(compatible(provider) && self.state.supports(COMPATIBLE_API)) {
            return None;
        }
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
                let base_url = (provider == "custom")
                    .then(|| nonempty(ui.get_model_base_url().trim()))
                    .flatten();
                if provider == "custom"
                    && base_url.is_none()
                    && current.is_none_or(|connection| connection.base_url.is_none())
                {
                    notice(ui, "请填写兼容接口的 API 基础地址。", true);
                    return None;
                }
                Some(ModelConnectionChange::Save { key, base_url })
            }
            Action::ClearModelKey if current.is_some_and(|connection| connection.configured) => {
                ui.set_name_dialog(NameDialog::Closed);
                Some(ModelConnectionChange::Clear)
            }
            _ => None,
        }
    }

    fn provider_models(&self, provider: &str) -> Vec<String> {
        let mut ids = if provider == "codex" {
            self.cloud_codex
                .models
                .iter()
                .map(|model| model.id.clone())
                .collect()
        } else {
            self.model_catalogs
                .get(provider)
                .and_then(Option::as_ref)
                .map_or_else(Vec::new, |catalog| catalog.ids.clone())
        };
        let saved = self.state.models.get(provider);
        if (!saved.is_empty() || provider == "codex")
            && let Some(index) = ids.iter().position(|id| id == saved)
        {
            ids[..=index].rotate_right(1);
        } else if !saved.is_empty() || provider == "codex" {
            ids.insert(0, saved.to_owned());
        }
        ids
    }

    fn model_label<'a>(&'a self, provider: &str, id: &'a str) -> &'a str {
        if provider == "codex"
            && let Some(model) = self.cloud_codex.models.iter().find(|model| model.id == id)
        {
            return &model.name;
        }
        model_name(provider, id)
    }

    fn provider_ready(&self, provider: &str) -> bool {
        self.state
            .devices
            .iter()
            .any(|device| device.online && device.supports(provider))
            && self
                .model_catalogs
                .get(provider)
                .and_then(Option::as_ref)
                .is_none_or(|catalog| catalog.source != "rejected")
    }

    fn request_models(&self, provider: &str, current: &str) -> Vec<String> {
        let mut choices = Vec::new();
        if !provider.is_empty() {
            let saved = self.state.models.get(provider);
            if !saved.is_empty() || provider == "codex" {
                choices.push(String::new());
            }
            choices.extend(
                self.provider_models(provider)
                    .into_iter()
                    .filter(|id| !id.is_empty() && id != saved),
            );
            if !current.is_empty() && current != saved && !choices.iter().any(|id| id == current) {
                choices.push(current.to_owned());
            }
        }
        choices
    }

    fn request_connection(&self, ui: &MainWindow) -> (&str, SharedString) {
        let chosen = composer_provider(ui.get_provider_choice());
        let provider = if chosen.is_empty() {
            self.state.default.as_str()
        } else {
            chosen
        };
        let model = ui.get_override_model();
        let model = if model.is_empty() {
            self.state.models.get(provider).into()
        } else {
            model
        };
        (provider, model)
    }

    fn efforts(&self, provider: &str, model: &str) -> &[String] {
        if !self.state.supports("model_effort") {
            return &[];
        }
        if provider == "codex" {
            self.cloud_codex
                .models
                .iter()
                .find(|entry| entry.id == model || (model.is_empty() && entry.default))
                .map_or(&[], |entry| entry.efforts.as_slice())
        } else {
            self.model_catalogs
                .get(provider)
                .and_then(Option::as_ref)
                .and_then(|catalog| catalog.efforts.get(model))
                .map_or(&[], Vec::as_slice)
        }
    }

    fn effort_status(&self, provider: &str) -> &'static str {
        if !self.state.supports("model_effort") {
            "升级中枢后可调整思考强度"
        } else if provider == "codex" && self.cloud_codex.models.is_empty() {
            "云端 ChatGPT 登录后可读取可选档位"
        } else if !matches!(provider, "" | "codex") {
            match self.model_catalogs.get(provider) {
                Some(Some(_)) => "由所选模型决定",
                _ if matches!(self.active, Some(Flight::ModelCatalog(active)) if active == provider) => {
                    "正在读取可选档位…"
                }
                _ => "暂未读取到可选档位",
            }
        } else {
            "由所选模型决定"
        }
    }

    fn render_request_models(&self, ui: &MainWindow) {
        let chosen = composer_provider(ui.get_provider_choice());
        let override_model = ui.get_override_model();
        let (connection, model) = self.request_connection(ui);
        let model_label = if model.is_empty() {
            "默认模型"
        } else {
            self.model_label(connection, &model)
        };
        let usable =
            self.provider_ready(connection) && (!model.is_empty() || connection == "codex");
        ui.set_request_default_available(
            self.provider_ready(&self.state.default)
                && (!self.state.models.get(&self.state.default).is_empty()
                    || self.state.default == "codex"),
        );
        ui.set_request_default_model(if usable {
            format!("{} · {model_label}", provider_name(connection)).into()
        } else {
            "选择可用模型".into()
        });
        let groups: Vec<_> = PROVIDERS
            .iter()
            .map(|entry| entry.id)
            .filter(|provider| self.provider_ready(provider))
            .filter_map(|provider| {
                let overridden = chosen == provider;
                let current = if overridden {
                    override_model.as_str()
                } else {
                    ""
                };
                let choices = self.request_models(provider, current);
                if choices.is_empty() {
                    return None;
                }
                let saved = self.state.models.get(provider);
                Some(ModelGroup {
                    id: provider.into(),
                    label: provider_name(provider).into(),
                    active: connection == provider,
                    selected: if overridden {
                        choices.iter().position(|id| id == current).unwrap_or(0) as i32
                    } else {
                        -1
                    },
                    models: rows(
                        choices
                            .iter()
                            .map(|id| match (id.is_empty(), saved.is_empty()) {
                                (true, true) => "默认模型".into(),
                                (true, false) => {
                                    format!("默认模型 · {}", self.model_label(provider, saved))
                                        .into()
                                }
                                (false, _) => self.model_label(provider, id).into(),
                            })
                            .collect(),
                    ),
                })
            })
            .collect();
        let efforts = self.efforts(connection, &model);
        ui.set_request_effort_status(self.effort_status(connection).into());
        let stored = self
            .state
            .model_efforts
            .get(connection)
            .filter(|saved| efforts.contains(saved));
        let current = ui.get_request_effort();
        let first = stored.map_or_else(
            || "跟随设置".to_owned(),
            |value| format!("设置 · {}", effort_name(value)),
        );
        ui.set_request_effort_labels(if efforts.is_empty() && stored.is_none() {
            rows(Vec::new())
        } else {
            rows(
                std::iter::once(first.into())
                    .chain(["模型默认".into()])
                    .chain(efforts.iter().map(|value| effort_name(value).into()))
                    .collect(),
            )
        });
        ui.set_request_effort_choice(match current.as_str() {
            "auto" => 1,
            value => efforts
                .iter()
                .position(|effort| effort == value)
                .map_or(0, |index| 2 + index as i32),
        });
        let status = if matches!(self.active, Some(Flight::ModelCatalog(_))) {
            "正在更新可选模型…"
        } else if groups.is_empty() {
            "请在「设置 → 模型连接」接入服务并选择模型。"
        } else if !usable {
            "请选择一个可用模型。"
        } else {
            ""
        };
        ui.set_request_model_status(status.into());
        ui.set_request_model_groups(rows(groups));
    }

    fn setting_models(&self, provider: &str) -> Vec<String> {
        let mut ids = self.provider_models(provider);
        if provider == "codex" && !ids.iter().any(String::is_empty) {
            ids.insert(0, String::new());
        }
        ids
    }

    fn render_connection(&self, ui: &MainWindow) {
        let provider = setting_provider(ui.get_default_provider());
        ui.set_model_is_default(provider == self.state.default);
        render_model_connection(ui, &self.state, provider);
        let ids = self.setting_models(provider);
        let value = selected_model(ui, provider);
        let efforts = self.efforts(provider, &value);
        ui.set_default_effort_status(self.effort_status(provider).into());
        let saved = self
            .state
            .model_efforts
            .get(provider)
            .map_or("", String::as_str);
        let current = ui.get_default_effort();
        let effort = if ui.get_default_effort_edited() {
            current.as_str()
        } else {
            saved
        };
        let selected_effort = efforts.iter().position(|level| level == effort);
        ui.set_default_effort(if selected_effort.is_some() {
            effort.into()
        } else {
            "".into()
        });
        ui.set_default_effort_choice(combo_index(selected_effort));
        ui.set_default_effort_labels(if efforts.is_empty() {
            rows(Vec::new())
        } else {
            rows(
                std::iter::once("模型默认".into())
                    .chain(efforts.iter().map(|value| effort_name(value).into()))
                    .collect(),
            )
        });
        let choice = ids.iter().position(|id| id == value.as_str());
        let custom = ui.get_custom_model() || choice.is_none();
        ui.set_default_model_labels(rows(
            ids.iter()
                .map(|id| {
                    if id.is_empty() {
                        "跟随 Codex 默认".into()
                    } else {
                        self.model_label(provider, id).into()
                    }
                })
                .chain(["手动填写".into()])
                .collect(),
        ));
        ui.set_custom_model(custom);
        ui.set_default_model_choice(if custom {
            ids.len()
        } else {
            choice.unwrap_or(0)
        } as i32);
        ui.set_model_catalog_available(provider != "codex" && self.state.supports("model_catalog"));
        let status = if provider == "codex" {
            if self.cloud_codex.worker == "ready" && self.cloud_codex.models.is_empty() {
                "正在等待云端 Codex 的模型列表。"
            } else {
                ""
            }
        } else {
            match self.model_catalogs.get(provider) {
                Some(Some(catalog)) => match catalog.source.as_str() {
                    "provider" => "",
                    "official" => "保存密钥后可读取服务商的模型列表。",
                    "fallback" if compatible(provider) => {
                        "服务商暂未返回模型列表，可手动填写模型 ID。"
                    }
                    "fallback" => "暂时无法读取服务商列表，已显示官方文档中的模型。",
                    "unconfigured" => "保存 API 密钥后可读取可选模型。",
                    "rejected" => "服务商拒绝了 API 密钥。请核对权限并更新密钥。",
                    _ => "",
                },
                Some(None)
                    if self.active == Some(Flight::ModelCatalog(provider)) || ui.get_busy() =>
                {
                    "正在更新模型…"
                }
                Some(None) => "模型列表暂未更新，可以继续使用当前模型。",
                None => "",
            }
        };
        ui.set_model_catalog_status(status.into());
        self.render_cloud_codex(ui);
    }

    fn render_cloud_codex(&self, ui: &MainWindow) {
        let cloud = &self.cloud_codex;
        let status = if !self.state.supports("cloud_codex") {
            "更新中心和云端执行端后，可在这里登录。"
        } else {
            match cloud.phase.as_str() {
                "waiting" => "正在向云端获取设备码…",
                "verify" => "打开 OpenAI 授权页，登录后输入设备码。",
                "failed" => {
                    "授权未完成。请检查云端能否访问 OpenAI，以及 ChatGPT 是否开启了设备码登录。"
                }
                "expired" => "设备码已过期，请重新登录。",
                _ => match cloud.worker.as_str() {
                    "ready" => "云端已登录 ChatGPT。",
                    "signed_out" => "在浏览器授权后，云端就能用你的 ChatGPT 订阅执行任务。",
                    "missing_cli" => "请在云端执行端安装官方 Codex CLI。",
                    "missing_workspace" => "请为云端 Codex 执行端设置工作目录。",
                    "other_auth" => "云端 Codex 正在使用其他登录方式。",
                    "offline" => "云端执行端尚未连接。",
                    "unavailable" => "暂时无法读取云端 Codex 状态。",
                    _ => "正在检查云端连接…",
                },
            }
        };
        ui.set_cloud_codex_status(status.into());
        ui.set_cloud_codex_ready(cloud.worker == "ready");
        ui.set_cloud_codex_pending(cloud.pending());
        ui.set_cloud_codex_can_start(
            self.state.supports("cloud_codex")
                && !cloud.pending()
                && matches!(cloud.worker.as_str(), "signed_out" | "ready"),
        );
        ui.set_cloud_codex_code(if cloud.phase == "verify" {
            cloud.code.as_str().into()
        } else {
            "".into()
        });
    }

    fn cloud_codex_visible(&self, ui: &MainWindow) -> bool {
        self.state.supports("cloud_codex")
            && ui.get_connected()
            && ui.get_settings_open()
            && ui.get_settings_tab() == SettingsTab::Models
            && ui.get_default_provider() == 2
    }

    fn poll_cloud_codex(&mut self, ui: &MainWindow) {
        if self.can_poll(ui)
            && self.cloud_codex_visible(ui)
            && Instant::now() >= self.next_cloud_poll
        {
            self.next_cloud_poll = Instant::now()
                + Duration::from_secs(if self.cloud_codex.pending() { 2 } else { 6 });
            self.dispatch(ui, Command::ReadCloudCodex, Flight::CloudCodex);
        }
    }

    fn load_model_catalog(&mut self, ui: &MainWindow, retry: bool) {
        if !ui.get_connected() || !self.state.supports("model_catalog") {
            return;
        }
        let in_settings = ui.get_settings_open() && ui.get_settings_tab() == SettingsTab::Models;
        let choosing_codex = self.request_model_catalogs
            && !ui.get_settings_open()
            && self.state.supports("cloud_codex")
            && self.cloud_codex.models.is_empty();
        if choosing_codex && self.can_poll(ui) && Instant::now() >= self.next_cloud_poll {
            self.next_cloud_poll = Instant::now() + Duration::from_secs(6);
            self.dispatch(ui, Command::ReadCloudCodex, Flight::CloudCodex);
            return;
        }
        if self.cloud_codex_visible(ui) {
            if retry {
                self.next_cloud_poll = Instant::now();
            }
            self.poll_cloud_codex(ui);
            return;
        }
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
                    PROVIDERS
                        .iter()
                        .map(|definition| definition.id)
                        .find(|provider| {
                            self.request_model_catalogs
                                && *provider != "codex"
                                && self.provider_ready(provider)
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

    fn material_file(&self, id: &str) -> Option<(&str, Vec<String>)> {
        let file = self.state.materials.iter().find(|material| {
            material.id == id && material.project == self.project && material.status == "active"
        })?;
        let mut path = vec![
            "api".into(),
            "projects".into(),
            self.project.clone(),
            "materials".into(),
            id.to_owned(),
        ];
        if self.state.supports("material_history") {
            path.extend(["versions".into(), file.revision.to_string()]);
        }
        Some((&file.name, path))
    }

    fn material_download(&self, id: &str) -> Option<Command> {
        self.material_file(id)
            .map(|(name, path)| Command::Download {
                path,
                name: name.to_owned(),
            })
    }

    fn output_version(&self, job_id: &str, index: i32) -> Option<(&Source, Vec<String>)> {
        let job = self.state.jobs.iter().find(|job| job.id == job_id)?;
        let file = selected(&job.outputs, index)?;
        let project = job.project.as_ref().or(job.dot_project.as_ref())?;
        Some((
            file,
            vec![
                "api".into(),
                "projects".into(),
                project.clone(),
                "materials".into(),
                file.id.clone(),
                "versions".into(),
                file.revision.unwrap_or(1).to_string(),
            ],
        ))
    }

    fn reference_download(&self, job_id: &str, index: i32) -> Option<Command> {
        let job = self.state.jobs.iter().find(|job| job.id == job_id)?;
        let project = job.project.as_ref().or(job.dot_project.as_ref())?;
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
            effort: String::new(),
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

    fn can_assign(&self, id: &str, project: &str) -> bool {
        !id.is_empty()
            && !self
                .state
                .dot
                .as_ref()
                .is_some_and(|dot| dot.conversation == id)
            && (self.state.supports("conversation_move")
                || (project.is_empty() && self.state.supports("conversation_project")))
    }

    fn open_project(&mut self, ui: &MainWindow, project: &str) {
        let archived = ui.get_history_archived();
        let current = self.project == project
            && self.state.conversation_archived(&self.conversation) == Some(archived);
        let conversation = if current {
            self.conversation.clone()
        } else {
            let draft = self
                .draft_scope
                .as_deref()
                .filter(|_| !archived)
                .and_then(|scope| {
                    self.drafts.most_recent(scope, |location| {
                        if location.conversation.is_empty() {
                            location.project == project
                        } else {
                            self.state.conversation_project(&location.conversation) == Some(project)
                                && self.state.conversation_archived(&location.conversation)
                                    == Some(false)
                        }
                    })
                });
            draft.map_or_else(
                || {
                    self.state
                        .recent_conversation(project, archived)
                        .unwrap_or_default()
                        .to_owned()
                },
                |location| location.conversation,
            )
        };
        self.open_chat(ui, Some(project.to_owned()), &conversation);
    }

    fn open_assistant(&mut self, ui: &MainWindow) {
        let Some(conversation) = self.state.dot.as_ref().map(|dot| dot.conversation.clone()) else {
            return;
        };
        ui.set_settings_open(false);
        ui.set_history_archived(false);
        self.open_chat(ui, Some(String::new()), &conversation);
        self.next_poll = Instant::now();
    }

    fn open_assistant_update(&mut self, ui: &MainWindow) -> bool {
        let Some((_, conversation)) = self.state.dot.as_ref().and_then(|dot| dot.unread_update())
        else {
            return false;
        };
        let conversation = conversation.to_owned();
        let Some(project) = self
            .state
            .conversation_project(&conversation)
            .map(str::to_owned)
        else {
            return false;
        };
        ui.set_settings_open(false);
        ui.set_history_archived(false);
        self.open_chat(ui, Some(project), &conversation);
        self.next_poll = Instant::now();
        true
    }

    fn open_chat(&mut self, ui: &MainWindow, project: Option<String>, conversation: &str) {
        let project = self
            .state
            .conversation_project(conversation)
            .map(str::to_owned)
            .or(project)
            .unwrap_or_else(|| self.project.clone());
        if self.project != project || self.conversation != conversation {
            self.stash_composer(ui);
            self.project = project;
            self.conversation = conversation.to_owned();
            self.reveal_draft(ui);
        }
        ui.set_follow_latest(true);
        ui.set_nav_open(false);
        ui.set_pane(Pane::Conversation);
        ui.set_trash_open(false);
        ui.set_focused_notice("".into());
        ui.set_focused_job("".into());
        ui.set_focused_version_sha("".into());
        ui.set_focused_version_revision("".into());
        ui.set_focused_timeline_event("".into());
        ui.set_timeline_note_open(false);
        ui.set_timeline_note_title("".into());
        ui.set_timeline_note_detail("".into());
        self.material_history = None;
        self.render(ui);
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
            id: if kind == "material" {
                hit.material.clone().unwrap_or_else(|| id.to_owned())
            } else {
                id.to_owned()
            },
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
                ui.set_focused_notice(id.into());
                ui.set_pane(Pane::Source);
                crate::view::render_notice_source(ui, &self.state, &self.project);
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
        self.render(ui);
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
            self.add_draft_reference(ui, input, hit.title.clone());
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

    fn add_draft_reference(&mut self, ui: &MainWindow, input: ReferenceInput, title: String) {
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
        self.draft_references.push(DraftReference { input, title });
        self.invalidate_submission();
        self.render_draft_references(ui);
        ui.set_pane(Pane::Conversation);
        notice(ui, "已添加引用。", false);
    }

    fn render_draft_references(&self, ui: &MainWindow) {
        ui.set_draft_references(rows(
            self.draft_references
                .iter()
                .map(|reference| reference.title.as_str().into())
                .collect(),
        ));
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
        if !matches!(
            flight,
            Flight::Poll
                | Flight::ModelCatalog(_)
                | Flight::CloudCodex
                | Flight::Preview(_)
                | Flight::Thumbnail
        ) {
            ui.set_busy(true);
            let label = match &command {
                Command::Connect(_) | Command::Restore { .. } => "正在检查中心连接…",
                Command::Refresh(..) => "正在同步…",
                Command::Submit(_) => "正在提交任务…",
                Command::Upload { .. } => "请选择要上传的资料。",
                Command::SaveChatMaterial { .. } => "正在加入资料…",
                Command::Attach(AttachmentInput::Picker) => "请选择要添加的附件。",
                Command::Attach(_) => "正在读取拖入的附件…",
                Command::Download { .. } | Command::DownloadReference { .. } => "正在准备文件…",
                Command::Search { .. } => "正在搜索…",
                Command::ReadModels(_) => "正在更新模型…",
                Command::StartCloudCodex => "正在发起云端登录…",
                Command::CancelCloudCodex(_) => "正在取消云端登录…",
                _ => "正在处理…",
            };
            notice(ui, label, false);
        }
        if self.active.is_some() {
            self.deferred = Some((command, flight));
            return;
        }
        if let Command::Refresh(cursor, read_dot) = &mut command {
            *cursor = self.cursor.clone();
            *read_dot = self.visible_assistant_update(ui).map(str::to_owned);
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
        let thumbnail = if flight == Flight::Thumbnail {
            self.pending_thumbnail.take()
        } else {
            None
        };
        if !matches!(flight, Flight::Thumbnail | Flight::CloudCodex) {
            self.next_poll = Instant::now() + SYNC_INTERVAL;
        }
        ui.set_busy(self.submit_after_draft.is_some());
        match result {
            Ok(Event::Link {
                url,
                saved,
                local_client,
                snapshot,
                replies,
                notice: warning,
            }) => {
                self.local_client = local_client;
                ui.set_saved_login(saved);
                ui.set_center_url(url.as_str().into());
                ui.set_center_token("".into());
                if let Some((mut state, scope)) = snapshot {
                    self.replies.connect(replies);
                    self.replies_refresh = false;
                    self.stash_composer(ui);
                    self.drafts
                        .acknowledge(&scope, |id| state.jobs.iter().any(|job| job.id == id));
                    if self.draft_scope.as_deref() != Some(scope.as_str()) || !ui.get_connected() {
                        self.model_catalogs.clear();
                        self.cloud_codex = CloudCodex::default();
                        self.next_cloud_poll = Instant::now();
                        self.request_model_catalogs = false;
                        let draft = self.drafts.most_recent(&scope, |location| {
                            if location.conversation.is_empty() {
                                location.project.is_empty()
                                    || state.projects.iter().any(|p| p.id == location.project)
                            } else {
                                state.conversation_project(&location.conversation).is_some()
                            }
                        });
                        let latest = state.jobs.iter().find(|job| !job.archived);
                        (self.project, self.conversation) = match draft {
                            Some(location) => (
                                state
                                    .conversation_project(&location.conversation)
                                    .map_or(location.project, str::to_owned),
                                location.conversation,
                            ),
                            None => (
                                latest
                                    .and_then(|job| state.conversation_project(&job.conversation))
                                    .unwrap_or_default()
                                    .to_owned(),
                                latest.map_or_else(String::new, |job| job.conversation.clone()),
                            ),
                        };
                        self.draft_scope = Some(scope);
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
                    } else if let Some(project) = state.conversation_project(&self.conversation) {
                        self.project = project.to_owned();
                    }
                    ui.set_connected(true);
                    ui.set_reconnecting(false);
                    ui.set_settings_open(false);
                    ui.set_connection_label("中枢已连接".into());
                    self.set_models(ui, &state.default, &state.models, true);
                    self.cursor = state
                        .cursor
                        .take()
                        .filter(|_| state.supports("state_cursor"));
                    self.state = state;
                    self.reveal_draft(ui);
                    self.render_connection(ui);
                    self.render(ui);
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
                ui.set_connection_label("中枢已连接".into());
                if self.apply_state(ui, update) {
                    self.replies.prune(&self.state);
                    self.follow_moved_conversation(ui);
                    let target = self.target_id(ui).map(str::to_owned);
                    self.report_submitted_job(ui);
                    self.update_dispatch_options(ui, target.as_deref());
                    self.render_connection(ui);
                    self.render(ui);
                    if ui.get_pane() == Pane::Research {
                        self.update_research(ui);
                    }
                }
                if flight == Flight::User {
                    notice(ui, "已同步。", false);
                }
            }
            Ok(Event::Attached(attachment)) => {
                let target = self.target_id(ui).map(str::to_owned);
                self.set_attachment(ui, Some(attachment));
                self.invalidate_submission();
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
                    if !composer {
                        self.stash_composer(ui);
                    }
                    self.conversation = conversation;
                    self.reveal_draft(ui);
                }
                if !ui.get_focused_job().is_empty() {
                    ui.set_focused_job("".into());
                    ui.set_follow_latest(true);
                }
                ui.set_selected_thread(self.conversation.as_str().into());
                ui.set_pane(Pane::Conversation);
                self.submitted_job = Some(id);
                notice(
                    ui,
                    if composer {
                        "等待回复…"
                    } else {
                        "任务已提交。"
                    },
                    false,
                );
                self.next_poll = Instant::now();
            }
            Ok(Event::CreatedProject(id)) => {
                self.pending_project = None;
                ui.set_history_archived(false);
                self.open_chat(ui, Some(id), "");
                notice(ui, "项目已创建。", false);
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
                    render_history(ui, &history, self.state.supports("material_preview"));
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
            Ok(Event::Preview { pages, image }) => {
                let image = Image::from_rgba8(image);
                if let Some(item) = thumbnail {
                    media::show_thumbnail(ui, &item, image, pages);
                } else if flight == Flight::Preview(self.preview_version)
                    && ui.get_preview_open()
                    && let Some(gallery) = &mut self.gallery
                {
                    gallery.received(ui, image, pages);
                }
            }
            Ok(Event::AttachmentText(text)) => {
                if flight == Flight::Preview(self.preview_version) && ui.get_preview_open() {
                    ui.set_preview_text(text.into());
                    ui.set_preview_loading(false);
                }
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
                } else {
                    for job in self
                        .state
                        .jobs
                        .iter_mut()
                        .filter(|job| job.conversation == id)
                    {
                        job.project = nonempty(&project);
                    }
                }
                self.open_chat(ui, Some(project.clone()), &id);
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
            Ok(Event::ConversationArchiveChanged { id, archived }) => {
                if let Some(thread) = self
                    .state
                    .conversations
                    .as_mut()
                    .and_then(|threads| threads.iter_mut().find(|thread| thread.id == id))
                {
                    thread.archived = archived;
                }
                for job in self
                    .state
                    .jobs
                    .iter_mut()
                    .filter(|job| job.conversation == id)
                {
                    job.archived = archived;
                }
                for result in self
                    .search_hits
                    .iter_mut()
                    .filter(|result| result.conversation.as_deref() == Some(id.as_str()))
                {
                    result.archived = archived;
                }
                if !self.search_hits.is_empty() {
                    render_search(
                        ui,
                        &self.state,
                        &self.search_hits,
                        self.search_offset.is_some(),
                    );
                }
                if archived {
                    self.render(ui);
                    notice(ui, "对话已归档。可在侧栏的「归档对话」里查看。", false);
                } else {
                    ui.set_history_archived(false);
                    self.open_chat(ui, None, &id);
                    notice(ui, "对话已恢复。", false);
                }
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
                render_search(
                    ui,
                    &self.state,
                    &self.search_hits,
                    self.search_offset.is_some(),
                );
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
            Ok(Event::CloudCodex(status)) => {
                self.cloud_codex = status;
                self.next_cloud_poll = Instant::now()
                    + Duration::from_secs(if self.cloud_codex.pending() { 2 } else { 6 });
                self.render_connection(ui);
                self.render_request_models(ui);
                if flight == Flight::User {
                    notice(ui, "", false);
                }
            }
            Ok(Event::ModelConnectionChanged { provider, message }) => {
                self.model_catalogs.remove(provider);
                ui.set_model_base_url("".into());
                self.render_connection(ui);
                self.render_request_models(ui);
                notice(ui, message, false);
                self.next_poll = Instant::now();
            }
            Ok(Event::Downloaded) => notice(ui, "文件已保存。", false),
            Ok(Event::ModelsSaved) => {
                ui.set_default_effort_edited(false);
                notice(ui, "模型设置已保存。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::DeviceRenamed) => {
                ui.set_name_dialog(NameDialog::Closed);
                notice(ui, "设备名称已保存。", false);
                self.next_poll = Instant::now();
            }
            Ok(Event::Cancelled) => notice(ui, "", false),
            Err(error) => {
                if error.unauthorized() && flight != Flight::Connect {
                    self.disconnect(ui);
                    notice(ui, &error.message, true);
                    self.deferred = None;
                } else if matches!(flight, Flight::Preview(_)) {
                    if flight == Flight::Preview(self.preview_version) && ui.get_preview_open() {
                        ui.set_preview_loading(false);
                        ui.set_preview_error(error.message.into());
                    }
                } else if flight == Flight::Thumbnail {
                    // The thumbnail stays a file tile and the user can still open it.
                } else if matches!(flight, Flight::ModelCatalog(_)) {
                    self.render_connection(ui);
                    self.render_request_models(ui);
                } else if flight == Flight::CloudCodex {
                    ui.set_cloud_codex_status("暂时无法查询云端登录，请稍候。".into());
                } else if flight == Flight::Poll {
                    ui.set_connection_label("暂无法同步".into());
                    ui.set_reconnecting(true);
                } else {
                    notice(ui, &error.message, true);
                }
            }
        }
        self.update_assistant_alert(ui);
        if let Some((command, flight)) = self.deferred.take() {
            self.dispatch(ui, command, flight);
        } else if !self.replies_refresh && Instant::now() < self.next_poll {
            self.load_model_catalog(ui, false);
        }
    }

    fn visible_assistant_update(&self, ui: &MainWindow) -> Option<&str> {
        let (update, conversation) = self.state.dot.as_ref()?.unread_update()?;
        let focused = ui.get_focused_job();
        (conversation == self.conversation
            && !ui.get_settings_open()
            && !ui.get_nav_open()
            && ui.get_pane() == Pane::Conversation
            && (focused.is_empty() && ui.get_follow_latest() || focused.as_str() == update))
            .then_some(update)
    }

    fn update_assistant_alert(&mut self, ui: &MainWindow) {
        if !ui.get_connected() {
            return;
        }
        if !ui.get_busy()
            && self.platform.take_assistant_notification_open()
            && !self.open_assistant_update(ui)
        {
            self.open_assistant(ui);
        }
        if let Some(update) = self
            .state
            .dot
            .as_ref()
            .and_then(|dot| dot.unread.as_deref())
            && self.last_assistant_alert.as_deref() != Some(update)
        {
            if self.visible_assistant_update(ui).is_none() {
                self.platform.notify_assistant(update);
            }
            self.last_assistant_alert = Some(update.to_owned());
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
            "done" => ("", false),
            "stopped" => ("已停止回复。", false),
            "error" => ("执行失败。可以在原对话查看原因。", true),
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
                .position(|definition| definition.id == provider)
                .unwrap_or(0) as i32
        };
        let active_before = setting_provider(ui.get_default_provider());
        if !preserve_edits || ui.get_default_provider() == provider_index(&self.state.default) {
            let index = provider_index(provider);
            if ui.get_default_provider() != index || force {
                ui.set_model_key("".into());
                ui.set_model_base_url("".into());
                ui.set_custom_model(false);
                ui.set_default_effort_edited(false);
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
        let active = setting_provider(ui.get_default_provider());
        if compatible(active)
            && (!preserve_edits
                || active != active_before
                || ui.get_default_compatible_model() == self.state.models.get(active))
        {
            ui.set_default_compatible_model(models.get(active).into());
        }
    }

    fn disconnect(&mut self, ui: &MainWindow) {
        self.stash_composer(ui);
        self.replies.connect(None);
        self.replies_refresh = false;
        self.state = State::default();
        self.gallery = None;
        self.pending_thumbnail = None;
        self.model_catalogs.clear();
        self.cloud_codex = CloudCodex::default();
        self.next_cloud_poll = Instant::now();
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
        self.reveal_draft(ui);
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
        ui.set_connection_label("未连接中枢".into());
        self.render(ui);
    }

    fn clear_search(&mut self, ui: &MainWindow) {
        self.search_query = None;
        self.search_offset = None;
        self.search_hits.clear();
        ui.set_search_text("".into());
        ui.set_search_done(false);
        ui.set_search_in_project(false);
        render_search(ui, &self.state, &[], false);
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
    selected(PROVIDERS, index).map_or("deepseek", |definition| definition.id)
}

fn compatible(provider: &str) -> bool {
    model_providers::get(provider)
        .is_some_and(|definition| matches!(definition.route, Route::Compatible(_)))
}

fn selected_model(ui: &MainWindow, provider: &str) -> slint::SharedString {
    match provider {
        "minimax" => ui.get_default_minimax(),
        "codex" => ui.get_default_codex(),
        "deepseek" => ui.get_default_deepseek(),
        _ => ui.get_default_compatible_model(),
    }
}

fn set_selected_model(ui: &MainWindow, provider: &str, model: &str) {
    match provider {
        "minimax" => ui.set_default_minimax(model.into()),
        "codex" => ui.set_default_codex(model.into()),
        "deepseek" => ui.set_default_deepseek(model.into()),
        _ => ui.set_default_compatible_model(model.into()),
    }
}

fn composer_provider(index: i32) -> &'static str {
    index
        .checked_sub(1)
        .and_then(|index| selected(PROVIDERS, index))
        .map_or("", |definition| definition.id)
}

fn notice(ui: &MainWindow, label: &str, alert: bool) {
    ui.set_notice(label.into());
    ui.set_alert(alert);
}
