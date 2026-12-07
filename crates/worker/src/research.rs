mod codex;
mod data;
mod matlab;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
pub(super) use codex::{
    available as codex_available, bind, chat as codex_chat, login as codex_login,
    status as codex_status,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) struct ResearchResult {
    pub(super) receipt: Value,
    pub(super) output: Option<tempfile::NamedTempFile>,
}

impl ResearchResult {
    fn inline(receipt: Value) -> Self {
        Self {
            receipt,
            output: None,
        }
    }
}

pub(super) fn command(bin: &std::ffi::OsStr) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(bin);
        c.creation_flags(0x08000000);
        c
    }
    #[cfg(not(windows))]
    {
        Command::new(bin)
    }
}
pub(super) fn executable(name: &str) -> Option<PathBuf> {
    let names = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_owned()]
    } else {
        vec![name.to_owned()]
    };
    env::split_paths(&env::var_os("PATH")?)
        .find_map(|p| names.iter().map(|n| p.join(n)).find(|f| f.is_file()))
}
fn thermometer() -> Option<PathBuf> {
    if std::env::consts::OS != "linux" || !matches!(std::env::consts::ARCH, "aarch64" | "arm") {
        return None;
    }
    let zones = fs::read_dir("/sys/class/thermal").ok()?;
    zones
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            fs::read_to_string(p.join("type")).is_ok_and(|s| s.to_lowercase().contains("cpu"))
                && p.join("temp").is_file()
        })
        .map(|p| p.join("temp"))
}
fn storage() -> Option<PathBuf> {
    crate::setting_os("CRAFTING_TABLE_STORAGE_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
}
pub(super) fn capabilities() -> Vec<&'static str> {
    let mut caps = vec!["node-info"];
    let gpu = executable("nvidia-smi").is_some();
    if matlab::executable_path().is_some() {
        caps.push("thermal-sim");
        if gpu {
            caps.push("gpu-compute");
        }
    }
    if gpu {
        caps.push("gpu-info");
    }
    if thermometer().is_some() {
        caps.push("thermal-test");
    }
    if storage().is_some() {
        caps.extend(["storage-store", "storage-fetch"]);
    }
    caps
}

pub(super) fn process(
    cmd: Command,
    input: Option<&[u8]>,
    limit: Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    process_output(cmd, input, limit, false)
}

fn process_output(
    mut cmd: Command,
    input: Option<&[u8]>,
    limit: Duration,
    capture_stderr: bool,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    let mut output = tempfile::tempfile()?;
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::from(output.try_clone()?))
    .stderr(if capture_stderr {
        Stdio::from(output.try_clone()?)
    } else {
        Stdio::null()
    });
    let mut child = cmd.spawn().context("无法启动本机工具")?;
    if let Some(data) = input
        && let Err(e) = child
            .stdin
            .take()
            .context("本机工具没有标准输入")?
            .write_all(data)
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e.into());
    }
    let end = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > end || output.metadata()?.len() > 4_000_000 {
            let _ = child.kill();
            let _ = child.wait();
            bail!("本机工具执行超时或输出超过限制");
        }
        thread::sleep(Duration::from_millis(100));
    };
    use std::io::Seek;
    output.rewind()?;
    let mut bytes = Vec::new();
    output.take(4_000_001).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4_000_000, "本机工具输出超过限制");
    Ok((status, bytes))
}
fn json_output(name: &str, message: &str, data: Value) -> Result<Value> {
    Ok(output(name, message, &serde_json::to_vec_pretty(&data)?))
}
fn output(name: &str, message: &str, bytes: &[u8]) -> Value {
    json!({"message":message,"output":{"name":name,"data":STANDARD.encode(bytes)}})
}
pub(super) fn run(job: &Value, input: Option<&Path>) -> Result<ResearchResult> {
    let detail = &job["research"];
    let op = detail["operation"].as_str().context("缺少科研操作")?;
    match op {
        "thermal-sim" => matlab::run(true),
        "gpu-compute" => matlab::run(false),
        "thermal-test" => data::arm_test(detail, input),
        "storage-store" | "storage-fetch" => return data::disk(&job["project"], op, detail, input),
        "gpu-info" => {
            let mut cmd = command(
                executable("nvidia-smi")
                    .context("此设备缺少 NVIDIA 工具")?
                    .as_os_str(),
            );
            cmd.args([
                "--query-gpu=name,memory.total,driver_version",
                "--format=csv,noheader",
            ]);
            let (ok, bytes) = process(cmd, None, Duration::from_secs(10))?;
            ensure!(ok.success(), "无法查询 GPU");
            json_output(
                "gpu.json",
                "已读取 GPU 型号、显存与驱动版本。",
                json!({"gpu":String::from_utf8_lossy(&bytes).trim()}),
            )
        }
        "node-info" => json_output(
            "node.json",
            "已在设备上核对处理器架构、并行度和可用工具。",
            json!({
            "os":env::consts::OS,"arch":env::consts::ARCH,"logical_cpus":thread::available_parallelism()?.get(),"capabilities":capabilities(),
            "sensor_available":thermometer().is_some(),"storage_configured":storage().is_some()}),
        ),
        _ => bail!("未知的科研操作"),
    }
    .map(ResearchResult::inline)
}
