use crate::api::{Connection, Error, PreparedFile, SearchPage, State};
use crate::{Platform, Settings};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, PartialEq)]
pub(crate) struct Draft {
    pub prompt: String,
    pub project: Option<String>,
    pub conversation: Option<String>,
    pub target: String,
    pub provider: String,
    pub model: String,
    pub pdf: bool,
    pub manage_files: bool,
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

pub(crate) enum Command {
    Restore {
        url: Option<String>,
    },
    Connect(Settings),
    SignOut(String),
    Refresh,
    PickPdf,
    Submit(Submission),
    CreateProject {
        name: String,
        id: String,
    },
    Upload(String),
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
        snapshot: Option<State>,
        notice: Option<Error>,
    },
    SignedOut(Option<String>),
    Snapshot(State),
    Attached(String),
    Submitted {
        id: String,
        conversation: String,
    },
    CreatedProject(String),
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
    pdf: Option<PreparedFile>,
}

impl<'a> Worker<'a> {
    pub(crate) fn new(platform: &'a dyn Platform) -> Self {
        Self {
            platform,
            connection: None,
            pdf: None,
        }
    }

    pub(crate) fn execute(&mut self, command: Command) -> Result<Event, Error> {
        match command {
            Command::Restore { url } => self.restore(url),
            Command::Connect(mut settings) => {
                let connection = Connection::new(&settings)?;
                let state = connection.verify()?;
                settings.url = settings.url.trim().to_owned();
                let url = settings.url.clone();
                let warning = self.platform.store_settings(Some(&settings)).err();
                self.connection = Some(connection);
                self.pdf = None;
                Ok(Event::Link {
                    url,
                    saved: warning.is_none(),
                    notice: warning.map(Error::from),
                    snapshot: Some(state),
                })
            }
            Command::SignOut(url) => {
                self.connection = None;
                self.pdf = None;
                let saved = Settings {
                    url,
                    token: String::new(),
                };
                Ok(Event::SignedOut(
                    self.platform.store_settings(Some(&saved)).err(),
                ))
            }
            command => {
                let result = self.execute_connected(command);
                if result.as_ref().is_err_and(Error::unauthorized) {
                    self.connection = None;
                    self.pdf = None;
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
            self.connection = Some(connection);
            self.pdf = None;
            return Ok(Event::Link {
                url,
                saved: true,
                snapshot: Some(state),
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
                self.connection = Some(connection);
                Ok(Event::Link {
                    url,
                    saved,
                    snapshot: Some(state),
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

    fn execute_connected(&mut self, command: Command) -> Result<Event, Error> {
        let connection = self.connection.as_ref().ok_or("请先连接工作台中心。")?;
        match command {
            Command::Refresh => Ok(Event::Snapshot(connection.state()?)),
            Command::PickPdf => {
                let Some(source) = self.platform.pick_input(true)? else {
                    return Ok(Event::Cancelled);
                };
                let file = PreparedFile::new(self.platform, source, true)?;
                let name = file.name.clone();
                self.pdf = Some(file);
                Ok(Event::Attached(name))
            }
            Command::Submit(submission) => {
                let fields = &submission.draft;
                let mut value = json!({
                    "id": submission.id,
                    "kind": if fields.pdf { "pdf" } else { "chat" },
                    "prompt": fields.prompt,
                    "project": fields.project,
                    "conversation": fields.conversation,
                    "target": fields.target,
                    "provider": fields.provider,
                    "model": fields.model,
                    "manage_files": fields.manage_files
                });
                if fields.pdf {
                    let file = self
                        .pdf
                        .as_mut()
                        .ok_or("该 PDF 已不可用，请重新选择附件。")?;
                    value["filename"] = json!(file.name);
                    connection.post_file(self.platform, &["api", "jobs"], value, "pdf", file)?;
                } else {
                    connection.post(&["api", "jobs"], &value)?;
                }
                self.pdf = None;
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
            Command::Upload(project) => {
                let Some(source) = self.platform.pick_input(false)? else {
                    return Ok(Event::Cancelled);
                };
                let mut file = PreparedFile::new(self.platform, source, false)?;
                let value = json!({"action": "upload", "id": Uuid::new_v4().to_string(), "name": file.name});
                connection.post_file(
                    self.platform,
                    &["api", "projects", &project, "materials"],
                    value,
                    "data",
                    &mut file,
                )?;
                Ok(Event::Changed("资料已上传。"))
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
            } => {
                connection.post(
                    &["api", "config"],
                    &json!({"default": provider, "models": { "deepseek": deepseek, "minimax": minimax }}),
                )?;
                Ok(Event::Changed("模型设置已保存。"))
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
