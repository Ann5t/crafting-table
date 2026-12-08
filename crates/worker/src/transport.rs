use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::{Builder, NamedTempFile};
use uuid::Uuid;

use crate::{NodeClient, net, sync_directory};

const MAX_OBJECT: u64 = 256 * 1024 * 1024;
const MAX_CHAT_IMAGE: u64 = 12 * 1024 * 1024;
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(300);

pub(super) fn copy_hashed(
    mut source: impl Read,
    mut target: impl Write,
    limit: u64,
) -> Result<(String, u64)> {
    let mut digest = Sha256::new();
    let mut length = 0;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        length += count as u64;
        ensure!(length <= limit, "传输原件超过允许的长度");
        let chunk = &buffer[..count];
        digest.update(chunk);
        target.write_all(chunk)?;
    }
    Ok((format!("{:x}", digest.finalize()), length))
}

pub(super) fn download_input(
    remote: &NodeClient,
    dir: &Path,
    identity: &Value,
    input: &Value,
) -> Result<Option<NamedTempFile>> {
    if input.is_null() || !input["data"].is_null() {
        return Ok(None);
    }
    let mut temp = Builder::new();
    let limit = if let Some(mime) = input["mime"].as_str() {
        let suffix = match mime {
            "image/jpeg" => ".jpg",
            "image/png" => ".png",
            "image/gif" => ".gif",
            "image/webp" => ".webp",
            _ => bail!("不支持的聊天图片格式"),
        };
        temp.suffix(suffix);
        MAX_CHAT_IMAGE
    } else {
        MAX_OBJECT
    };
    let length = input["bytes"]
        .as_u64()
        .filter(|bytes| *bytes <= limit)
        .context("任务输入长度无效")?;
    let expected = input["sha"].as_str().context("任务输入缺少摘要")?;
    let request = remote
        .request_builder("POST", "input")
        .timeout(TRANSFER_TIMEOUT);
    let response = net::post(request, identity)?;
    let mut file = temp.tempfile_in(dir)?;
    let (sha, bytes) = copy_hashed(response.into_reader(), file.as_file_mut(), length)?;
    ensure!(
        sha == expected && bytes == length,
        "任务输入原件的长度或摘要不符"
    );
    file.as_file_mut().flush()?;
    Ok(Some(file))
}

fn output_path(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(format!("{id}.blob"))
}

pub(super) fn save_output(
    dir: &Path,
    id: Uuid,
    mut file: NamedTempFile,
    receipt: &mut Value,
) -> Result<()> {
    ensure!(receipt["output"]["name"].is_string(), "科研产物缺少文件名");
    file.as_file_mut().rewind()?;
    let (sha, bytes) = copy_hashed(file.as_file_mut(), io::sink(), MAX_OBJECT)?;
    file.as_file().sync_all()?;
    file.persist(output_path(dir, id))?;
    sync_directory(dir)?;
    receipt["output"]["sha"] = json!(sha);
    receipt["output"]["bytes"] = json!(bytes);
    Ok(())
}

pub(super) fn stage_output(
    remote: &NodeClient,
    dir: &Path,
    id: Uuid,
    receipt: &Value,
) -> Result<()> {
    let lease = receipt["lease"]
        .as_str()
        .context("待回传的文件缺少执行租约")?;
    let output = &receipt["output"];
    let length = output["bytes"]
        .as_u64()
        .filter(|bytes| *bytes <= MAX_OBJECT)
        .context("待回传产物的长度无效")?;
    let action = format!("output/{id}");
    let status = remote
        .request_builder("GET", &action)
        .set("X-Lease", lease)
        .call();
    let staged: Value = net::read_json(net::response(status)?, 1024)?;
    if !staged.is_null() {
        return check_staged(&staged, output);
    }
    let file = File::open(output_path(dir, id)).context("待回传的产物原件无法读取")?;
    ensure!(file.metadata()?.len() == length, "待回传产物的长度已变化");
    let request = remote
        .request_builder("PUT", &action)
        .timeout(TRANSFER_TIMEOUT)
        .set("X-Lease", lease)
        .set("Content-Type", "application/octet-stream")
        .set("Content-Length", &length.to_string());
    let response = net::response(request.send(file.take(length)))?;
    let staged: Value = net::read_json(response, 1024)?;
    check_staged(&staged, output)
}

fn check_staged(staged: &Value, output: &Value) -> Result<()> {
    ensure!(
        staged["ignored"] == true
            || (staged["sha"] == output["sha"] && staged["bytes"] == output["bytes"]),
        "中心返回的产物长度或摘要不符"
    );
    Ok(())
}

pub(super) fn remove_output(dir: &Path, id: Uuid) -> Result<()> {
    match fs::remove_file(output_path(dir, id)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
