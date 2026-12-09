use super::{ResearchResult, json_output, output, storage, thermometer};
use crate::transport::copy_hashed;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, ErrorKind, Read, Write, sink},
    path::Path,
    thread,
    time::Duration,
};
use tempfile::NamedTempFile;

const INLINE_LIMIT: u64 = 12 * 1024 * 1024;
const MATERIAL_LIMIT: u64 = 256 * 1024 * 1024;

struct Input<'a> {
    name: &'a str,
    sha: &'a str,
    bytes: u64,
    reader: Box<dyn Read>,
}

impl<'a> Input<'a> {
    fn open(detail: &'a Value, path: Option<&Path>) -> Result<Self> {
        let input = &detail["input"];
        let name = input["name"].as_str().context("缺少输入文件")?;
        let sha = digest(&input["sha"])?;
        let (reader, bytes): (Box<dyn Read>, u64) = match path {
            Some(path) => {
                let file = fs::File::open(path)?;
                let bytes = input["bytes"].as_u64().context("缺少输入版本大小")?;
                ensure!(
                    bytes <= MATERIAL_LIMIT && file.metadata()?.len() == bytes,
                    "输入文件大小与所选版本不符"
                );
                (Box::new(file), bytes)
            }
            None => {
                let data = STANDARD.decode(input["data"].as_str().context("缺少输入原件")?)?;
                let bytes = data.len() as u64;
                ensure!(bytes <= INLINE_LIMIT, "原件过大");
                (Box::new(Cursor::new(data)), bytes)
            }
        };
        Ok(Self {
            name,
            sha,
            bytes,
            reader,
        })
    }

    fn json(self) -> Result<Value> {
        let mut bytes = Vec::new();
        copy_verified(self.reader, &mut bytes, self.sha, self.bytes, INLINE_LIMIT)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn digest(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("摘要无效")
}

fn copy_verified(
    source: impl Read,
    output: impl Write,
    sha: &str,
    bytes: u64,
    limit: u64,
) -> Result<()> {
    ensure!(bytes <= limit, "文件超过设备处理大小上限");
    let (actual_sha, actual_bytes) = copy_hashed(source, output, bytes)?;
    ensure!(actual_bytes == bytes, "文件大小与所选版本不符");
    ensure!(actual_sha == sha, "文件摘要与所选版本不符");
    Ok(())
}

pub(super) fn temperature(sensor: &Path) -> Result<f64> {
    let measured = fs::read_to_string(sensor)?.trim().parse::<f64>()? / 1000.0;
    ensure!((-50.0..=160.0).contains(&measured), "传感器数值无效");
    Ok(measured)
}

pub(super) fn arm_test(detail: &Value, path: Option<&Path>) -> Result<Value> {
    let input = Input::open(detail, path)?;
    let sha = input.sha;
    let simulation = input.json()?;
    ensure!(
        simulation["format"] == "thermal-prediction-v1",
        "请选择热仿真的预测文件"
    );
    let ratios = simulation["ratios"]
        .as_array()
        .filter(|v| (2..=8).contains(&v.len()))
        .context("输入预测样本无效")?;
    let ambient = simulation["ambient_c"]
        .as_f64()
        .filter(|v| (-50.0..=120.0).contains(v))
        .context("环境温度无效")?;
    let sensor = thermometer().context("此板没有可读的处理器温度传感器")?;
    let mut samples = Vec::new();
    for (i, ratio) in ratios.iter().enumerate() {
        let ratio = ratio
            .as_f64()
            .filter(|v| (0.0..=1.0).contains(v))
            .context("预测比例无效")?;
        if i != 0 {
            thread::sleep(Duration::from_secs(1));
        }
        let measured = temperature(&sensor)?;
        let start = samples
            .first()
            .and_then(|v: &Value| v["measured_c"].as_f64())
            .unwrap_or(measured);
        let predicted = ambient + (start - ambient) * ratio;
        samples.push(json!({"seconds":i,"predicted_c":predicted,"measured_c":measured,"residual_c":measured-predicted}));
    }
    json_output(
        "thermal-measurements.json",
        "ARM 板已逐秒读取温度传感器，并与所选仿真版本比对。",
        json!({
            "format":"thermal-measurements-v1","input_sha256":sha,"sensor":sensor,"samples":samples
        }),
    )
}

pub(super) fn disk(
    project: &Value,
    op: &str,
    detail: &Value,
    downloaded: Option<&Path>,
) -> Result<ResearchResult> {
    let project = uuid::Uuid::parse_str(project.as_str().context("缺少项目")?)?.to_string();
    let folder = storage().context("此设备尚未配置扩展存储")?.join(&project);
    let input = Input::open(detail, downloaded)?;
    if op == "storage-store" {
        fs::create_dir_all(&folder)?;
        let path = folder.join(input.sha);
        let mut file = NamedTempFile::new_in(&folder)?;
        copy_verified(
            input.reader,
            &mut file,
            input.sha,
            input.bytes,
            MATERIAL_LIMIT,
        )?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(&path) {
            Ok(_) => {}
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
                copy_verified(
                    fs::File::open(&path)?,
                    sink(),
                    input.sha,
                    input.bytes,
                    MATERIAL_LIMIT,
                )
                .context("设备上已有副本的摘要不符")?;
            }
            Err(e) => return Err(e.error.into()),
        }
        return json_output(
            "storage-receipt.json",
            "已将所选版本复制到设备存储，回执可用于取回原件。",
            json!({
                "format":"storage-receipt-v1","project":project,"name":input.name,
                "bytes":input.bytes,"sha256":input.sha
            }),
        )
        .map(ResearchResult::inline);
    }

    let receipt = input.json()?;
    ensure!(
        receipt["format"] == "storage-receipt-v1" && receipt["project"] == project,
        "此回执与当前项目不匹配"
    );
    let sha = digest(&receipt["sha256"])?;
    let name = receipt["name"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(['/', '\\']) && s.len() < 400)
        .context("文件名无效")?;
    let source = fs::File::open(folder.join(sha))?;
    let bytes = source.metadata()?.len();
    ensure!(
        receipt["bytes"]
            .as_u64()
            .is_none_or(|expected| expected == bytes),
        "设备原件大小与存储回执不符"
    );
    let message = "已从设备扩展存储取回原件并复核 SHA-256。";
    if let Some(path) = downloaded.filter(|_| bytes != 0) {
        let dir = path.parent().context("缺少回传目录")?;
        let mut file = NamedTempFile::new_in(dir)?;
        copy_verified(source, &mut file, sha, bytes, MATERIAL_LIMIT)?;
        return Ok(ResearchResult {
            receipt: json!({"message":message,"output":{"name":name}}),
            output: Some(file),
        });
    }
    let mut data = Vec::new();
    copy_verified(source, &mut data, sha, bytes, INLINE_LIMIT)?;
    Ok(ResearchResult::inline(output(name, message, &data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn copying_project_inputs_checks_bytes_digest_and_limit() -> Result<()> {
        let content = b"abc";
        let sha = format!("{:x}", Sha256::digest(content));
        let mut copied = Vec::new();
        copy_verified(content.as_slice(), &mut copied, &sha, 3, 3)?;
        assert_eq!(copied, content);
        assert!(copy_verified(content.as_slice(), sink(), &sha, 2, 3).is_err());
        assert!(copy_verified(content.as_slice(), sink(), &sha, 4, 4).is_err());
        assert!(copy_verified(content.as_slice(), sink(), &sha, 3, 2).is_err());
        assert!(copy_verified(b"abd".as_slice(), sink(), &sha, 3, 3).is_err());
        Ok(())
    }
}
