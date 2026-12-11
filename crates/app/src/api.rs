use crate::platform::{InputFile, Platform, Settings};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    write::EncoderWriter,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use reqwest::blocking::{Body, Client, RequestBuilder, Response};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{StatusCode, Url};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use zeroize::Zeroizing;

const MAX_INPUT: u64 = 12 * 1024 * 1024;
const MAX_MATERIAL: u64 = 256 * 1024 * 1024;
const MAX_STATE: u64 = 64 * 1024 * 1024;
const MAX_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PREVIEW_PIXELS: u64 = 8 * 1024 * 1024;

#[derive(Default, Deserialize, PartialEq)]
pub(crate) struct State {
    #[serde(default)]
    pub cursor: Option<String>,
    pub projects: Vec<Project>,
    pub materials: Vec<Material>,
    pub devices: Vec<Device>,
    #[serde(default)]
    pub provider_icons: BTreeMap<String, String>,
    #[serde(default)]
    pub clients: Vec<ClientDevice>,
    pub jobs: Vec<Job>,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub models: Models,
    #[serde(default)]
    pub model_efforts: BTreeMap<String, String>,
    #[serde(default)]
    pub model_presets: ModelPresets,
    #[serde(default)]
    pub connections: Option<BTreeMap<String, ModelConnection>>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub dot: Option<Dot>,
    #[serde(default)]
    pub assistant_followups: Vec<Followup>,
    #[serde(default)]
    pub notices: Option<Vec<Notice>>,
    #[serde(default)]
    pub conversations: Option<Vec<Conversation>>,
}

impl State {
    pub fn conversation_project(&self, id: &str) -> Option<&str> {
        if self.dot.as_ref().is_some_and(|dot| dot.conversation == id) {
            return Some("");
        }
        if let Some(conversation) = self
            .conversations
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|conversation| conversation.id == id)
        {
            return Some(conversation.project.as_deref().unwrap_or_default());
        }
        self.jobs
            .iter()
            .find(|job| job.conversation == id)
            .map(|job| job.project.as_deref().unwrap_or_default())
    }

    pub fn conversation_archived(&self, id: &str) -> Option<bool> {
        self.conversations
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|conversation| conversation.id == id)
            .map(|conversation| conversation.archived)
            .or_else(|| {
                self.jobs
                    .iter()
                    .find(|job| job.conversation == id)
                    .map(|job| job.archived)
            })
    }

    pub fn recent_conversation(&self, project: &str, archived: bool) -> Option<&str> {
        let is_assistant = |id: &str| self.dot.as_ref().is_some_and(|dot| dot.conversation == id);
        if let Some(conversations) = &self.conversations {
            return conversations
                .iter()
                .find(|thread| {
                    !is_assistant(&thread.id)
                        && thread.project.as_deref().unwrap_or_default() == project
                        && thread.archived == archived
                })
                .map(|thread| thread.id.as_str());
        }
        self.jobs
            .iter()
            .find(|job| {
                !is_assistant(&job.conversation)
                    && job.project.as_deref().unwrap_or_default() == project
                    && job.archived == archived
            })
            .map(|job| job.conversation.as_str())
    }

    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|item| item == feature)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum StateUpdate {
    Delta { cursor: String, patch: StatePatch },
    Full(State),
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct StatePatch {
    projects: Option<Vec<Project>>,
    materials: Option<Vec<Material>>,
    devices: Option<Vec<Device>>,
    provider_icons: Option<BTreeMap<String, String>>,
    clients: Option<Vec<ClientDevice>>,
    jobs: Option<Vec<Job>>,
    pub default: Option<String>,
    pub models: Option<Models>,
    model_efforts: Option<BTreeMap<String, String>>,
    model_presets: Option<ModelPresets>,
    features: Option<Vec<String>>,
    #[serde(deserialize_with = "present")]
    connections: Option<Option<BTreeMap<String, ModelConnection>>>,
    #[serde(deserialize_with = "present")]
    dot: Option<Option<Dot>>,
    assistant_followups: Option<Vec<Followup>>,
    #[serde(deserialize_with = "present")]
    notices: Option<Option<Vec<Notice>>>,
    #[serde(deserialize_with = "present")]
    conversations: Option<Option<Vec<Conversation>>>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl StatePatch {
    pub fn apply(self, state: &mut State) -> bool {
        let mut changed = false;
        macro_rules! replace_sections {
            ($($field:ident),+ $(,)?) => {$(
                if let Some(value) = self.$field && value != state.$field {
                    state.$field = value;
                    changed = true;
                }
            )+};
        }
        replace_sections!(
            projects,
            materials,
            devices,
            provider_icons,
            clients,
            jobs,
            default,
            models,
            model_efforts,
            model_presets,
            features,
            connections,
            dot,
            assistant_followups,
            notices,
            conversations,
        );
        changed
    }
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Conversation {
    pub id: String,
    #[serde(default)]
    pub project: Option<String>,
    pub archived: bool,
}

#[derive(Deserialize)]
pub(crate) struct SearchPage {
    pub results: Vec<SearchHit>,
    pub next_offset: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct SearchHit {
    pub kind: String,
    pub id: String,
    pub project: Option<String>,
    pub conversation: Option<String>,
    pub title: String,
    pub excerpt: String,
    pub archived: bool,
    pub material: Option<String>,
    pub sha: Option<String>,
    #[serde(default)]
    pub revision: Option<u64>,
}

#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct ReferenceInput {
    pub kind: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    pub excerpt: String,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct JobReference {
    pub kind: String,
    pub id: String,
    pub project: Option<String>,
    pub conversation: Option<String>,
    pub title: String,
    pub excerpt: String,
    pub revision: Option<u64>,
    pub sha: Option<String>,
    pub url: Option<String>,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Dot {
    pub conversation: String,
    pub unread: Option<String>,
    pub unread_conversation: Option<String>,
}

impl Dot {
    pub(crate) fn unread_update(&self) -> Option<(&str, &str)> {
        Some((
            self.unread.as_deref()?,
            self.unread_conversation
                .as_deref()
                .unwrap_or(&self.conversation),
        ))
    }
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Followup {
    pub conversation: String,
    pub status: String,
    pub next_check: Option<f64>,
    pub last_check: Option<f64>,
    pub last_result: Option<String>,
    pub detail: Option<String>,
    pub check_id: Option<String>,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Notice {
    pub id: String,
    pub project: String,
    pub material: Option<String>,
    pub name: String,
    pub sha: String,
    pub excerpt: String,
    #[serde(default)]
    pub source_kind: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Models {
    pub deepseek: String,
    pub minimax: String,
    pub codex: String,
    #[serde(flatten)]
    extra: BTreeMap<String, String>,
}

#[derive(Default, Deserialize, PartialEq)]
pub(crate) struct ModelPresets {
    pub default: String,
    pub items: Vec<ModelPreset>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
pub(crate) struct ModelPreset {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
}

#[derive(Default, Deserialize, PartialEq)]
pub(crate) struct ModelConnection {
    pub configured: bool,
    #[serde(default)]
    pub base_url: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ModelCatalog {
    pub ids: Vec<String>,
    pub source: String,
    #[serde(default)]
    pub efforts: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
pub(crate) struct CloudCodexModel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub default: bool,
}

#[derive(Deserialize, Default)]
pub(crate) struct CloudCodex {
    pub worker: String,
    pub models: Vec<CloudCodexModel>,
    pub phase: String,
    pub code: String,
    pub attempt: Option<String>,
    #[serde(default)]
    pub direct: bool,
    #[serde(default)]
    pub legacy: bool,
    #[serde(default)]
    pub revocation_unconfirmed: bool,
    pub authorization_url: Option<String>,
}

impl CloudCodex {
    pub fn pending(&self) -> bool {
        matches!(self.phase.as_str(), "waiting" | "verify" | "exchanging")
    }
}

impl Models {
    pub(crate) fn get(&self, provider: &str) -> &str {
        match provider {
            "deepseek" => &self.deepseek,
            "minimax" => &self.minimax,
            "codex" => &self.codex,
            _ => self.extra.get(provider).map_or("", String::as_str),
        }
    }
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Project {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "bool_or_number")]
    pub ai_write: bool,
}

fn bool_or_number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Boolean {
        Bool(bool),
        Integer(u8),
    }

    Ok(match Boolean::deserialize(deserializer)? {
        Boolean::Bool(value) => value,
        Boolean::Integer(value) => value != 0,
    })
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Material {
    pub id: String,
    pub project: String,
    pub name: String,
    #[serde(default)]
    pub sha: String,
    pub bytes: u64,
    pub revision: u64,
    pub status: String,
    #[serde(default)]
    pub text_length: u64,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Device {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub registered: bool,
    #[serde(default)]
    pub started: bool,
    #[serde(default)]
    pub caps: Vec<String>,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub custom_icon: String,
}

impl Device {
    pub fn supports(&self, capability: &str) -> bool {
        self.caps.iter().any(|value| value == capability)
    }
}

#[derive(Deserialize)]
pub(crate) struct DeviceCapabilities {
    pub device: String,
    pub online: bool,
    pub checked_at: Option<f64>,
    pub platform: String,
    pub architecture: String,
    #[serde(default)]
    pub hardware_model: String,
    pub cpu_threads: u32,
    pub capabilities: Vec<DeviceCapability>,
}

#[derive(Deserialize)]
pub(crate) struct DeviceCapability {
    pub id: String,
    pub label: String,
    pub alias: String,
    pub enabled: bool,
    pub available: bool,
    pub verified: bool,
    pub detail: String,
}

#[derive(Serialize)]
pub(crate) struct CapabilityChange {
    pub capability: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct ClientDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub online: bool,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct ChatAttachment {
    pub id: String,
    pub name: String,
    pub image: bool,
    pub text_length: u64,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Job {
    #[serde(default)]
    pub extra_attachments: Vec<ChatAttachment>,
    pub id: String,
    pub conversation: String,
    pub project: Option<String>,
    #[serde(default)]
    pub dot_project: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub operation: Option<String>,
    #[serde(default)]
    pub handoff_step: Option<u8>,
    pub prompt: String,
    pub target: String,
    pub status: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_log: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub filename: Option<String>,
    #[serde(default)]
    pub attachment_pending: bool,
    #[serde(default)]
    pub attachment_text_length: u64,
    #[serde(default)]
    pub attachment_excerpt: String,
    pub message: Option<String>,
    pub actual_model: Option<String>,
    #[serde(default)]
    pub actual_effort: String,
    #[serde(default)]
    pub request_node: Option<String>,
    #[serde(default)]
    pub failure_code: Option<String>,
    #[serde(default)]
    pub recovery_hint: String,
    #[serde(default)]
    pub can_retry_elsewhere: bool,
    #[serde(default)]
    pub retried_as: Option<String>,
    pub pages: Option<u16>,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub outputs: Vec<Source>,
    #[serde(default)]
    pub saved_parts: Vec<SavedPart>,
    #[serde(default)]
    pub references: Vec<JobReference>,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct SavedPart {
    pub project: String,
    pub part: String,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Source {
    pub id: String,
    pub name: String,
    pub sha: String,
    pub revision: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct MaterialHistory {
    pub versions: Vec<MaterialVersion>,
    pub uses: Vec<MaterialUse>,
    pub produced_by: Vec<MaterialUse>,
}

impl MaterialHistory {
    pub(crate) fn cited_version(
        &self,
        revision: Option<u64>,
        sha: &str,
    ) -> Option<&MaterialVersion> {
        if revision.is_none() && sha.is_empty() {
            return None;
        }
        self.versions.iter().find(|version| {
            revision.is_none_or(|number| version.revision == number)
                && (sha.is_empty() || version.sha == sha)
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct MaterialVersion {
    pub revision: u64,
    pub name: String,
    pub sha: String,
    pub bytes: u64,
    pub actor: String,
    pub created: f64,
}

#[derive(Deserialize)]
pub(crate) struct MaterialUse {
    pub job: String,
    pub conversation: String,
    pub prompt: String,
    pub revision: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct ProjectTimeline {
    pub events: Vec<ProjectEvent>,
    pub before: Option<f64>,
    pub next_offset: Option<u32>,
}

#[derive(Deserialize)]
pub(crate) struct ProjectEvent {
    pub kind: String,
    pub id: String,
    pub conversation: Option<String>,
    pub title: String,
    pub detail: Option<String>,
    pub created: f64,
}

#[derive(Deserialize)]
pub(crate) struct ExternalSources {
    pub sources: Vec<ExternalSource>,
}

#[derive(Deserialize)]
pub(crate) struct ExternalSource {
    pub id: String,
    pub url: String,
    pub last_checked: Option<f64>,
    pub last_error: Option<String>,
}

pub(crate) struct Error {
    pub status: Option<StatusCode>,
    pub message: String,
}

impl Error {
    pub fn unauthorized(&self) -> bool {
        self.status == Some(StatusCode::UNAUTHORIZED)
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self {
            status: None,
            message,
        }
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        let message = if error.is_timeout() {
            "连接超时。请检查网络后重试。"
        } else if error.is_connect() {
            "无法连接中心。请检查中心地址、网络和 HTTPS 证书。"
        } else {
            "与中心通信失败。请稍后重试。"
        };
        message.into()
    }
}

struct LoopbackDns;

impl Resolve for LoopbackDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let local: Vec<_> = addresses
                .filter(|address| address.ip().to_canonical().is_loopback())
                .collect();
            if local.is_empty() {
                return Err(io::Error::other("localhost resolved to no loopback address").into());
            }
            Ok(Box::new(local.into_iter()) as Addrs)
        })
    }
}

fn center_url(raw: &str) -> Result<Url, Error> {
    let raw = raw.trim();
    let mut url = Url::parse(raw).map_err(|_| "请输入有效的中心完整地址。")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("中心地址不能包含凭据、查询参数或片段。".into());
    }
    let host = url.host_str().ok_or("中心地址缺少主机名或 IP。")?;
    match url.scheme() {
        "https" => {}
        "http"
            if host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.to_canonical().is_loopback()) => {}
        _ => return Err("远程中心请使用 HTTPS 地址。本机可使用 HTTP 回环地址。".into()),
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

pub(crate) fn connection_code(raw: &str) -> Option<Result<Settings, Error>> {
    let encoded = raw.trim().strip_prefix("ct-connect-v1:")?;
    Some((|| {
        let invalid = || Error::from("连接码不完整。请重新复制中心提供的连接码。");
        if encoded.is_empty() || encoded.len() > 8192 {
            return Err(invalid());
        }
        let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?);
        let settings: Settings = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        center_url(&settings.url)?;
        if !valid_token(settings.token.trim()) {
            return Err(invalid());
        }
        Ok(settings)
    })())
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 1024 && token.bytes().all(|byte| byte.is_ascii_graphic())
}

pub(crate) struct Connection {
    url: Url,
    authorization: HeaderValue,
    client: Client,
}

pub(crate) enum UploadField {
    Material,
    Attachment,
}

impl Connection {
    pub fn new(settings: &Settings) -> Result<Self, Error> {
        let url = center_url(&settings.url)?;
        let token = settings.token.trim();
        if !valid_token(token) {
            return Err("请输入有效的管理凭据。".into());
        }
        let value = Zeroizing::new(format!("Bearer {token}"));
        let mut authorization = HeaderValue::from_str(&value).map_err(|_| "管理凭据格式无效。")?;
        authorization.set_sensitive(true);
        let mut client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(45));
        if url.scheme() == "http" {
            client = client.dns_resolver(Arc::new(LoopbackDns));
        }
        Ok(Self {
            url,
            authorization,
            client: client.build()?,
        })
    }

    pub fn draft_scope(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(self.url.as_str());
        hash.update([0]);
        hash.update(self.authorization.as_bytes());
        format!("{:x}", hash.finalize())
    }

    #[cfg(windows)]
    pub(crate) fn executor_server(&self) -> &str {
        self.url.as_str().trim_end_matches('/')
    }

    pub fn verify(&self, client_id: Option<&str>, qa: bool) -> Result<State, Error> {
        #[derive(Deserialize)]
        struct Health {
            service: String,
            protocol: u16,
            ok: bool,
            #[serde(default)]
            qa: bool,
        }

        let mut response = self.request_builder("GET", &["api", "health"])?.send()?;
        if response.status() == StatusCode::NOT_FOUND {
            response = self
                .request_builder("GET", &["api", "v1", "health"])?
                .send()?;
        }
        match response.status() {
            StatusCode::OK => {
                let health: Health = read_json(response)?;
                if !matches!(health.service.as_str(), "crafting-table" | "antou")
                    || health.protocol != 1
                    || !health.ok
                {
                    return Err("中心的协议版本与此应用不兼容。".into());
                }
                if health.qa != qa {
                    return Err(if qa {
                        "验收版需要验收中枢提供的连接码。"
                    } else {
                        "该地址是验收中枢，请使用工作台验收版。"
                    }
                    .into());
                }
            }
            StatusCode::NOT_FOUND if qa => return Err("未识别到验收中枢。".into()),
            StatusCode::NOT_FOUND => {}
            _ => {
                checked(response)?;
            }
        }
        read_json(checked(self.state_request(client_id)?.send()?)?)
    }

    pub(crate) fn replies(&self, cursor: Option<&str>) -> Result<crate::replies::Updates, Error> {
        let mut request = self
            .request("GET", &["api", "replies"])?
            .timeout(Duration::from_secs(20));
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
        }
        read_json(checked(request.send()?)?)
    }

    pub(crate) fn activity(
        &self,
        conversation: &str,
        view: &str,
        revision: &str,
    ) -> Result<crate::activity::Snapshot, Error> {
        let response = checked(
            self.request("GET", &["api", "conversations", conversation, "activity"])?
                .query(&[("view", view), ("revision", revision)])
                .timeout(Duration::from_secs(3))
                .send()?,
        )?;
        serde_json::from_reader(response.take(crate::activity::MAX_BODY))
            .map_err(|_| "无法读取执行画面列表。".into())
    }

    pub(crate) fn subagents(
        &self,
        conversation: &str,
    ) -> Result<crate::activity::AgentList, Error> {
        let response = checked(
            self.request("GET", &["api", "conversations", conversation, "subagents"])?
                .timeout(Duration::from_secs(3))
                .send()?,
        )?;
        serde_json::from_reader(response.take(crate::activity::MAX_AGENTS_BODY))
            .map_err(|_| "无法读取子代理列表。".into())
    }

    fn state_request(
        &self,
        client_id: Option<&str>,
    ) -> Result<reqwest::blocking::RequestBuilder, Error> {
        let request = self
            .request("GET", &["api", "state"])?
            .timeout(Duration::from_secs(12));
        let platform = match std::env::consts::OS {
            "windows" => "windows",
            "android" => "android",
            _ => "desktop",
        };
        Ok(match client_id {
            Some(id) => request.query(&[("client", id), ("platform", platform)]),
            None => request,
        })
    }

    pub fn state(
        &self,
        cursor: Option<&str>,
        client_id: Option<&str>,
    ) -> Result<StateUpdate, Error> {
        let request = self.state_request(client_id)?;
        let Some(cursor) = cursor else {
            return read_json(checked(request.send()?)?).map(StateUpdate::Full);
        };
        let response = checked(request.query(&[("cursor", cursor)]).send()?)?;
        match read_json(response) {
            Ok(update) => Ok(update),
            Err(_) => self.state(None, None),
        }
    }

    pub fn get<T: DeserializeOwned>(&self, path: &[&str]) -> Result<T, Error> {
        read_json(checked(self.request("GET", path)?.send()?)?)
    }

    pub fn project_timeline(
        &self,
        project: &str,
        before: Option<f64>,
        offset: u32,
        focus: Option<&str>,
    ) -> Result<ProjectTimeline, Error> {
        let offset = offset.to_string();
        let before = before.map(|time| time.to_string());
        let mut query = vec![("offset", offset.as_str())];
        if let Some(before) = before.as_deref() {
            query.push(("before", before));
        }
        if let Some(focus) = focus {
            query.push(("focus", focus));
        }
        let response = self
            .request("GET", &["api", "projects", project, "timeline"])?
            .query(&query)
            .send()?;
        read_json(checked(response)?)
    }

    pub fn preview(
        &self,
        job: &str,
        page: u16,
        original: bool,
        thumbnail: bool,
        modern: bool,
    ) -> Result<(SharedPixelBuffer<Rgba8Pixel>, Option<u16>), Error> {
        let request = if modern {
            let source = if original { "attachment" } else { "result" };
            self.request("GET", &["api", "previews", job, source, &page.to_string()])?
                .query(&[("thumbnail", thumbnail)])
        } else {
            let filename = format!("page-{page:04}.png");
            self.request("GET", &["api", "artifacts", job, &filename])?
        };
        let timeout = if thumbnail { 4 } else { 20 };
        request_preview(request, timeout)
    }

    pub fn pdf_preview(
        &self,
        path: &[&str],
        page: u16,
        thumbnail: bool,
    ) -> Result<(SharedPixelBuffer<Rgba8Pixel>, Option<u16>), Error> {
        let page = page.to_string();
        let path: Vec<_> = path.iter().copied().chain(["preview", &page]).collect();
        let request = self
            .request("GET", &path)?
            .query(&[("thumbnail", thumbnail)]);
        request_preview(request, if thumbnail { 8 } else { 20 })
    }

    pub fn image_preview(&self, path: &[&str]) -> Result<SharedPixelBuffer<Rgba8Pixel>, Error> {
        let response = checked(
            self.request("GET", path)?
                .timeout(Duration::from_secs(20))
                .send()?,
        )?;
        let bytes = read_preview_bytes(response)?;
        let failed = "无法预览这张图片，可下载原件查看。";
        let mut reader = ImageReader::new(io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| failed)?;
        let mut limits = Limits::default();
        limits.max_alloc = Some(MAX_PREVIEW_PIXELS * 8);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().map_err(|_| failed)?;
        let (width, height) = decoder.dimensions();
        if u64::from(width) * u64::from(height) > MAX_PREVIEW_PIXELS {
            return Err("图片分辨率超过预览上限，可下载原件查看。".into());
        }
        let orientation = decoder.orientation();
        let mut image = DynamicImage::from_decoder(decoder).map_err(|_| failed)?;
        if let Ok(orientation) = orientation {
            image.apply_orientation(orientation);
        }
        let rgba = image.into_rgba8();
        let mut buffer = SharedPixelBuffer::new(rgba.width(), rgba.height());
        buffer.make_mut_bytes().copy_from_slice(rgba.as_raw());
        Ok(buffer)
    }

    pub fn attachment_text(&self, job: &str) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct PreviewText {
            text: String,
        }
        let file: PreviewText = self.get(&["api", "jobs", job, "attachment-text"])?;
        Ok(file.text)
    }

    pub fn text_preview(&self, path: &[&str]) -> Result<String, Error> {
        const LIMIT: usize = 128 * 1024;
        let mut preview = Vec::new();
        checked(self.request("GET", path)?.send()?)?
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut preview)
            .map_err(|_| "无法读取文件预览。")?;
        let shortened = preview.len() > LIMIT;
        preview.truncate(LIMIT);
        let mut text = String::from_utf8_lossy(&preview).into_owned();
        if shortened {
            text.push_str("\n\n… 下载可查看完整文件。");
        }
        Ok(text)
    }

    pub fn model_catalog(&self, provider: &str) -> Result<ModelCatalog, Error> {
        self.get(&["api", "connections", provider, "models"])
    }

    pub fn cloud_codex(&self, method: &str, attempt: Option<&str>) -> Result<CloudCodex, Error> {
        let scope = ["api", "codex"];
        let cancel = ["api", "codex", attempt.unwrap_or_default()];
        let path = if attempt.is_some() {
            cancel.as_slice()
        } else {
            scope.as_slice()
        };
        let response = self
            .request(method, path)?
            .timeout(Duration::from_secs(5))
            .send()?;
        read_json(checked(response)?)
    }

    pub fn start_chatgpt_login(&self, port: u16) -> Result<CloudCodex, Error> {
        let response = self
            .request("POST", &["api", "codex", "login"])?
            .json(&json!({ "port": port }))
            .send()?;
        read_json(checked(response)?)
    }

    pub fn finish_chatgpt_login(&self, attempt: &str, body: &Value) -> Result<(), Error> {
        checked(
            self.request("PUT", &["api", "codex", "login", attempt])?
                .timeout(Duration::from_secs(50))
                .json(body)
                .send()?,
        )?;
        Ok(())
    }

    pub fn cancel_chatgpt_login(&self, attempt: &str) -> Result<CloudCodex, Error> {
        let response = self
            .request("DELETE", &["api", "codex", "login", attempt])?
            .timeout(Duration::from_secs(5))
            .send()?;
        read_json(checked(response)?)
    }

    pub fn refresh_chatgpt_models(&self) -> Result<CloudCodex, Error> {
        let response = self
            .request("POST", &["api", "codex", "models"])?
            .timeout(Duration::from_secs(35))
            .send()?;
        read_json(checked(response)?)
    }

    pub fn end_chatgpt_session(&self) -> Result<CloudCodex, Error> {
        let response = self
            .request("DELETE", &["api", "codex", "login"])?
            .timeout(Duration::from_secs(15))
            .send()?;
        read_json(checked(response)?)
    }

    pub fn save_model_connection(
        &self,
        provider: &str,
        key: &str,
        base_url: Option<&str>,
    ) -> Result<ModelConnection, Error> {
        #[derive(Serialize)]
        struct Update<'a> {
            key: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            base_url: Option<&'a str>,
        }
        let response = self
            .request("POST", &["api", "connections", provider])?
            .json(&Update { key, base_url })
            .send()?;
        read_model_connection(response)
    }

    pub fn remove_model_connection(&self, provider: &str) -> Result<ModelConnection, Error> {
        let response = self
            .request("DELETE", &["api", "connections", provider])?
            .send()?;
        read_model_connection(response)
    }

    pub fn search(
        &self,
        query: &str,
        project: Option<&str>,
        offset: u64,
    ) -> Result<SearchPage, Error> {
        let offset = offset.to_string();
        let mut parameters = vec![("q", query), ("offset", &offset), ("limit", "20")];
        if let Some(project) = project {
            parameters.push(("project", project));
        }
        let response = checked(
            self.request("GET", &["api", "search"])?
                .query(&parameters)
                .send()?,
        )?;
        read_json(response)
    }

    pub fn device_capabilities(
        &self,
        device: &str,
        change: Option<&CapabilityChange>,
    ) -> Result<DeviceCapabilities, Error> {
        let path = ["api", "devices", device, "capabilities"];
        let response = match change {
            Some(change) => self.request("POST", &path)?.json(change).send()?,
            None => self.request("GET", &path)?.send()?,
        };
        read_json(checked(response)?)
    }

    pub fn post(&self, path: &[&str], value: &Value) -> Result<(), Error> {
        checked(self.request("POST", path)?.json(value).send()?)?;
        Ok(())
    }

    pub fn post_response<T: DeserializeOwned>(
        &self,
        path: &[&str],
        value: &Value,
    ) -> Result<T, Error> {
        read_json(checked(self.request("POST", path)?.json(value).send()?)?)
    }

    pub fn delete_project(&self, id: &str) -> Result<(), Error> {
        checked(self.request("DELETE", &["api", "projects", id])?.send()?)?;
        Ok(())
    }

    pub fn put_material(
        &self,
        project: &str,
        id: &str,
        revision: Option<u64>,
        mut file: PreparedFile,
    ) -> Result<(), Error> {
        let size = file
            .content
            .metadata()
            .map_err(|_| "无法读取原件大小。")?
            .len();
        let revision = revision.map(|value| value.to_string());
        let mut query = vec![("name", file.name.as_str())];
        if let Some(revision) = revision.as_deref() {
            query.push(("revision", revision));
        }
        file.content.rewind().map_err(|_| "无法读取暂存原件。")?;
        checked(
            self.request(
                "PUT",
                &["api", "projects", project, "materials", id, "content"],
            )?
            .query(&query)
            .timeout(Duration::from_secs(300))
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(Body::sized(file.content, size))
            .send()?,
        )?;
        Ok(())
    }

    pub fn put_attachment_original(&self, job: &str, file: File) -> Result<(), Error> {
        let size = file.metadata().map_err(|_| "无法读取暂存原图。")?.len();
        checked(
            self.request("PUT", &["api", "jobs", job, "attachment", "content"])?
                .timeout(Duration::from_secs(90))
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(Body::sized(file, size))
                .send()?,
        )?;
        Ok(())
    }

    pub fn post_file(
        &self,
        platform: &dyn Platform,
        path: &[&str],
        fields: Value,
        field: UploadField,
        file: &mut PreparedFile,
    ) -> Result<(), Error> {
        let mut body = platform
            .temporary_file()
            .map_err(|_| "无法创建上传临时文件。")?;
        let mut prefix = serde_json::to_vec(&fields).map_err(|_| "无法生成上传请求。")?;
        if prefix.pop() != Some(b'}') {
            return Err("无法生成上传请求。".into());
        }
        let ending: &[u8] = match field {
            UploadField::Material => {
                prefix.extend_from_slice(b",\"data\":\"");
                b"\"}"
            }
            UploadField::Attachment => {
                prefix.extend_from_slice(b",\"attachment\":{\"name\":");
                serde_json::to_writer(&mut prefix, &file.name).map_err(|_| "无法生成上传请求。")?;
                prefix.extend_from_slice(b",\"data\":\"");
                b"\"}}"
            }
        };
        body.write_all(&prefix)
            .map_err(|_| "无法写入上传临时文件。")?;
        encode_file(&mut body, file)?;
        body.write_all(ending)
            .map_err(|_| "无法写入上传临时文件。")?;
        self.post_upload(path, body)
    }

    pub fn post_attachments(
        &self,
        platform: &dyn Platform,
        fields: Value,
        files: &mut [(&str, PreparedFile)],
    ) -> Result<(), Error> {
        let total = files
            .iter()
            .try_fold(0u64, |size, (_, file)| {
                file.content
                    .metadata()
                    .map(|metadata| size + metadata.len())
            })
            .map_err(|_| "无法读取暂存原件。")?;
        if total > MAX_INPUT {
            return Err("一条消息的附件合计不能超过 12 MiB。大文件可上传到项目资料后引用。".into());
        }
        let mut body = platform
            .temporary_file()
            .map_err(|_| "无法创建上传临时文件。")?;
        let mut prefix = serde_json::to_vec(&fields).map_err(|_| "无法生成上传请求。")?;
        if prefix.pop() != Some(b'}') {
            return Err("无法生成上传请求。".into());
        }
        let write_error = |_| "无法写入上传临时文件。";
        body.write_all(&prefix).map_err(write_error)?;
        for (index, (id, file)) in files.iter_mut().enumerate() {
            let start: &[u8] = match index {
                0 => b",\"attachment\":",
                1 => b",\"additional_attachments\":[",
                _ => b",",
            };
            body.write_all(start).map_err(write_error)?;
            let mut header = serde_json::to_vec(&json!({"id":id,"name":file.name}))
                .map_err(|_| "无法生成上传请求。")?;
            header.pop();
            body.write_all(&header).map_err(write_error)?;
            body.write_all(b",\"data\":\"").map_err(write_error)?;
            encode_file(&mut body, file)?;
            body.write_all(b"\"}").map_err(write_error)?;
        }
        body.write_all(b"]}").map_err(write_error)?;
        self.post_upload(&["api", "jobs"], body)
    }

    fn post_upload(&self, path: &[&str], mut body: File) -> Result<(), Error> {
        let length = body.stream_position().map_err(|_| "无法读取上传长度。")?;
        body.rewind().map_err(|_| "无法读取上传临时文件。")?;
        let response = self
            .request("POST", path)?
            .timeout(Duration::from_secs(180))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::sized(body, length))
            .send()?;
        checked(response)?;
        Ok(())
    }

    pub fn download(
        &self,
        platform: &dyn Platform,
        path: &[&str],
        name: &str,
    ) -> Result<bool, Error> {
        let response = checked(
            self.request("GET", path)?
                .timeout(Duration::from_secs(300))
                .send()?,
        )?;
        let mut download = platform
            .temporary_file()
            .map_err(|_| "无法创建下载临时文件。")?;
        let content_length = response.content_length();
        let written = io::copy(&mut response.take(MAX_MATERIAL + 1), &mut download)
            .map_err(|_| "下载未完整，请重新下载。")?;
        if written > MAX_MATERIAL || content_length.is_some_and(|length| length != written) {
            return Err("原件超过下载限制或传输不完整。".into());
        }
        let Some(mut dest) = platform.pick_output(name)? else {
            return Ok(false);
        };
        download.rewind().map_err(|_| "无法读取暂存原件。")?;
        io::copy(&mut download, &mut dest)
            .and_then(|_| dest.flush())
            .map_err(|_| "无法保存文件。请检查可用存储空间和写入权限。")?;
        Ok(true)
    }

    fn request(&self, method: &str, path: &[&str]) -> Result<RequestBuilder, Error> {
        Ok(self
            .request_builder(method, path)?
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone()))
    }

    fn request_builder(&self, method: &str, path: &[&str]) -> Result<RequestBuilder, Error> {
        let mut url = self.url.clone();
        url.path_segments_mut()
            .map_err(|_| "中心地址无效。")?
            .pop_if_empty()
            .extend(path);
        let method =
            reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| "请求方法无效。")?;
        Ok(self.client.request(method, url))
    }
}

fn encode_file(body: &mut File, file: &mut PreparedFile) -> Result<(), Error> {
    let mut encoder = EncoderWriter::new(body, &STANDARD);
    file.content.rewind().map_err(|_| "无法读取暂存原件。")?;
    io::copy(&mut file.content, &mut encoder).map_err(|_| "无法编码上传文件。")?;
    encoder.finish().map_err(|_| "无法编码上传文件。")?;
    Ok(())
}

fn request_preview(
    request: RequestBuilder,
    timeout: u64,
) -> Result<(SharedPixelBuffer<Rgba8Pixel>, Option<u16>), Error> {
    let response = checked(request.timeout(Duration::from_secs(timeout)).send()?)?;
    let pages = response
        .headers()
        .get("x-crafting-table-pages")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok());
    let bytes = read_preview_bytes(response)?;
    Ok((decode_preview(&bytes)?, pages))
}

fn read_preview_bytes(response: Response) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    response
        .take(MAX_PREVIEW_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取图片预览。")?;
    if bytes.len() as u64 > MAX_PREVIEW_BYTES {
        return Err("图片超过预览上限，可下载原件查看。".into());
    }
    Ok(bytes)
}

pub(crate) fn decode_preview(bytes: &[u8]) -> Result<SharedPixelBuffer<Rgba8Pixel>, Error> {
    let failed = "无法预览这张 PNG 页图。";
    let mut decoder = png::Decoder::new(io::Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: (MAX_PREVIEW_PIXELS * 4) as usize,
    });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|_| failed)?;
    let (width, height) = reader.info().size();
    if u64::from(width) * u64::from(height) > MAX_PREVIEW_PIXELS {
        return Err("页图分辨率超过预览上限，可保存到设备查看。".into());
    }
    let mut decoded = vec![0; reader.output_buffer_size().ok_or(failed)?];
    let info = reader.next_frame(&mut decoded).map_err(|_| failed)?;
    let mut image = SharedPixelBuffer::new(info.width, info.height);
    let destination = image.make_mut_bytes();
    let data = &decoded[..info.buffer_size()];
    let channels = info.color_type.samples();
    for (pixel, source) in destination
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(data.chunks_exact(channels))
    {
        *pixel = match source {
            [gray] => [*gray, *gray, *gray, 255],
            [gray, alpha] => [*gray, *gray, *gray, *alpha],
            [r, g, b] => [*r, *g, *b, 255],
            [r, g, b, alpha] => [*r, *g, *b, *alpha],
            _ => return Err(failed.into()),
        };
    }
    Ok(image)
}

fn read_model_connection(response: Response) -> Result<ModelConnection, Error> {
    let status = response.status();
    if status.is_success() {
        return read_json(response);
    }
    // Credential write responses can echo rejected input. Only surface the status.
    let message = match status {
        StatusCode::UNAUTHORIZED => "管理凭据无效或已撤销，请重新登录。",
        StatusCode::FORBIDDEN => "中心拒绝了此次模型连接更新，请核对管理权限。",
        StatusCode::NOT_FOUND => "当前中心无法管理这个模型连接，请检查中心版本。",
        StatusCode::CONFLICT => "模型连接已变化，请同步后重试。",
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
            "中心未接受这次配置，请核对密钥格式。"
        }
        _ => "中心未能更新模型连接，请稍后重试。",
    };
    Err(Error {
        status: Some(status),
        message: message.into(),
    })
}

fn checked(response: Response) -> Result<Response, Error> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let message = if status == StatusCode::UNAUTHORIZED {
        "管理凭据无效或已撤销，请重新登录。".to_owned()
    } else if status.is_redirection() {
        "中心返回了重定向。请填写中心的直接地址。".to_owned()
    } else {
        #[derive(Deserialize)]
        struct Problem {
            error: String,
        }
        serde_json::from_reader::<_, Problem>(response.take(8192))
            .ok()
            .map(|problem| problem.error.chars().take(500).collect())
            .unwrap_or_else(|| format!("中心未完成操作（HTTP {}）。", status.as_u16()))
    };
    Err(Error {
        status: Some(status),
        message,
    })
}

fn read_json<T: DeserializeOwned>(response: Response) -> Result<T, Error> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_STATE)
    {
        return Err("中心返回的记录超过此版本的读取限制。".into());
    }
    serde_json::from_reader(io::BufReader::new(response.take(MAX_STATE)))
        .map_err(|_| "无法读取中心返回的记录。请核对中心版本。".into())
}

pub(crate) struct PreparedFile {
    pub name: String,
    content: File,
}

impl PreparedFile {
    pub fn duplicate(&self) -> Result<Self, Error> {
        Ok(Self {
            name: self.name.clone(),
            content: self
                .content
                .try_clone()
                .map_err(|_| "该附件已不可用，请重新选择。")?,
        })
    }

    pub fn original(&self) -> io::Result<File> {
        let mut file = self.content.try_clone()?;
        file.rewind()?;
        Ok(file)
    }

    pub fn new(platform: &dyn Platform, source: InputFile) -> Result<Self, Error> {
        Self::with_limit(platform, source, MAX_INPUT)
    }

    pub fn material(
        platform: &dyn Platform,
        source: InputFile,
        streaming: bool,
    ) -> Result<Self, Error> {
        Self::with_limit(
            platform,
            source,
            if streaming { MAX_MATERIAL } else { MAX_INPUT },
        )
    }

    fn with_limit(platform: &dyn Platform, source: InputFile, limit: u64) -> Result<Self, Error> {
        if source.name.is_empty()
            || source.name.chars().count() > 220
            || source.name.contains(['/', '\\'])
            || source.name.chars().any(char::is_control)
            || matches!(source.name.as_str(), "." | "..")
        {
            return Err("请选择使用有效文件名的原件。".into());
        }
        let mut content = platform
            .temporary_file()
            .map_err(|_| "无法创建文件暂存区。")?;
        let size = io::copy(&mut source.read.take(limit + 1), &mut content)
            .map_err(|_| "无法读取选中的文件。")?;
        if size > limit {
            return Err(format!("原件大小超过单文件 {} MiB 限制。", limit / (1024 * 1024)).into());
        }
        Ok(Self {
            name: source.name,
            content,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cited_material_resolves_the_saved_revision_and_checksum() {
        let mut history = MaterialHistory::default();
        for (revision, sha) in [(3, "current"), (2, "cited"), (1, "older")] {
            history.versions.push(MaterialVersion {
                revision,
                name: "测量数据.txt".into(),
                sha: sha.into(),
                bytes: 12,
                actor: "owner".into(),
                created: 0.,
            });
        }
        assert_eq!(history.cited_version(Some(2), "cited").unwrap().revision, 2);
        assert_eq!(history.cited_version(None, "cited").unwrap().revision, 2);
        assert_eq!(history.cited_version(Some(2), "").unwrap().revision, 2);
        assert!(history.cited_version(Some(2), "current").is_none());
        assert!(history.cited_version(Some(4), "cited").is_none());
        assert!(history.cited_version(None, "").is_none());
    }

    #[test]
    fn state_delta_preserves_unmentioned_sections_and_removes_explicit_nulls() {
        let full = serde_json::json!({
            "cursor":"first", "features":["state_cursor"],
            "projects":[{"id":"p","name":"Work"}],"materials":[],
            "devices":[{"id":"center","online":true}], "jobs":[],
            "conversations":[{"id":"archived","archived":true}],
            "default":"deepseek"
        });
        let StateUpdate::Full(mut state) = serde_json::from_value(full).unwrap() else {
            panic!("expected a complete snapshot");
        };
        let update = serde_json::json!({"cursor":"second","patch":{
            "devices":[{"id":"center","online":false}], "conversations":null
        }});
        let StateUpdate::Delta { cursor, patch } = serde_json::from_value(update).unwrap() else {
            panic!("expected a delta");
        };
        assert_eq!(cursor, "second");
        assert!(patch.apply(&mut state));
        assert!(!state.devices[0].online);
        assert!(state.conversations.is_none());
        assert_eq!(state.projects[0].name, "Work");
        assert_eq!(state.default, "deepseek");
        let empty: StatePatch = serde_json::from_str("{}").unwrap();
        assert!(!empty.apply(&mut state));
    }

    #[test]
    fn center_urls_allow_https_or_http_loopback() {
        for raw in [
            "http://localhost:8765",
            "http://127.0.0.1:8765",
            "http://[::1]:8765",
            "http://[::ffff:127.0.0.1]:8765",
            "https://sync.example.com/worktable",
            "https://203.0.113.10:8443",
            "https://[2001:db8::10]",
            "https://192.168.1.2",
        ] {
            assert!(center_url(raw).is_ok(), "{raw}");
        }
        for raw in [
            "http://192.168.1.2",
            "http://203.0.113.10",
            "http://[2001:db8::10]",
            "http://sync.example.com",
            "https://u:p@sync.example.com",
            "https://sync.example.com/?key=abc",
            "https://sync.example.com/#key",
            "",
        ] {
            assert!(center_url(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn connection_probe_rejects_other_environment_before_sending_credentials() {
        use std::{
            io::{BufRead, BufReader},
            net::TcpListener,
            thread,
        };

        for (client_qa, server_qa) in [(true, false), (false, true)] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                {
                    let mut request = BufReader::new(&socket);
                    let mut line = String::new();
                    request.read_line(&mut line).unwrap();
                    assert!(line.starts_with("GET /api/health "));
                    loop {
                        line.clear();
                        assert!(request.read_line(&mut line).unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
                    }
                }
                let mut body =
                    serde_json::json!({"ok":true,"service":"crafting-table","protocol":1});
                if server_qa {
                    body["qa"] = true.into();
                }
                let body = body.to_string();
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let connection = Connection::new(&Settings {
                url: format!("http://{address}"),
                token: "local-verification-fixture".into(),
            })
            .unwrap_or_else(|error| panic!("{}", error.message));
            let error = connection.verify(None, client_qa).err().unwrap();
            assert!(error.message.contains("验收中枢"));
            server.join().unwrap();
        }
    }

    #[test]
    fn connection_codes_use_the_same_tls_and_credential_rules() {
        let code = |url, token| {
            let payload = serde_json::json!({"url":url, "token":token});
            format!(
                "ct-connect-v1:{}",
                URL_SAFE_NO_PAD.encode(payload.to_string())
            )
        };
        let pair = code("https://sync.example.com", "sample-owner-key");
        let pair = connection_code(&format!(" {pair}\n"))
            .and_then(Result::ok)
            .unwrap();
        assert_eq!(pair.url, "https://sync.example.com");
        assert_eq!(pair.token, "sample-owner-key");
        assert!(connection_code("sample-owner-key").is_none());
        assert!(connection_code("ct-connect-v1:bad!").unwrap().is_err());
        for (url, token) in [
            ("http://sync.example.com", "owner"),
            ("https://sync.example.com/?token=owner", "owner"),
            ("https://sync.example.com", "bad token"),
        ] {
            assert!(connection_code(&code(url, token)).unwrap().is_err());
        }
        assert!(
            connection_code(&code("http://127.0.0.1:8765", "owner"))
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn project_resume_uses_canonical_assignment_and_archive_filter() {
        let state: State = serde_json::from_value(serde_json::json!({
            "projects":[], "materials":[], "devices":[], "jobs":[],
            "conversations":[
                {"id":"archived", "project":"work", "archived":true},
                {"id":"other", "project":"elsewhere", "archived":false},
                {"id":"current", "project":"work", "archived":false},
                {"id":"older", "project":"work", "archived":false}
            ]
        }))
        .unwrap();
        assert_eq!(state.recent_conversation("work", false), Some("current"));
        assert_eq!(state.recent_conversation("work", true), Some("archived"));
        assert_eq!(state.recent_conversation("elsewhere", true), None);
        assert_eq!(state.conversation_archived("archived"), Some(true));
    }
}
