use super::{Control, capture::Audio};
use reqwest::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

const MODEL_PATH: &str = "/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/2365baeacb507f821a0c8120fcee3d484dba7a07";
const MODEL_ORIGINS: [&str; 2] = ["https://huggingface.co", "https://hf-mirror.com"];
const RUNTIME: &str = "sherpa-onnx-v2.0.3-win-x64-shared-MT-Release-no-tts";
const RUNTIME_RELEASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.3";
const EXE: &str = "sherpa-onnx-offline.exe";
const BIN: &str = "bin";
const STORAGE_ERROR: &str = "无法写入本机语音目录。请检查磁盘空间和权限。";

struct Asset {
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}

const MODEL: Asset = Asset {
    name: "model.int8.onnx",
    bytes: 239_233_841,
    sha256: "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51",
};
const TOKENS: Asset = Asset {
    name: "tokens.txt",
    bytes: 315_894,
    sha256: "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc",
};
const ARCHIVE: Asset = Asset {
    name: "sherpa-onnx-v2.0.3-win-x64-shared-MT-Release-no-tts.tar.bz2",
    bytes: 30_850_705,
    sha256: "e1536db1fcd1dde829f3cf26dfdbf60909aee6984983f6cd16b03b1352ac43fc",
};
const BINARIES: [Asset; 3] = [
    Asset {
        name: EXE,
        bytes: 3_572_736,
        sha256: "1d1937ce8df53ed6321a6acc6d13c30fd64eb08330041ba249d152e5b7823831",
    },
    Asset {
        name: "onnxruntime.dll",
        bytes: 17_799_168,
        sha256: "7f66f939a881baf4f46a2216496798edf4a1429878b646d12674aa62f27d8a25",
    },
    Asset {
        name: "onnxruntime_providers_shared.dll",
        bytes: 104_960,
        sha256: "551d0e1fe4c227d8542314ba718d52f4379e0c7bfe729a37c59833a884e27b4d",
    },
];

pub(super) fn verified(root: &Path, control: &Control) -> bool {
    verify(root, &TOKENS, control)
        && runtime_verified(&root.join(BIN), control)
        && verify(root, &MODEL, control)
}

fn runtime_verified(directory: &Path, control: &Control) -> bool {
    BINARIES
        .iter()
        .all(|asset| verify(directory, asset, control))
}

fn verify(directory: &Path, asset: &Asset, control: &Control) -> bool {
    let result = || -> io::Result<bool> {
        let mut file = File::open(directory.join(asset.name))?;
        if file.metadata()?.len() != asset.bytes {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        let mut buf = [0; 64 * 1024];
        while !control.cancelled() {
            let size = file.read(&mut buf)?;
            if size == 0 {
                return Ok(format!("{:x}", hash.finalize()) == asset.sha256);
            }
            hash.update(&buf[..size]);
        }
        Ok(false)
    };
    result().unwrap_or(false)
}

pub(super) fn prepare(
    root: &Path,
    control: &Control,
    status: impl Fn(String),
) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|_| STORAGE_ERROR)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "无法启动语音下载。")?;
    let client = {
        let _guard = runtime.enter();
        Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(12))
            .read_timeout(Duration::from_secs(25))
            .timeout(Duration::from_secs(30 * 60))
            .build()
            .map_err(|_| "无法启动语音下载。")?
    };
    let context = Download {
        root,
        runtime,
        client,
        control,
        status: &status,
    };
    if !runtime_verified(&root.join(BIN), control) {
        let archive = context.fetch(
            &ARCHIVE,
            &[format!("{RUNTIME_RELEASE}/{}", ARCHIVE.name)],
            "下载语音运行组件",
        )?;
        status("正在准备语音运行组件…".into());
        install_runtime(root, archive.path(), control)?;
    }
    for asset in [&TOKENS, &MODEL] {
        if !verify(root, asset, control) {
            let urls = MODEL_ORIGINS.map(|origin| format!("{origin}{MODEL_PATH}/{}", asset.name));
            let pending = context.fetch(asset, &urls, "下载语音模型")?;
            pending
                .persist(root.join(asset.name))
                .map_err(|_| STORAGE_ERROR)?;
        }
    }
    Ok(())
}

struct Download<'a> {
    root: &'a Path,
    runtime: tokio::runtime::Runtime,
    client: Client,
    control: &'a Control,
    status: &'a dyn Fn(String),
}

impl Download<'_> {
    fn fetch(&self, asset: &Asset, urls: &[String], label: &str) -> Result<NamedTempFile, String> {
        let mut last_error = "无法下载语音组件。请检查网络后再试。";
        for url in urls {
            if self.control.cancelled() {
                return Err("已取消语音准备。".into());
            }
            (self.status)(format!("{label} · 0%"));
            let result = self.runtime.block_on(async {
                tokio::select! {
                    _ = wait_cancel(self.control) => Err("已取消语音准备。"),
                    result = self.transfer(asset, url, label) => result,
                }
            });
            match result {
                Ok(file) => return Ok(file),
                Err(STORAGE_ERROR) => return Err(STORAGE_ERROR.into()),
                Err(error) => last_error = error,
            }
        }
        Err(last_error.into())
    }

    async fn transfer(
        &self,
        asset: &Asset,
        url: &str,
        label: &str,
    ) -> Result<NamedTempFile, &'static str> {
        const NETWORK: &str = "语音组件下载失败。请检查网络后重试。";
        const VERIFY: &str = "语音组件校验失败。请重新下载。";
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| NETWORK)?
            .error_for_status()
            .map_err(|_| NETWORK)?;
        let mut pending = NamedTempFile::new_in(self.root).map_err(|_| STORAGE_ERROR)?;
        let mut hash = Sha256::new();
        let mut count = 0;
        let mut next_update = 0;
        while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
            count += chunk.len() as u64;
            if count > asset.bytes {
                return Err(VERIFY);
            }
            pending.write_all(&chunk).map_err(|_| STORAGE_ERROR)?;
            hash.update(&chunk);
            if count >= next_update {
                (self.status)(format!("{label} · {}%", count * 100 / asset.bytes));
                next_update = count + 2 * 1024 * 1024;
            }
        }
        if count != asset.bytes || format!("{:x}", hash.finalize()) != asset.sha256 {
            return Err(VERIFY);
        }
        pending.as_file().sync_all().map_err(|_| STORAGE_ERROR)?;
        Ok(pending)
    }
}

async fn wait_cancel(control: &Control) {
    while !control.cancelled() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn install_runtime(root: &Path, archive: &Path, control: &Control) -> Result<(), String> {
    let stage = tempfile::tempdir_in(root).map_err(|_| STORAGE_ERROR)?;
    unpack_runtime(archive, stage.path(), control).map_err(|_| "无法解包语音运行组件。")?;
    if !runtime_verified(stage.path(), control) {
        return Err("解包后的语音运行组件校验失败。".into());
    }
    let destination = root.join(BIN);
    fs::create_dir_all(&destination).map_err(|_| STORAGE_ERROR)?;
    for asset in &BINARIES {
        if !verify(&destination, asset, control) {
            fs::rename(stage.path().join(asset.name), destination.join(asset.name))
                .map_err(|_| STORAGE_ERROR)?;
        }
    }
    Ok(())
}

fn unpack_runtime(archive: &Path, stage: &Path, control: &Control) -> io::Result<()> {
    let compressed = bzip2::read::BzDecoder::new(File::open(archive)?);
    let mut archive = tar::Archive::new(compressed);
    let prefix = Path::new(RUNTIME).join(BIN);
    let mut installed = 0;
    for entry in archive.entries()? {
        if control.cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let mut entry = entry?;
        let path = entry.path()?;
        let Ok(relative) = path.strip_prefix(&prefix) else {
            continue;
        };
        let Some(asset) = BINARIES
            .iter()
            .find(|asset| relative == Path::new(asset.name))
        else {
            continue;
        };
        if !entry.header().entry_type().is_file() || entry.size() != asset.bytes {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        // Only the three known files are written, using paths chosen by the application.
        io::copy(&mut entry, &mut File::create_new(stage.join(asset.name))?)?;
        installed += 1;
        if installed == BINARIES.len() {
            return Ok(());
        }
    }
    Err(io::Error::from(io::ErrorKind::UnexpectedEof))
}

pub(super) fn transcribe(root: &Path, audio: &Audio, control: &Control) -> Result<String, String> {
    let stage = tempfile::Builder::new()
        .prefix("recording-")
        .tempdir_in(root)
        .map_err(|_| STORAGE_ERROR)?;
    let wave = stage.path().join("speech.wav");
    write_wave(&wave, audio).map_err(|_| "无法暂存本次录音。")?;
    let mut output = tempfile::tempfile_in(root).map_err(|_| STORAGE_ERROR)?;
    let mut command = Command::new(root.join(BIN).join(EXE));
    command
        // Use relative ASCII paths for the recognizer on localized Windows accounts.
        .current_dir(root)
        .arg(format!("--sense-voice-model={}", MODEL.name))
        .arg(format!("--tokens={}", TOKENS.name))
        .args([
            "--sense-voice-language=auto",
            "--sense-voice-use-itn=1",
            "--num-threads=2",
        ])
        .arg(wave.strip_prefix(root).map_err(|_| "无法定位本次录音。")?)
        .stdout(Stdio::from(output.try_clone().map_err(|_| STORAGE_ERROR)?));
    run(command, control, Duration::from_secs(90)).map_err(|_| "本机语音转写失败。请重试。")?;
    output.rewind().map_err(|_| "无法读取转写结果。")?;
    let mut json = String::new();
    output
        .take(512 * 1024)
        .read_to_string(&mut json)
        .map_err(|_| "无法读取转写结果。")?;
    transcript(&json).ok_or_else(|| "没有识别到文字。请再说一次。".to_owned())
}

fn transcript(stdout: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct ResultLine {
        text: String,
    }
    stdout.lines().rev().find_map(|line| {
        let result = serde_json::from_str::<ResultLine>(line).ok()?;
        let text = result.text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    })
}

fn run(mut command: Command, control: &Control, timeout: Duration) -> io::Result<()> {
    if control.cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let mut child = command
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        let result = match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(io::Error::other("speech process failed")),
            Ok(None) if control.cancelled() => Err(io::Error::from(io::ErrorKind::Interrupted)),
            Ok(None) if Instant::now() >= deadline => Err(io::Error::from(io::ErrorKind::TimedOut)),
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            Err(error) => Err(error),
        };
        let _ = child.kill();
        let _ = child.wait();
        return result;
    }
}

fn write_wave(path: &Path, audio: &Audio) -> io::Result<()> {
    let size = u32::try_from(audio.samples.len() * 2).map_err(io::Error::other)?;
    let mut output = BufWriter::new(File::create(path)?);
    output.write_all(b"RIFF")?;
    output.write_all(&(36 + size).to_le_bytes())?;
    output.write_all(b"WAVEfmt ")?;
    output.write_all(&16u32.to_le_bytes())?;
    output.write_all(&1u16.to_le_bytes())?; // PCM
    output.write_all(&1u16.to_le_bytes())?; // mono
    output.write_all(&audio.rate.to_le_bytes())?;
    output.write_all(&(audio.rate * 2).to_le_bytes())?;
    output.write_all(&2u16.to_le_bytes())?;
    output.write_all(&16u16.to_le_bytes())?;
    output.write_all(b"data")?;
    output.write_all(&size.to_le_bytes())?;
    for sample in &audio.samples {
        output.write_all(&sample.to_le_bytes())?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_reads_utf8_json_without_runtime_logs_or_empty_results() {
        assert_eq!(
            transcript("Started\n{\"text\":\"  下午 5 点。 \"}\nDone!\n").as_deref(),
            Some("下午 5 点。")
        );
        assert_eq!(transcript("Started\n{\"text\":\" \"}\nDone!"), None);
    }
}
