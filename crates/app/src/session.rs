use crate::api::{Error, SearchHit, State};
use crate::view::{render, render_leads, render_materials, render_options, render_search};
use crate::worker::{Command, Draft, Event, SearchQuery, Submission, Worker};
use crate::{Action, MainWindow, NameDialog, Pane, Platform, Settings};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use uuid::Uuid;

const SYNC_INTERVAL: Duration = Duration::from_secs(5);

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
                return;
            }
            Action::Submit => {
                let Some(submission) = self.submission(ui) else {
                    return;
                };
                Command::Submit(submission)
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
            Action::Upload => Command::Upload(self.project.clone()),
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
                provider: if ui.get_default_provider() == 1 {
                    "minimax"
                } else {
                    "deepseek"
                },
                deepseek: ui.get_default_deepseek().trim().to_owned(),
                minimax: ui.get_default_minimax().trim().to_owned(),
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
        let provider = match ui.get_provider_choice() {
            1 if !pdf => "deepseek",
            2 if !pdf => "minimax",
            _ => "",
        };
        let model = if provider.is_empty() {
            String::new()
        } else {
            ui.get_override_model().trim().to_owned()
        };
        if model.chars().count() > 120 {
            notice(ui, "模型 ID 长度不能超过 120 个字符。", true);
            return None;
        }
        let draft = Draft {
            prompt,
            project: nonempty(&self.project),
            conversation: nonempty(&self.conversation),
            target,
            provider: provider.to_owned(),
            model,
            pdf,
            manage_files: ui.get_manage_files() && ui.get_allow_manage(),
        };
        let submission = match self.pending_submission.take() {
            Some(pending) if pending.draft == draft => pending,
            _ => Submission {
                id: Uuid::new_v4().to_string(),
                draft,
            },
        };
        self.pending_submission = Some(submission.clone());
        Some(submission)
    }

    fn target_id(&self, ui: &MainWindow) -> Option<&str> {
        let index = usize::try_from(ui.get_target_choice())
            .ok()?
            .checked_sub(1)?;
        self.state
            .devices
            .get(index)
            .map(|device| device.id.as_str())
    }

    fn open_chat(&mut self, ui: &MainWindow, conversation: &str) {
        self.conversation = conversation.to_owned();
        self.clear_draft(ui);
        ui.set_nav_open(false);
        ui.set_pane(Pane::Conversation);
        ui.set_trash_open(false);
        ui.set_archived_open(false);
        ui.set_watch_phrase("".into());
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
        self.project = hit.project.clone().unwrap_or_default();
        ui.set_history_archived(kind == "chat" && archived);
        self.open_chat(ui, &conversation);
        match kind {
            "material" => ui.set_pane(Pane::Materials),
            "notice" => {
                ui.set_archived_open(archived);
                ui.set_pane(Pane::Leads);
                render_leads(ui, &self.state, &self.project);
            }
            _ => {}
        }
    }

    fn clear_draft(&mut self, ui: &MainWindow) {
        self.pending_submission = None;
        ui.set_draft("".into());
        ui.set_attachment("".into());
        ui.set_override_model("".into());
        ui.set_target_choice(0);
        ui.set_provider_choice(0);
        ui.set_manage_files(false);
    }

    fn dispatch(&mut self, ui: &MainWindow, command: Command, flight: Flight) {
        if flight != Flight::Poll {
            ui.set_busy(true);
            let label = match &command {
                Command::Connect(_) | Command::Restore { .. } => "正在检查中心连接…",
                Command::Refresh => "正在同步…",
                Command::Submit(_) => "正在提交任务…",
                Command::Upload(_) => "请选择要上传的资料。",
                Command::PickPdf => "请选择要添加的 PDF。",
                Command::Download { .. } => "正在准备文件…",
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
                    render_options(ui, &self.state);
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
                    let target = self.target_id(ui);
                    let index = target
                        .and_then(|id| state.devices.iter().position(|device| device.id == id));
                    if state.default != self.state.default || state.models != self.state.models {
                        self.set_models(ui, &state);
                    }
                    self.state = state;
                    render_options(ui, &self.state);
                    ui.set_target_choice(
                        index
                            .and_then(|index| i32::try_from(index + 1).ok())
                            .unwrap_or(0),
                    );
                    render(ui, &self.state, &self.project, &self.conversation);
                }
                if flight == Flight::User {
                    notice(ui, "已同步。", false);
                }
            }
            Ok(Event::Attached(name)) => {
                ui.set_attachment(name.into());
                self.pending_submission = None;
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
        ui.set_default_provider(if state.default == "minimax" { 1 } else { 0 });
        ui.set_default_deepseek(state.models.deepseek.as_str().into());
        ui.set_default_minimax(state.models.minimax.as_str().into());
    }

    fn disconnect(&mut self, ui: &MainWindow) {
        self.state = State::default();
        self.project.clear();
        self.conversation.clear();
        self.pending_project = None;
        self.clear_draft(ui);
        self.clear_search(ui);
        ui.set_connected(false);
        ui.set_settings_open(true);
        ui.set_nav_open(false);
        ui.set_center_token("".into());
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

fn notice(ui: &MainWindow, label: &str, alert: bool) {
    ui.set_notice(label.into());
    ui.set_alert(alert);
}
