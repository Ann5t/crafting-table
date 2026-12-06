use crate::api::{
    Connection, Error, ExternalSources, MaterialHistory, PreparedFile, ProjectTimeline,
    ReferenceInput, SearchPage, State, StateUpdate, UploadField,
};
use crate::{Platform, Settings};
use serde_json::json;
use sha2::{Digest, Sha256};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, PartialEq)]
pub(crate) struct Draft {
    pub prompt: String,
    pub project: Option<String>,
    pub conversation: Option<String>,
    pub target: String,
    pub provider: String,
    pub model: String,
    pub attachment: Option<AttachmentKind>,
    pub manage_files: bool,
    pub codex_session: Option<String>,
    pub research: Option<ResearchOrder>,
    pub references: Vec<ReferenceInput>,
}

impl Draft {
    pub fn retry_key(&self) -> Option<String> {
        if self.attachment.is_some() || self.research.is_some() || !self.references.is_empty() {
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
            &self.codex_session,
        ))
        .ok()?;
        Some(format!("{:x}", Sha256::digest(request)))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum AttachmentKind {
    Chat,
    PdfConversion,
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
    Save(Zeroizing<String>),
    Clear,
    Grant(Vec<String>),
}

pub(crate) enum ExternalSourceChange {
    Add(String),
    Remove(String),
}

pub(crate) enum Command {
    Restore {
        url: Option<String>,
    },
    Connect(Settings),
    SignOut(String),
    Refresh(Option<String>),
    PickAttachment(AttachmentKind),
    Submit(Box<Submission>),
    CreateProject {
        name: String,
        id: String,
    },
    Upload {
        project: String,
        previous: Option<(String, u64)>,
        streaming: bool,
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
        deepseek: String,
        minimax: String,
        codex: Option<String>,
    },
    ChangeModelConnection {
        provider: &'static str,
        change: ModelConnectionChange,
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
    PreviewPage {
        job: String,
        page: u16,
    },
    RetryJob {
        previous: String,
        id: String,
    },
    AssignConversation {
        id: String,
        project: String,
    },
    ReadExternalSources(String),
    ChangeExternalSource {
        project: String,
        change: ExternalSourceChange,
    },
    CreateWatch {
        project: String,
        phrase: String,
    },
    ArchiveNotice {
        id: String,
        archived: bool,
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
        snapshot: Option<(State, String)>,
        notice: Option<Error>,
    },
    SignedOut(Option<String>),
    Snapshot(StateUpdate),
    Attached {
        name: String,
        kind: AttachmentKind,
    },
    Submitted {
        id: String,
        conversation: String,
    },
    CreatedProject(String),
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
    PagePreview {
        page: u16,
        image: SharedPixelBuffer<Rgba8Pixel>,
    },
    Retried(String),
    AssignedConversation {
        id: String,
        project: String,
    },
    ExternalSources {
        project: String,
        sources: ExternalSources,
    },
    ExternalSourcesChanged {
        project: String,
        message: &'static str,
    },
    CreatedWatch,
    Search {
        query: SearchQuery,
        offset: u64,
        page: SearchPage,
    },
    Changed(&'static str),
    Downloaded,
    Cancelled,
}

pub(crate) struct Worker<'a> {
    platform: &'a dyn Platform,
    connection: Option<Connection>,
    attachment: Option<(AttachmentKind, PreparedFile)>,
}

impl<'a> Worker<'a> {
    pub(crate) fn new(platform: &'a dyn Platform) -> Self {
        Self {
            platform,
            connection: None,
            attachment: None,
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
                let state = connection.verify()?;
                settings.url = settings.url.trim().to_owned();
                let url = settings.url.clone();
                let warning = self.platform.store_settings(&settings).err();
                let scope = connection.draft_scope();
                self.connection = Some(connection);
                self.attachment = None;
                Ok(Event::Link {
                    url,
                    saved: warning.is_none(),
                    notice: warning.map(Error::from),
                    snapshot: Some((state, scope)),
                })
            }
            Command::SignOut(url) => {
                self.connection = None;
                self.attachment = None;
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
                    self.attachment = None;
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
                    snapshot: None,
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
            let state = connection.verify()?;
            let scope = connection.draft_scope();
            self.connection = Some(connection);
            self.attachment = None;
            return Ok(Event::Link {
                url,
                saved: true,
                snapshot: Some((state, scope)),
                notice: None,
            });
        }
        if !saved {
            return Ok(Event::Link {
                url,
                saved,
                snapshot: None,
                notice: None,
            });
        }
        match Connection::new(&settings).and_then(|connection| {
            let state = connection.verify()?;
            Ok((connection, state))
        }) {
            Ok((connection, state)) => {
                let scope = connection.draft_scope();
                self.connection = Some(connection);
                Ok(Event::Link {
                    url,
                    saved,
                    snapshot: Some((state, scope)),
                    notice: None,
                })
            }
            Err(error) => Ok(Event::Link {
                url,
                saved,
                snapshot: None,
                notice: Some(error),
            }),
        }
    }

    fn execute_connected(
        &mut self,
        command: Command,
        progress: &dyn Fn(&'static str),
    ) -> Result<Event, Error> {
        let connection = self.connection.as_ref().ok_or("请先连接工作台中心。")?;
        match command {
            Command::Refresh(cursor) => Ok(Event::Snapshot(connection.state(cursor.as_deref())?)),
            Command::PickAttachment(kind) => {
                let pdf = kind == AttachmentKind::PdfConversion;
                let Some(source) = self.platform.pick_input(pdf)? else {
                    return Ok(Event::Cancelled);
                };
                progress("正在读取所选附件…");
                let file = PreparedFile::new(self.platform, source, pdf)?;
                let name = file.name.clone();
                self.attachment = Some((kind, file));
                Ok(Event::Attached { name, kind })
            }
            Command::Submit(submission) => {
                let fields = &submission.draft;
                let mut value = json!({
                    "id": submission.id,
                    "kind": if fields.attachment == Some(AttachmentKind::PdfConversion) {
                        "pdf"
                    } else if fields.research.is_some() {
                        "research"
                    } else {
                        "chat"
                    },
                    "prompt": fields.prompt,
                    "project": fields.project,
                    "conversation": fields.conversation,
                    "target": fields.target,
                    "provider": fields.provider,
                    "model": fields.model,
                    "manage_files": fields.manage_files
                });
                if let Some(session) = &fields.codex_session {
                    value["session"] = json!(session);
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
                if let Some(kind) = fields.attachment {
                    let (_, file) = self
                        .attachment
                        .as_mut()
                        .filter(|(selected, _)| *selected == kind)
                        .ok_or("该附件已不可用，请重新选择。")?;
                    let field = match kind {
                        AttachmentKind::PdfConversion => {
                            value["filename"] = json!(file.name);
                            UploadField::Pdf
                        }
                        AttachmentKind::Chat => UploadField::ChatAttachment,
                    };
                    progress("正在上传附件并提交任务…");
                    connection.post_file(self.platform, &["api", "jobs"], value, field, file)?;
                } else {
                    connection.post(&["api", "jobs"], &value)?;
                }
                self.attachment = None;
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
            Command::Upload {
                project,
                previous,
                streaming,
            } => {
                let Some(source) = self.platform.pick_input(false)? else {
                    return Ok(Event::Cancelled);
                };
                progress("正在读取所选资料…");
                let mut file = PreparedFile::material(self.platform, source, streaming)?;
                let id = previous
                    .as_ref()
                    .map_or_else(|| Uuid::new_v4().to_string(), |(id, _)| id.clone());
                let revision = previous.as_ref().map(|(_, revision)| *revision);
                progress("正在上传资料…");
                if streaming {
                    connection.put_material(&project, &id, revision, file)?;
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
                    )?;
                }
                Ok(match previous {
                    Some((id, _)) => Event::MaterialReplaced { project, id },
                    None => Event::Changed("资料已上传。"),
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
                deepseek,
                minimax,
                codex,
            } => {
                let mut models = json!({"deepseek":deepseek,"minimax":minimax});
                if let Some(codex) = codex {
                    models["codex"] = json!(codex);
                }
                connection.post(
                    &["api", "config"],
                    &json!({"default":provider,"models":models}),
                )?;
                Ok(Event::Changed("模型设置已保存。"))
            }
            Command::ChangeModelConnection { provider, change } => {
                let message = match change {
                    ModelConnectionChange::Save(key) => {
                        connection.update_model_connection(provider, Some(key.as_str()), None)?;
                        "模型密钥已保存到中心。"
                    }
                    ModelConnectionChange::Clear => {
                        connection.remove_model_connection(provider)?;
                        "中心保存的密钥及设备授权已清除。"
                    }
                    ModelConnectionChange::Grant(devices) => {
                        connection.update_model_connection(provider, None, Some(&devices))?;
                        "执行设备授权已更新。"
                    }
                };
                Ok(Event::Changed(message))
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
            Command::PreviewPage { job, page } => {
                let image = connection.preview_png(&job, page)?;
                Ok(Event::PagePreview { page, image })
            }
            Command::RetryJob { previous, id } => {
                #[derive(serde::Deserialize)]
                struct RetryReceipt {
                    id: String,
                }
                let receipt: RetryReceipt = connection.post_response(
                    &["api", "jobs", &previous, "retry"],
                    &json!({"id":id,"confirmed":true}),
                )?;
                Ok(Event::Retried(receipt.id))
            }
            Command::AssignConversation { id, project } => {
                connection.post(
                    &["api", "conversations", &id, "project"],
                    &json!({"project":project}),
                )?;
                Ok(Event::AssignedConversation { id, project })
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
            Command::CreateWatch { project, phrase } => {
                connection.post(
                    &["api", "projects", &project, "watches"],
                    &json!({"phrase": phrase}),
                )?;
                Ok(Event::CreatedWatch)
            }
            Command::ArchiveNotice { id, archived } => {
                connection.post(
                    &["api", "notices", &id, "archive"],
                    &json!({"archived": archived}),
                )?;
                Ok(Event::Changed(if archived {
                    "线索已归档。"
                } else {
                    "线索已恢复。"
                }))
            }
            Command::ArchiveConversation { id, archived } => {
                connection.post(
                    &["api", "conversations", &id, "archive"],
                    &json!({"archived": archived}),
                )?;
                Ok(Event::Changed(if archived {
                    "对话已归档。可在最近对话的归档列表继续。"
                } else {
                    "对话已恢复。"
                }))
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
