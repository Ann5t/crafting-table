use crate::api::{
    CapabilityChange, CloudCodex, Connection, DeviceCapabilities, Error, ExternalSources,
    MaterialHistory, ModelCatalog, ModelPreset, Models, PreparedFile, ProjectTimeline,
    ReferenceInput, SearchPage, State, StateUpdate, UploadField,
};
use crate::image_upload::{self, Originals};
use crate::{InputFile, LocalRecord, MAX_IMPORTED_FILES, Platform, Settings};
use serde_json::json;
use sha2::{Digest, Sha256};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(not(target_os = "android"))]
use std::{fs::File, path::PathBuf};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, PartialEq)]
pub(crate) struct Draft {
    pub prompt: String,
    pub project: Option<String>,
    pub conversation: Option<String>,
    pub target: String,
    pub workspace_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub automatic_model: bool,
    pub effort: String,
    pub attachments: Vec<DraftAttachment>,
    pub manage_files: bool,
    pub research: Option<ResearchOrder>,
    pub references: Vec<ReferenceInput>,
}

impl Draft {
    pub fn retry_key(&self) -> Option<String> {
        if !self.attachments.is_empty() || self.research.is_some() || !self.references.is_empty() {
            return None;
        }
        let request = serde_json::to_vec(&(
            &self.prompt,
            &self.project,
            &self.conversation,
            &self.target,
            &self.provider,
            &self.model,
            self.manage_files,
            // Preserve the retry key for drafts already staged without a manual session.
            Option::<&str>::None,
        ))
        .ok()?;
        let mut digest = Sha256::new();
        digest.update(request);
        if !self.effort.is_empty() {
            digest.update([1]);
            digest.update(&self.effort);
        }
        if let Some(workspace) = &self.workspace_id {
            digest.update([2]);
            digest.update(workspace);
        }
        if self.automatic_model {
            digest.update([3]);
        }
        Some(format!("{:x}", digest.finalize()))
    }
}

#[derive(Clone)]
pub(crate) struct DraftAttachment(Arc<StagedAttachment>);

struct StagedAttachment {
    id: String,
    name: String,
    file: Mutex<PreparedFile>,
    image_preview: Option<image_upload::StagedImage>,
}

impl DraftAttachment {
    pub fn new(file: PreparedFile, image_preview: Option<image_upload::StagedImage>) -> Self {
        Self(Arc::new(StagedAttachment {
            id: Uuid::new_v4().to_string(),
            name: file.name.clone(),
            file: Mutex::new(file),
            image_preview,
        }))
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn thumbnail(&self) -> slint::Image {
        self.0
            .image_preview
            .as_ref()
            .map_or_else(slint::Image::default, |image| {
                slint::Image::from_rgba8(image.thumbnail.clone())
            })
    }
}

impl PartialEq for DraftAttachment {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct ResearchOrder {
    pub operation: &'static str,
    pub input: Option<(String, u64)>,
}

#[derive(Clone)]
pub(crate) struct Submission {
    pub id: String,
    pub draft: Draft,
}

#[derive(Clone, PartialEq)]
pub(crate) struct SearchQuery {
    pub text: String,
    pub project: Option<String>,
}

pub(crate) enum ModelConnectionChange {
    Save {
        key: Zeroizing<String>,
        base_url: Option<String>,
    },
    Clear,
}

pub(crate) enum PresetChange {
    Save(ModelPreset),
    Default(String),
    Remove(String),
}

pub(crate) enum ExternalSourceChange {
    Add(String),
    Remove(String),
}

pub(crate) enum AttachmentInput {
    Picker,
    Camera,
    Photos,
    #[cfg(not(target_os = "android"))]
    Paths(Vec<PathBuf>),
    Streams(Vec<InputFile>),
}

impl AttachmentInput {
    fn open(self, platform: &dyn Platform, maximum: usize) -> Result<Vec<InputFile>, Error> {
        match self {
            Self::Picker => Ok(platform.pick_inputs(maximum > 1)?),
            Self::Camera => Ok(platform.take_photo()?.into_iter().collect()),
            Self::Photos => Ok(platform.pick_photos(maximum)?),
            Self::Streams(files) => Ok(files),
            #[cfg(not(target_os = "android"))]
            Self::Paths(paths) => paths
                .into_iter()
                .map(|path| {
                    let error = "无法读取拖入的文件。";
                    if !path.metadata().is_ok_and(|metadata| metadata.is_file()) {
                        return Err("请选择一个文件。".into());
                    }
                    let file = File::open(&path).map_err(|_| error)?;
                    let name = path
                        .file_name()
                        .ok_or(error)?
                        .to_string_lossy()
                        .into_owned();
                    Ok(InputFile {
                        name,
                        read: Box::new(file),
                    })
                })
                .collect(),
        }
    }
}

pub(crate) enum Command {
    Restore {
        url: Option<String>,
    },
    Connect(Settings),
    SignOut(String),
    Refresh(Option<String>, Option<String>),
    #[cfg(windows)]
    EnableLocalExecutor,
    Attach {
        input: AttachmentInput,
        limit: usize,
    },
    Submit(Box<Submission>),
    CreateProject {
        name: String,
        id: String,
    },
    DeleteProject(String),
    Upload {
        project: String,
        previous: Option<(String, u64)>,
        streaming: bool,
        input: AttachmentInput,
    },
    Download {
        path: Vec<String>,
        name: String,
    },
    ChangeMaterial {
        project: String,
        id: String,
        revision: u64,
        action: &'static str,
        name: String,
    },
    SetAccess {
        project: String,
        granted: bool,
    },
    SaveModels {
        provider: &'static str,
        default: Option<String>,
        model: String,
        effort: Option<String>,
        legacy: Option<Models>,
    },
    ModelPreset(PresetChange),
    ReadModels(&'static str),
    ReadCloudCodex,
    StartCloudCodex {
        direct: bool,
    },
    CancelCloudCodex {
        attempt: String,
        direct: bool,
    },
    RefreshChatgptModels,
    EndChatgptSession,
    ChangeModelConnection {
        provider: &'static str,
        change: ModelConnectionChange,
    },
    RenameDevice {
        client: bool,
        id: String,
        name: String,
    },
    SaveDisplayIcon {
        provider: bool,
        id: String,
        icon: String,
    },
    DeviceCapabilities {
        device: String,
        change: Option<CapabilityChange>,
    },
    SaveChatMaterial {
        project: String,
        job: String,
        part: String,
    },
    MaterialHistory {
        project: String,
        id: String,
    },
    DownloadReference {
        project: String,
        id: String,
        sha: String,
        revision: Option<u64>,
    },
    ProjectTimeline {
        project: String,
        before: Option<f64>,
        offset: u32,
        focus: Option<String>,
    },
    RecordTimeline {
        project: String,
        id: String,
        title: String,
        detail: String,
    },
    Preview {
        job: String,
        page: u16,
        original: bool,
        thumbnail: bool,
        modern: bool,
    },
    AttachmentText(String),
    TextPreview(Vec<String>),
    ImagePreview(Vec<String>),
    PdfPreview {
        path: Vec<String>,
        page: u16,
        thumbnail: bool,
    },
    StopReply(String),
    StopSubagent(String),
    RetryJob {
        previous: String,
        id: String,
        elsewhere: bool,
    },
    SetFollowup {
        conversation: String,
        paused: bool,
    },
    CheckFollowup {
        conversation: String,
        check_id: String,
    },
    AssignConversation {
        id: String,
        project: Option<String>,
    },
    ReadExternalSources(String),
    ChangeExternalSource {
        project: String,
        change: ExternalSourceChange,
    },
    ArchiveConversation {
        id: String,
        archived: bool,
    },
    Search {
        query: SearchQuery,
        offset: u64,
    },
}

pub(crate) enum Event {
    Link {
        url: String,
        saved: bool,
        local_client: Option<String>,
        local_executor: Option<String>,
        snapshot: Option<(State, String)>,
        connection: Option<Arc<Connection>>,
        notice: Option<Error>,
    },
    SignedOut(Option<String>),
    #[cfg(windows)]
    LocalExecutorPaired(String),
    Snapshot(StateUpdate),
    Attached(Vec<DraftAttachment>),
    MaterialsUploaded {
        count: usize,
        issue: Option<Error>,
    },
    Submitted {
        id: String,
        conversation: String,
    },
    CreatedProject(String),
    DeletedProject(String),
    MaterialHistory {
        project: String,
        id: String,
        history: MaterialHistory,
    },
    MaterialReplaced {
        project: String,
        id: String,
    },
    ProjectTimeline {
        project: String,
        offset: u32,
        timeline: ProjectTimeline,
    },
    TimelineRecorded(String),
    Preview(PreviewFrame),
    AttachmentText(String),
    Retried(String),
    AssignedConversation {
        id: String,
        project: String,
    },
    ConversationArchiveChanged {
        id: String,
        archived: bool,
    },
    ExternalSources {
        project: String,
        sources: ExternalSources,
    },
    ExternalSourcesChanged {
        project: String,
        message: &'static str,
    },
    ModelCatalog {
        provider: &'static str,
        catalog: ModelCatalog,
    },
    CloudCodex(CloudCodex),
    ModelConnectionChanged {
        provider: &'static str,
        message: &'static str,
    },
    Search {
        query: SearchQuery,
        offset: u64,
        page: SearchPage,
    },
    Changed(&'static str),
    Downloaded,
    ModelsSaved,
    ModelPresetChanged(&'static str),
    DeviceRenamed,
    DeviceCapabilities {
        report: DeviceCapabilities,
        changed: bool,
    },
    Cancelled,
}

pub(crate) struct PreviewFrame {
    pub pages: Option<u16>,
    pub image: SharedPixelBuffer<Rgba8Pixel>,
}

pub(crate) fn fetch_preview(
    connection: &Connection,
    command: Command,
) -> Result<PreviewFrame, Error> {
    let (image, pages) = match command {
        Command::Preview {
            job,
            page,
            original,
            thumbnail,
            modern,
        } => connection.preview(&job, page, original, thumbnail, modern)?,
        Command::ImagePreview(path) => {
            let path: Vec<_> = path.iter().map(String::as_str).collect();
            (connection.image_preview(&path)?, None)
        }
        Command::PdfPreview {
            path,
            page,
            thumbnail,
        } => {
            let path: Vec<_> = path.iter().map(String::as_str).collect();
            connection.pdf_preview(&path, page, thumbnail)?
        }
        _ => unreachable!("only preview requests reach the preview worker"),
    };
    Ok(PreviewFrame { pages, image })
}

pub(crate) struct Worker<'a> {
    platform: &'a dyn Platform,
    connection: Option<Arc<Connection>>,
    chatgpt_login: Option<crate::chatgpt_login::Listener>,
    originals: Option<Originals>,
    client_id: Option<String>,
    last_presence: Instant,
    #[cfg(windows)]
    executor: crate::local_executor::LocalExecutor,
}

fn client_identity(platform: &dyn Platform) -> Option<String> {
    if let Some(bytes) = platform.load_local(LocalRecord::ClientIdentity).ok()? {
        return Uuid::try_parse_ascii(&bytes).ok().map(|id| id.to_string());
    }
    let id = Uuid::new_v4().to_string();
    platform
        .store_local(LocalRecord::ClientIdentity, id.as_bytes())
        .ok()?;
    Some(id)
}

impl<'a> Worker<'a> {
    pub(crate) fn new(platform: &'a dyn Platform) -> Self {
        Self {
            platform,
            connection: None,
            chatgpt_login: None,
            originals: None,
            client_id: client_identity(platform),
            last_presence: Instant::now(),
            #[cfg(windows)]
            executor: crate::local_executor::LocalExecutor::default(),
        }
    }

    pub(crate) fn execute(
        &mut self,
        command: Command,
        progress: impl Fn(&'static str),
    ) -> Result<Event, Error> {
        match command {
            Command::Restore { url } => self.restore(url),
            Command::Connect(mut settings) => {
                let connection = Connection::new(&settings)?;
                let state = connection.verify(self.client_id.as_deref(), self.platform.is_qa())?;
                settings.url = settings.url.trim().to_owned();
                let url = settings.url.clone();
                let warning = self.platform.store_settings(&settings).err();
                Ok(self.linked(
                    connection,
                    state,
                    url,
                    warning.is_none(),
                    warning.map(Error::from),
                ))
            }
            Command::SignOut(url) => {
                self.connection = None;
                self.chatgpt_login = None;
                self.originals = None;
                #[cfg(windows)]
                self.executor.stop();
                let saved = Settings {
                    url,
                    token: String::new(),
                };
                Ok(Event::SignedOut(self.platform.store_settings(&saved).err()))
            }
            command => {
                let result = self.execute_connected(command, &progress);
                if result.as_ref().is_err_and(Error::unauthorized) {
                    self.connection = None;
                    self.chatgpt_login = None;
                    self.originals = None;
                    #[cfg(windows)]
                    self.executor.stop();
                }
                result
            }
        }
    }

    fn restore(&mut self, entered_url: Option<String>) -> Result<Event, Error> {
        let stored = self.platform.load_settings()?;
        let Some(settings) = stored else {
            return if entered_url.is_some() {
                Err("请输入中心提供的管理凭据。".into())
            } else {
                Ok(Event::Link {
                    url: String::new(),
                    saved: false,
                    local_client: None,
                    local_executor: None,
                    snapshot: None,
                    connection: None,
                    notice: None,
                })
            };
        };
        let url = settings.url.trim().to_owned();
        let saved = !settings.token.is_empty();
        if let Some(entered) = entered_url {
            if entered.trim().trim_end_matches('/') != url.trim_end_matches('/') || !saved {
                return Err("请输入所填中心地址对应的管理凭据。".into());
            }
            let connection = Connection::new(&settings)?;
            let state = connection.verify(self.client_id.as_deref(), self.platform.is_qa())?;
            return Ok(self.linked(connection, state, url, true, None));
        }
        if !saved {
            return Ok(Event::Link {
                url,
                saved,
                local_client: None,
                local_executor: None,
                snapshot: None,
                connection: None,
                notice: None,
            });
        }
        match Connection::new(&settings).and_then(|connection| {
            let state = connection.verify(self.client_id.as_deref(), self.platform.is_qa())?;
            Ok((connection, state))
        }) {
            Ok((connection, state)) => Ok(self.linked(connection, state, url, saved, None)),
            Err(error) => Ok(Event::Link {
                url,
                saved,
                local_client: None,
                local_executor: None,
                snapshot: None,
                connection: None,
                notice: Some(error),
            }),
        }
    }

    fn linked(
        &mut self,
        connection: Connection,
        state: State,
        url: String,
        saved: bool,
        notice: Option<Error>,
    ) -> Event {
        let scope = connection.draft_scope();
        #[cfg(windows)]
        let (local_executor, executor_notice) =
            match self
                .executor
                .restore(&connection, &state, self.platform.is_qa())
            {
                Ok(id) => (id, None),
                Err(error) => (None, Some(error)),
            };
        #[cfg(not(windows))]
        let (local_executor, executor_notice) = (None, None);
        let connection = Arc::new(connection);
        self.chatgpt_login = None;
        self.originals = if state.supports("background_image_upload") {
            self.platform
                .image_outbox()
                .and_then(|path| Originals::start(path, connection.clone()).ok())
        } else {
            None
        };
        self.connection = Some(connection.clone());
        self.last_presence = Instant::now();
        Event::Link {
            url,
            saved,
            local_client: self.client_id.clone(),
            local_executor,
            snapshot: Some((state, scope)),
            connection: Some(connection),
            notice: notice.or(executor_notice),
        }
    }

    fn execute_connected(
        &mut self,
        command: Command,
        progress: &dyn Fn(&'static str),
    ) -> Result<Event, Error> {
        let linked = self.connection.as_ref().ok_or("请先连接工作台中心。")?;
        let connection = linked.as_ref();
        match command {
            #[cfg(windows)]
            Command::EnableLocalExecutor => Ok(Event::LocalExecutorPaired(
                self.executor.enable(connection, self.platform.is_qa())?,
            )),
            Command::Refresh(cursor, read_dot) => {
                if let Some(message) = read_dot {
                    connection.post(&["api", "dot", "read"], &json!({"message":message}))?;
                }
                let announce = self.last_presence.elapsed() >= Duration::from_secs(30);
                let client_id = self.client_id.as_deref().filter(|_| announce);
                let state = connection.state(cursor.as_deref(), client_id)?;
                if announce {
                    self.last_presence = Instant::now();
                }
                Ok(Event::Snapshot(state))
            }
            Command::RenameDevice { client, id, name } => {
                let kind = if client { "client" } else { "executor" };
                connection.post(
                    &["api", "devices", kind, &id, "name"],
                    &json!({"name":name}),
                )?;
                Ok(Event::DeviceRenamed)
            }
            Command::SaveDisplayIcon { provider, id, icon } => {
                connection.post(
                    &[
                        "api",
                        "display-icons",
                        if provider { "provider" } else { "executor" },
                        &id,
                    ],
                    &json!({"icon":icon}),
                )?;
                Ok(Event::Changed("图标已保存。"))
            }
            Command::DeviceCapabilities { device, change } => Ok(Event::DeviceCapabilities {
                report: connection.device_capabilities(&device, change.as_ref())?,
                changed: change.is_some(),
            }),
            Command::SaveChatMaterial { project, job, part } => {
                connection.post(
                    &["api", "projects", &project, "materials", "from-chat"],
                    &json!({"job":job,"part":part}),
                )?;
                Ok(Event::Changed("已加入项目资料。"))
            }
            Command::Attach { input, limit } => {
                if limit == 0 {
                    return Err(format!("这条消息最多可添加 {MAX_IMPORTED_FILES} 份附件。").into());
                }
                let sources = input.open(self.platform, limit)?;
                if sources.is_empty() {
                    return Ok(Event::Cancelled);
                }
                if sources.len() > limit {
                    return Err(format!("这条消息还可添加 {limit} 份附件。").into());
                }
                progress("正在读取所选附件…");
                let mut attachments = Vec::with_capacity(sources.len());
                for source in sources {
                    let file = PreparedFile::new(self.platform, source)?;
                    let image_preview = image_upload::preview(&file, self.originals.is_some());
                    attachments.push(DraftAttachment::new(file, image_preview));
                }
                Ok(Event::Attached(attachments))
            }
            Command::Submit(submission) => {
                let fields = &submission.draft;
                let mut value = json!({
                    "id": submission.id,
                    "kind": if fields.research.is_some() { "research" } else { "chat" },
                    "prompt": fields.prompt,
                    "project": fields.project,
                    "conversation": fields.conversation,
                    "target": fields.target,
                    "provider": fields.provider,
                    "model": fields.model,
                    "manage_files": fields.manage_files
                });
                if let Some(workspace) = &fields.workspace_id {
                    value["workspace_id"] = json!(workspace);
                }
                if fields.automatic_model {
                    value["model_auto"] = json!(true);
                }
                if !fields.effort.is_empty() {
                    value["effort"] = json!(fields.effort);
                }
                if let Some(research) = &fields.research {
                    value["operation"] = json!(research.operation);
                    if let Some((material, revision)) = &research.input {
                        value["material"] = json!(material);
                        value["revision"] = json!(revision);
                    }
                }
                if !fields.references.is_empty() {
                    value["references"] = json!(fields.references);
                }
                if fields.attachments.len() > 1 {
                    progress("正在上传附件并提交消息…");
                    let mut files = fields
                        .attachments
                        .iter()
                        .map(|attachment| {
                            let file = attachment
                                .0
                                .file
                                .lock()
                                .map_err(|_| "该附件已不可用，请重新选择。")?
                                .duplicate()?;
                            Ok((attachment.0.id.as_str(), file))
                        })
                        .collect::<Result<Vec<_>, Error>>()?;
                    connection.post_attachments(self.platform, value, &mut files)?;
                } else if let Some(attachment) = fields.attachments.first() {
                    let mut file = attachment
                        .0
                        .file
                        .lock()
                        .map_err(|_| "该附件已不可用，请重新选择。")?;
                    let prepared_preview = attachment
                        .0
                        .image_preview
                        .as_ref()
                        .and_then(|image| image.upload.as_ref());
                    let queued =
                        if let (Some(queue), Some(preview)) = (&self.originals, prepared_preview) {
                            value["attachment"] = preview.clone();
                            queue
                                .stage(&submission.id, &value, &file)
                                .ok()
                                .map(|_| queue)
                        } else {
                            None
                        };
                    if let Some(queue) = queued {
                        progress("正在发送图片…");
                        let sent = connection.post(&["api", "jobs"], &value);
                        queue.nudge();
                        sent?;
                    } else {
                        if let Some(fields) = value.as_object_mut() {
                            fields.remove("attachment");
                        }
                        progress("正在上传附件并提交任务…");
                        connection.post_file(
                            self.platform,
                            &["api", "jobs"],
                            value,
                            UploadField::Attachment,
                            &mut file,
                        )?;
                    }
                } else {
                    connection.post(&["api", "jobs"], &value)?;
                }
                Ok(Event::Submitted {
                    conversation: submission
                        .draft
                        .conversation
                        .unwrap_or_else(|| submission.id.clone()),
                    id: submission.id,
                })
            }
            Command::CreateProject { name, id } => {
                connection.post(&["api", "projects"], &json!({"id": id, "name": name}))?;
                Ok(Event::CreatedProject(id))
            }
            Command::DeleteProject(id) => {
                connection.delete_project(&id)?;
                Ok(Event::DeletedProject(id))
            }
            Command::Upload {
                project,
                previous,
                streaming,
                input,
            } => {
                let maximum = if previous.is_some() {
                    1
                } else {
                    MAX_IMPORTED_FILES
                };
                let sources = input.open(self.platform, maximum)?;
                let total = sources.len();
                if total == 0 {
                    return Ok(Event::Cancelled);
                }
                if total > crate::MAX_IMPORTED_FILES {
                    return Err(
                        format!("一次最多上传 {} 份资料。", crate::MAX_IMPORTED_FILES).into(),
                    );
                }
                let mut issue = None;
                let mut count = 0;
                progress("正在上传所选资料…");
                for source in sources {
                    let result = (|| -> Result<(), Error> {
                        let mut file = PreparedFile::material(self.platform, source, streaming)?;
                        let (id, revision) = previous.as_ref().map_or_else(
                            || (Uuid::new_v4().to_string(), None),
                            |(id, revision)| (id.clone(), Some(*revision)),
                        );
                        if streaming {
                            connection.put_material(&project, &id, revision, file)
                        } else {
                            let value = match revision {
                                Some(revision) => {
                                    json!({"action":"replace","id":id,"revision":revision,"name":file.name})
                                }
                                None => json!({"action":"upload","id":id,"name":file.name}),
                            };
                            connection.post_file(
                                self.platform,
                                &["api", "projects", &project, "materials"],
                                value,
                                UploadField::Material,
                                &mut file,
                            )
                        }
                    })();
                    match result {
                        Ok(()) => count += 1,
                        Err(error) if previous.is_some() || error.unauthorized() => {
                            return Err(error);
                        }
                        Err(error) => {
                            issue.get_or_insert(error);
                        }
                    }
                }
                Ok(match previous {
                    Some((id, _)) => Event::MaterialReplaced { project, id },
                    None => Event::MaterialsUploaded { count, issue },
                })
            }
            Command::Download { path, name } => {
                let path: Vec<_> = path.iter().map(String::as_str).collect();
                Ok(if connection.download(self.platform, &path, &name)? {
                    Event::Downloaded
                } else {
                    Event::Cancelled
                })
            }
            Command::ChangeMaterial {
                project,
                id,
                revision,
                action,
                name,
            } => {
                connection.post(
                    &["api", "projects", &project, "materials"],
                    &json!({"action": action, "id": id, "name": name, "revision": revision}),
                )?;
                Ok(Event::Changed(match action {
                    "rename" => "资料已重命名。",
                    "trash" => "资料已移到回收站。",
                    _ => "资料已恢复。",
                }))
            }
            Command::SetAccess { project, granted } => {
                connection.post(
                    &["api", "projects", &project, "access"],
                    &json!({"ai_write": granted}),
                )?;
                Ok(Event::Changed("资料权限已更新。"))
            }
            Command::SaveModels {
                provider,
                default,
                model,
                effort,
                legacy,
            } => {
                let mut models = legacy.map_or_else(
                    || json!({}),
                    |models| json!({"deepseek":models.deepseek,"minimax":models.minimax}),
                );
                models[provider] = json!(model);
                let mut body = json!({"models":models});
                if let Some(default) = default {
                    body["default"] = json!(default);
                }
                if let Some(effort) = effort {
                    body["model_efforts"][provider] = json!(effort);
                }
                connection.post(&["api", "config"], &body)?;
                Ok(Event::ModelsSaved)
            }
            Command::ModelPreset(change) => {
                let (body, message) = match change {
                    PresetChange::Save(preset) => (
                        json!({"action":"save","id":preset.id,"name":preset.name,
                               "provider":preset.provider,"model":preset.model,"effort":preset.effort}),
                        "模型方案已保存。",
                    ),
                    PresetChange::Default(id) => {
                        (json!({"action":"default","id":id}), "已设为新对话默认。")
                    }
                    PresetChange::Remove(id) => {
                        (json!({"action":"remove","id":id}), "模型方案已删除。")
                    }
                };
                connection.post(&["api", "model-presets"], &body)?;
                Ok(Event::ModelPresetChanged(message))
            }
            Command::ReadModels(provider) => Ok(Event::ModelCatalog {
                provider,
                catalog: connection.model_catalog(provider)?,
            }),
            Command::ReadCloudCodex => Ok(Event::CloudCodex(connection.cloud_codex("GET", None)?)),
            Command::RefreshChatgptModels => {
                Ok(Event::CloudCodex(connection.refresh_chatgpt_models()?))
            }
            Command::EndChatgptSession => {
                self.chatgpt_login = None;
                Ok(Event::CloudCodex(connection.end_chatgpt_session()?))
            }
            Command::StartCloudCodex { direct: true } => {
                let (status, listener) =
                    crate::chatgpt_login::Listener::start(linked.clone(), self.platform)?;
                self.chatgpt_login = Some(listener);
                Ok(Event::CloudCodex(status))
            }
            Command::StartCloudCodex { direct: false } => {
                Ok(Event::CloudCodex(connection.cloud_codex("POST", None)?))
            }
            Command::CancelCloudCodex {
                attempt,
                direct: true,
            } => {
                self.chatgpt_login = None;
                Ok(Event::CloudCodex(
                    connection.cancel_chatgpt_login(&attempt)?,
                ))
            }
            Command::CancelCloudCodex {
                attempt,
                direct: false,
            } => Ok(Event::CloudCodex(
                connection.cloud_codex("DELETE", Some(&attempt))?,
            )),
            Command::ChangeModelConnection { provider, change } => {
                let message = match change {
                    ModelConnectionChange::Save { key, base_url } => {
                        connection.save_model_connection(
                            provider,
                            key.as_str(),
                            base_url.as_deref(),
                        )?;
                        "模型密钥已保存到中心。"
                    }
                    ModelConnectionChange::Clear => {
                        connection.remove_model_connection(provider)?;
                        "中心保存的密钥已清除。"
                    }
                };
                Ok(Event::ModelConnectionChanged { provider, message })
            }
            Command::MaterialHistory { project, id } => {
                let history =
                    connection.get(&["api", "projects", &project, "materials", &id, "history"])?;
                Ok(Event::MaterialHistory {
                    project,
                    id,
                    history,
                })
            }
            Command::DownloadReference {
                project,
                id,
                sha,
                revision,
            } => {
                let history: MaterialHistory =
                    connection.get(&["api", "projects", &project, "materials", &id, "history"])?;
                let version = history
                    .versions
                    .iter()
                    .find(|version| {
                        version.sha == sha
                            && revision.is_none_or(|number| version.revision == number)
                    })
                    .ok_or("当前项目无法取回这份引用版本。")?;
                let revision = version.revision.to_string();
                Ok(
                    if connection.download(
                        self.platform,
                        &[
                            "api",
                            "projects",
                            &project,
                            "materials",
                            &id,
                            "versions",
                            &revision,
                        ],
                        &version.name,
                    )? {
                        Event::Downloaded
                    } else {
                        Event::Cancelled
                    },
                )
            }
            Command::ProjectTimeline {
                project,
                before,
                offset,
                focus,
            } => {
                let timeline =
                    connection.project_timeline(&project, before, offset, focus.as_deref())?;
                Ok(Event::ProjectTimeline {
                    project,
                    offset,
                    timeline,
                })
            }
            Command::RecordTimeline {
                project,
                id,
                title,
                detail,
            } => {
                connection.post(
                    &["api", "projects", &project, "timeline"],
                    &json!({"id":id,"title":title,"detail":detail}),
                )?;
                Ok(Event::TimelineRecorded(project))
            }
            command @ (Command::Preview { .. }
            | Command::ImagePreview(_)
            | Command::PdfPreview { .. }) => fetch_preview(connection, command).map(Event::Preview),
            Command::AttachmentText(job) => {
                Ok(Event::AttachmentText(connection.attachment_text(&job)?))
            }
            Command::TextPreview(path) => {
                let path: Vec<_> = path.iter().map(String::as_str).collect();
                Ok(Event::AttachmentText(connection.text_preview(&path)?))
            }
            Command::StopReply(job) => {
                #[derive(serde::Deserialize)]
                struct StopReceipt {
                    stopped: bool,
                }
                let receipt: StopReceipt =
                    connection.post_response(&["api", "jobs", &job, "stop"], &json!({}))?;
                Ok(Event::Changed(if receipt.stopped {
                    "已停止回复。"
                } else {
                    "这条回复已结束。"
                }))
            }
            Command::StopSubagent(id) => {
                connection.post(&["api", "subagents", &id, "stop"], &json!({}))?;
                Ok(Event::Changed("正在停止子代理。"))
            }
            Command::RetryJob {
                previous,
                id,
                elsewhere,
            } => {
                #[derive(serde::Deserialize)]
                struct RetryReceipt {
                    id: String,
                }
                let mut request = json!({"id":id,"confirmed":true});
                if elsewhere {
                    request["target"] = json!("auto");
                }
                let receipt: RetryReceipt =
                    connection.post_response(&["api", "jobs", &previous, "retry"], &request)?;
                Ok(Event::Retried(receipt.id))
            }
            Command::SetFollowup {
                conversation,
                paused,
            } => {
                connection.post(
                    &["api", "assistant", "followups", &conversation],
                    &json!({"paused":paused}),
                )?;
                Ok(Event::Changed(if paused {
                    "已暂停这条对话的跟进。"
                } else {
                    "已恢复跟进。"
                }))
            }
            Command::CheckFollowup {
                conversation,
                check_id,
            } => {
                connection.post(
                    &["api", "assistant", "followups", &conversation],
                    &json!({"check_now":true,"check_id":check_id}),
                )?;
                Ok(Event::Changed("已提交复查。"))
            }
            Command::AssignConversation { id, project } => {
                connection.post(
                    &["api", "conversations", &id, "project"],
                    &json!({"project":project}),
                )?;
                Ok(Event::AssignedConversation {
                    id,
                    project: project.unwrap_or_default(),
                })
            }
            Command::ReadExternalSources(project) => {
                let sources = connection.get(&["api", "projects", &project, "sources"])?;
                Ok(Event::ExternalSources { project, sources })
            }
            Command::ChangeExternalSource { project, change } => {
                let (body, message) = match change {
                    ExternalSourceChange::Add(url) => {
                        (json!({"url":url}), "已添加获准的外部来源。")
                    }
                    ExternalSourceChange::Remove(id) => {
                        (json!({"id":id,"remove":true}), "已移除该外部来源。")
                    }
                };
                connection.post(&["api", "projects", &project, "sources"], &body)?;
                Ok(Event::ExternalSourcesChanged { project, message })
            }
            Command::ArchiveConversation { id, archived } => {
                connection.post(
                    &["api", "conversations", &id, "archive"],
                    &json!({"archived": archived}),
                )?;
                Ok(Event::ConversationArchiveChanged { id, archived })
            }
            Command::Search { query, offset } => {
                let page = connection.search(&query.text, query.project.as_deref(), offset)?;
                Ok(Event::Search {
                    query,
                    offset,
                    page,
                })
            }
            Command::Restore { .. } | Command::Connect(_) | Command::SignOut(_) => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use std::io::Cursor;

    struct PhotoPlatform {
        limit: usize,
        names: &'static [&'static str],
    }

    impl Platform for PhotoPlatform {
        fn load_local(&self, _: LocalRecord) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            Ok(None)
        }

        fn store_local(&self, _: LocalRecord, _: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn pick_inputs(&self, _: bool) -> Result<Vec<InputFile>, String> {
            panic!("the photos action must use the image-only picker");
        }

        fn pick_photos(&self, maximum: usize) -> Result<Vec<InputFile>, String> {
            assert_eq!(maximum, self.limit);
            let mut jpeg = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(RgbImage::from_pixel(4, 3, Rgb([20, 80, 45])))
                .write_to(&mut jpeg, ImageFormat::Jpeg)
                .unwrap();
            Ok(self
                .names
                .iter()
                .map(|name| InputFile {
                    name: (*name).into(),
                    read: Box::new(Cursor::new(jpeg.get_ref().clone())),
                })
                .collect())
        }

        fn pick_output(&self, _: &str) -> Result<Option<Box<dyn std::io::Write + Send>>, String> {
            unreachable!()
        }
    }

    #[test]
    fn gallery_respects_remaining_capacity_and_uses_the_draft_attachment_path() {
        for (limit, names) in [
            (2, &["第一张.jpg", "第二张.jpg"][..]),
            (1, &["最后一张.jpg"][..]),
            (1, &[][..]),
        ] {
            let platform = PhotoPlatform { limit, names };
            let mut worker = Worker::new(&platform);
            worker.connection = Some(Arc::new(
                Connection::new(&Settings {
                    url: "http://127.0.0.1:9".into(),
                    token: "photo-picker-qa".into(),
                })
                .unwrap_or_else(|error| panic!("{}", error.message)),
            ));
            let result = worker
                .execute(
                    Command::Attach {
                        input: AttachmentInput::Photos,
                        limit,
                    },
                    |_| {},
                )
                .unwrap_or_else(|error| panic!("{}", error.message));
            if names.is_empty() {
                assert!(matches!(result, Event::Cancelled));
            } else {
                let Event::Attached(files) = result else {
                    panic!("the selected photos should appear in the draft");
                };
                assert_eq!(
                    files.iter().map(DraftAttachment::name).collect::<Vec<_>>(),
                    names
                );
                assert!(files.iter().all(|file| file.thumbnail().size().width > 0));
            }
        }
    }
}
