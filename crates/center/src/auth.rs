use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use anyhow::{Context, Result, bail};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::{Host, Url};

use crate::error::Problem;

pub(crate) fn token<const N: usize>() -> io::Result<String> {
    let mut random = [0; N];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

pub(crate) fn hash(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub(crate) fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub(crate) fn equal(left: &[u8], right: &[u8]) -> bool {
    bool::from(left.ct_eq(right))
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, value) = headers.get(AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !value.is_empty() && value.len() <= 256)
        .then_some(value)
}

pub(crate) fn device_id(value: &str) -> crate::error::Result<&str> {
    if value.is_empty()
        || value.len() > 50
        || value == "auto"
        || value
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    {
        return Err(Problem::bad(
            "设备 ID 需为 1 至 50 位字母、数字、下划线或连字符。",
        ));
    }
    Ok(value)
}

pub(crate) fn device_unauthorized() -> Problem {
    Problem::new(StatusCode::UNAUTHORIZED, "设备凭据无效。")
}

#[derive(Clone)]
pub(crate) struct Device {
    pub(crate) id: String,
    pub(crate) hash: String,
}

impl Device {
    pub(crate) fn authenticate(&self, db: &Connection) -> crate::error::Result<()> {
        let saved = db
            .query_row("SELECT hash FROM devices WHERE id=?1", [&self.id], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        if !saved.is_some_and(|saved| equal(saved.as_bytes(), self.hash.as_bytes())) {
            return Err(device_unauthorized());
        }
        Ok(())
    }
}

pub(crate) fn checked_url(raw: &str, local_only: bool) -> Result<String> {
    let url = Url::parse(raw).context("中心地址无效。")?;
    let loopback = match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
    {
        bail!("远程节点连接需要 HTTPS，本机连接可使用 HTTP。");
    }
    if local_only && !loopback {
        bail!("center 设备需连接本机中心地址。");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

pub(crate) fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    private_dir(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(data)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn owner_hash(path: &Path) -> Result<[u8; 32]> {
    let key = match fs::read_to_string(path) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let key = token::<32>()?;
            match write_new(path, key.as_bytes()) {
                Ok(()) => key,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    fs::read_to_string(path)?
                }
                Err(error) => return Err(error).context("无法创建设备管理凭据。"),
            }
        }
        Err(error) => return Err(error).context("无法读取管理凭据文件。"),
    };
    let key = key.trim();
    if !(32..=256).contains(&key.len())
        || !key.bytes().all(|character| character.is_ascii_graphic())
    {
        bail!("管理凭据文件不完整。");
    }
    Ok(hash(key.as_bytes()))
}
