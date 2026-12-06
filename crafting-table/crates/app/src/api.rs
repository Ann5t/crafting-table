use crate::platform::{InputFile, Platform, Settings};
use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use reqwest::blocking::{Body, Client, RequestBuilder, Response};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use zeroize::Zeroizing;

const MAX_INPUT: u64 = 12 * 1024 * 1024;
const MAX_DOWNLOAD: u64 = 40 * 1024 * 1024;
const MAX_STATE: u64 = 64 * 1024 * 1024;

#[derive(Default, Deserialize, PartialEq)]
pub(crate) struct State {
    pub projects: Vec<Project>,
    pub materials: Vec<Material>,
    pub devices: Vec<Device>,
    pub jobs: Vec<Job>,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub models: Models,
    #[serde(default)]
    pub watches: Option<Vec<Watch>>,
    #[serde(default)]
    pub notices: Option<Vec<Notice>>,
    #[serde(default)]
    pub conversations: Option<Vec<Conversation>>,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Conversation {
    pub id: String,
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
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Watch {
    pub id: String,
    pub project: String,
    pub phrase: String,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Notice {
    pub id: String,
    pub project: String,
    pub phrase: String,
    pub material: String,
    pub name: String,
    pub sha: String,
    pub excerpt: String,
    pub archived: bool,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Models {
    pub deepseek: String,
    pub minimax: String,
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
    pub online: bool,
    #[serde(default)]
    pub caps: Vec<String>,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Job {
    pub id: String,
    pub conversation: String,
    pub project: Option<String>,
    pub kind: String,
    pub prompt: String,
    pub target: String,
    pub status: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub filename: Option<String>,
    pub message: Option<String>,
    pub actual_model: Option<String>,
    pub provider_request: Option<String>,
    pub pages: Option<u16>,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Source {
    pub id: String,
    pub name: String,
    pub sha: String,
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
            "连接超时。请检查私网后重试。"
        } else if error.is_connect() {
            "无法建立私网连接。请检查中心地址、私网 DNS 和 HTTPS 证书。"
        } else {
            "与中心通信失败。请稍后重试。"
        };
        message.into()
    }
}

struct PrivateDns {
    loopback_only: bool,
}

impl Resolve for PrivateDns {
    fn resolve(&self, name: Name) -> Resolving {
        let loopback_only = self.loopback_only;
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let private: Vec<_> = addresses
                .filter(move |address| allowed_address(address.ip(), loopback_only))
                .collect();
            if private.is_empty() {
                return Err(io::Error::other("center DNS returned no private address").into());
            }
            Ok(Box::new(private.into_iter()) as Addrs)
        })
    }
}

fn allowed_address(ip: IpAddr, loopback_only: bool) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_loopback()
                || (!loopback_only
                    && (ip.is_private()
                        || ip.is_link_local()
                        || (a == 100 && (64..128).contains(&b))))
        }
        IpAddr::V6(ip) => {
            if let Some(ip) = ip.to_ipv4_mapped() {
                return allowed_address(ip.into(), loopback_only);
            }
            ip.is_loopback()
                || (!loopback_only && (ip.is_unique_local() || ip.is_unicast_link_local()))
        }
    }
}

fn center_url(raw: &str) -> Result<(Url, bool), Error> {
    let raw = raw.trim();
    let mut url = Url::parse(raw).map_err(|_| "请输入有效的中心完整地址。")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("中心地址不能包含凭据、查询参数或片段。".into());
    }
    let loopback_only = url.scheme() == "http";
    let host = url.host_str().ok_or("中心地址缺少主机名。")?;
    let ip = IpAddr::from_str(host.trim_matches(['[', ']'])).ok();
    match url.scheme() {
        "http"
            if host.eq_ignore_ascii_case("localhost")
                || ip.is_some_and(|ip| allowed_address(ip, true)) => {}
        "https" if ip.is_none_or(|ip| allowed_address(ip, false)) => {}
        _ => return Err("请输入私网 HTTPS 地址。本机可使用 HTTP 回环地址。".into()),
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok((url, loopback_only))
}

pub(crate) struct Connection {
    url: Url,
    authorization: HeaderValue,
    client: Client,
}

impl Connection {
    pub fn new(settings: &Settings) -> Result<Self, Error> {
        let (url, loopback_only) = center_url(&settings.url)?;
        let token = settings.token.trim();
        if token.is_empty()
            || token.len() > 1024
            || token.bytes().any(|byte| !byte.is_ascii_graphic())
        {
            return Err("请输入有效的管理凭据。".into());
        }
        let value = Zeroizing::new(format!("Bearer {token}"));
        let mut authorization = HeaderValue::from_str(&value).map_err(|_| "管理凭据格式无效。")?;
        authorization.set_sensitive(true);
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(PrivateDns { loopback_only }))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(45))
            .build()?;
        Ok(Self {
            url,
            authorization,
            client,
        })
    }

    pub fn verify(&self) -> Result<State, Error> {
        #[derive(Deserialize)]
        struct Health {
            service: String,
            protocol: u16,
            ok: bool,
        }

        let response = self.request("GET", &["api", "v1", "health"])?.send()?;
        match response.status() {
            StatusCode::OK => {
                let health: Health = read_json(response)?;
                if health.service != "antou" || health.protocol != 1 || !health.ok {
                    return Err("中心的协议版本与此应用不兼容。".into());
                }
            }
            StatusCode::NOT_FOUND => {}
            _ => {
                checked(response)?;
            }
        }
        self.state()
    }

    pub fn state(&self) -> Result<State, Error> {
        let response = checked(self.request("GET", &["api", "state"])?.send()?)?;
        read_json(response)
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

    pub fn post(&self, path: &[&str], value: &Value) -> Result<(), Error> {
        checked(self.request("POST", path)?.json(value).send()?)?;
        Ok(())
    }

    pub fn post_file(
        &self,
        platform: &dyn Platform,
        path: &[&str],
        fields: Value,
        key: &str,
        file: &mut PreparedFile,
    ) -> Result<(), Error> {
        let mut body = platform
            .temporary_file()
            .map_err(|_| "无法创建上传临时文件。")?;
        let mut prefix = serde_json::to_vec(&fields).map_err(|_| "无法生成上传请求。")?;
        if prefix.pop() != Some(b'}') {
            return Err("无法生成上传请求。".into());
        }
        let field = format!(",\"{key}\":\"");
        body.write_all(&prefix)
            .and_then(|_| body.write_all(field.as_bytes()))
            .map_err(|_| "无法写入上传临时文件。")?;
        {
            let mut encoder = EncoderWriter::new(&mut body, &STANDARD);
            file.content.rewind().map_err(|_| "无法读取暂存原件。")?;
            io::copy(&mut file.content, &mut encoder).map_err(|_| "无法编码上传文件。")?;
            encoder.finish().map_err(|_| "无法编码上传文件。")?;
        }
        body.write_all(b"\"}")
            .map_err(|_| "无法写入上传临时文件。")?;
        let length = body.stream_position().map_err(|_| "无法读取上传长度。")?;
        body.rewind().map_err(|_| "无法读取上传临时文件。")?;
        let response = self
            .request("POST", path)?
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
        let response = checked(self.request("GET", path)?.send()?)?;
        let mut download = platform
            .temporary_file()
            .map_err(|_| "无法创建下载临时文件。")?;
        let content_length = response.content_length();
        let written = io::copy(&mut response.take(MAX_DOWNLOAD + 1), &mut download)
            .map_err(|_| "下载未完整，请重新下载。")?;
        if written > MAX_DOWNLOAD || content_length.is_some_and(|length| length != written) {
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
        let mut url = self.url.clone();
        url.path_segments_mut()
            .map_err(|_| "中心地址无效。")?
            .pop_if_empty()
            .extend(path);
        let method =
            reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| "请求方法无效。")?;
        Ok(self
            .client
            .request(method, url)
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone()))
    }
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
    pub fn new(platform: &dyn Platform, source: InputFile, pdf_only: bool) -> Result<Self, Error> {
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
        let size = io::copy(&mut source.read.take(MAX_INPUT + 1), &mut content)
            .map_err(|_| "无法读取选中的文件。")?;
        if size > MAX_INPUT {
            return Err("原件大小超过单文件 12 MiB 限制。".into());
        }
        if pdf_only {
            content.rewind().map_err(|_| "无法读取选中的 PDF。")?;
            let mut header = [0_u8; 1024];
            let count = size.min(1024) as usize;
            content
                .read_exact(&mut header[..count])
                .map_err(|_| "无法读取选中的 PDF。")?;
            if !header[..count].windows(5).any(|window| window == b"%PDF-") {
                return Err("所选文件不是可识别的 PDF。".into());
            }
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
    fn center_urls_require_private_tls_or_http_loopback() {
        for raw in [
            "http://localhost:8765",
            "http://127.0.0.1:8765",
            "http://[::1]:8765",
            "https://box.example.ts.net/antou",
            "https://100.64.1.2",
        ] {
            assert!(center_url(raw).is_ok(), "{raw}");
        }
        for raw in [
            "http://192.168.1.2",
            "http://example.net",
            "https://100.128.0.1",
            "https://1.1.1.1",
            "https://[::ffff:1.1.1.1]",
            "https://u:p@node.ts.net",
            "https://node.ts.net/#key",
        ] {
            assert!(center_url(raw).is_err(), "{raw}");
        }
    }
}
