mod codex;
mod data;
mod matlab;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
pub(super) use codex::{
    available as codex_available, bind, chat as codex_chat, cloud_codex, login as codex_login,
    status as codex_status, writes_workspace as codex_writes_workspace,
};
use serde::Serialize;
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
        .filter(|p| {
            fs::read_to_string(p.join("type")).is_ok_and(|s| s.to_lowercase().contains("cpu"))
        })
        .map(|p| p.join("temp"))
        .find(|sensor| data::temperature(sensor).is_ok())
}
fn storage() -> Option<PathBuf> {
    crate::setting_os("CRAFTING_TABLE_STORAGE_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
}
#[derive(Serialize)]
pub(super) struct CapabilityObservation {
    pub(super) id: &'static str,
    verified: bool,
    detail: String,
}

impl CapabilityObservation {
    pub(super) fn new(id: &'static str, verified: bool, detail: impl Into<String>) -> Self {
        Self {
            id,
            verified,
            detail: detail.into(),
        }
    }
}

pub(super) fn observe_capabilities() -> Vec<CapabilityObservation> {
    let mut caps = vec![CapabilityObservation::new(
        "node-info",
        true,
        "读取本机系统与硬件信息",
    )];
    let gpu = gpu_description(Duration::from_secs(2))
        .ok()
        .and_then(|csv| gpu_probe_detail(&csv));
    if let Some(matlab) = matlab::executable_path() {
        let release = matlab
            .ancestors()
            .filter_map(|path| path.file_name()?.to_str())
            .find(|name| {
                let bytes = name.as_bytes();
                bytes.len() == 6
                    && bytes[0] == b'R'
                    && bytes[1..5].iter().all(u8::is_ascii_digit)
                    && matches!(bytes[5], b'a' | b'b')
            })
            .unwrap_or_default();
        let detected = if release.is_empty() {
            "已找到 MATLAB，运行时核对许可证。".to_owned()
        } else {
            format!("已找到 MATLAB {release}，运行时核对许可证。")
        };
        caps.push(CapabilityObservation::new("thermal-sim", false, detected));
        if let Some(detail) = &gpu {
            caps.push(CapabilityObservation::new(
                "gpu-compute",
                false,
                detail.clone(),
            ));
        }
    }
    if let Some(detail) = gpu {
        caps.push(CapabilityObservation::new("gpu-info", true, detail));
    }
    if thermometer().is_some() {
        caps.push(CapabilityObservation::new(
            "thermal-test",
            true,
            "已成功试读板载 CPU 温度",
        ));
    }
    if storage().is_some_and(|directory| fs::read_dir(directory).is_ok()) {
        caps.push(CapabilityObservation::new(
            "storage-store",
            false,
            "已配置存储目录，运行时核对写入权限。",
        ));
        caps.push(CapabilityObservation::new(
            "storage-fetch",
            true,
            "已验证存储目录可读",
        ));
    }
    caps
}

fn gpu_description(limit: Duration) -> Result<String> {
    let program = executable("nvidia-smi").context("此设备缺少 NVIDIA 工具")?;
    let mut cmd = command(program.as_os_str());
    cmd.args([
        "--query-gpu=name,memory.total,driver_version",
        "--format=csv,noheader",
    ]);
    let (status, bytes) = process(cmd, None, limit)?;
    ensure!(status.success(), "无法查询 GPU");
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

fn gpu_probe_detail(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut columns = line.rsplitn(3, ',').map(str::trim);
        let driver = columns.next()?;
        let memory = columns.next()?;
        let model = columns.next()?;
        let capacity = memory.split_whitespace().next()?.parse::<u64>().ok()?;
        (capacity > 0 && !driver.is_empty() && !model.is_empty()).then(|| {
            format!("{model} · {memory} · 驱动 {driver}")
                .chars()
                .filter(|ch| !ch.is_control())
                .take(160)
                .collect()
        })
    })
}

pub(super) fn process(
    cmd: Command,
    input: Option<&[u8]>,
    limit: Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    process_output(cmd, input, limit, false, None, None)
}

type OutputLine<'a> = &'a mut dyn FnMut(&[u8]);

fn process_output(
    mut cmd: Command,
    input: Option<&[u8]>,
    limit: Duration,
    capture_stderr: bool,
    mut on_line: Option<OutputLine<'_>>,
    reply: Option<&crate::replies::Reply>,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    const MAX_OUTPUT: usize = 4_000_000;
    let stopped = || reply.is_some_and(crate::replies::Reply::stopped);
    ensure!(!stopped(), "已停止回复");
    let output = tempfile::NamedTempFile::new()?;
    // Use an independent file position while the child writes stdout.
    let mut reader = output.reopen()?;
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::from(output.as_file().try_clone()?))
    .stderr(if capture_stderr {
        Stdio::from(output.as_file().try_clone()?)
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
    let mut bytes = Vec::new();
    let mut delivered = 0;
    let result = (|| {
        loop {
            ensure!(!stopped(), "已停止回复");
            let finished = child.try_wait()?;
            if on_line.is_some() || finished.is_some() {
                std::io::Read::by_ref(&mut reader)
                    .take((MAX_OUTPUT + 1 - bytes.len()) as u64)
                    .read_to_end(&mut bytes)?;
            }
            ensure!(
                bytes.len() <= MAX_OUTPUT
                    && output.as_file().metadata()?.len() <= MAX_OUTPUT as u64,
                "本机工具输出超过限制"
            );
            if let Some(report) = on_line.as_deref_mut() {
                for line in bytes[delivered..].split_inclusive(|byte| *byte == b'\n') {
                    if finished.is_none() && !line.ends_with(b"\n") {
                        break;
                    }
                    report(line);
                    delivered += line.len();
                }
            }
            if let Some(status) = finished {
                return Ok((status, bytes));
            }
            ensure!(Instant::now() <= end, "本机工具执行超时");
            thread::sleep(Duration::from_millis(100));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
fn json_output(name: &str, message: &str, data: Value) -> Result<Value> {
    Ok(output(name, message, &serde_json::to_vec_pretty(&data)?))
}
fn output(name: &str, message: &str, bytes: &[u8]) -> Value {
    json!({"message":message,"output":{"name":name,"data":STANDARD.encode(bytes)}})
}
pub(super) fn node_info() -> Value {
    let mut info = crate::device_tool::system_facts();
    info["logical_cpus"] = json!(
        thread::available_parallelism()
            .ok()
            .map(|count| count.get())
    );
    #[cfg(target_os = "linux")]
    {
        fn read_text(path: &str) -> Option<String> {
            let file = fs::File::open(path).ok()?;
            let mut bytes = Vec::new();
            file.take(4096).read_to_end(&mut bytes).ok()?;
            let text = std::str::from_utf8(&bytes)
                .ok()?
                .trim_matches(|ch: char| ch == '\0' || ch.is_whitespace());
            (!text.is_empty()).then(|| text.to_owned())
        }

        if let Some(model) = read_text("/sys/firmware/devicetree/base/model")
            .or_else(|| read_text("/proc/device-tree/model"))
        {
            info["hardware_model"] = json!(model);
        }
        if let Some(release) = read_text("/proc/sys/kernel/osrelease") {
            info["kernel_release"] = json!(release);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(name) = env::var_os("COMPUTERNAME").and_then(|value| value.into_string().ok()) {
            info["computer_name"] = json!(name);
        }
    }
    info
}

pub(super) fn run(job: &Value, input: Option<&Path>) -> Result<ResearchResult> {
    let detail = &job["research"];
    let op = detail["operation"].as_str().context("缺少科研操作")?;
    match op {
        "thermal-sim" => matlab::run(true),
        "gpu-compute" => matlab::run(false),
        "thermal-test" => data::arm_test(detail, input),
        "storage-store" | "storage-fetch" => return data::disk(&job["project"], op, detail, input),
        "gpu-info" => json_output(
            "gpu.json",
            "已读取 GPU 型号、显存与驱动版本。",
            json!({"gpu":gpu_description(Duration::from_secs(10))?}),
        ),
        "node-info" => {
            let mut info = node_info();
            let observed = observe_capabilities();
            let operations: Vec<_> = observed.iter().map(|entry| entry.id).collect();
            info["capabilities"] = json!(operations);
            info["sensor_available"] = json!(operations.contains(&"thermal-test"));
            info["storage_configured"] = json!(storage().is_some());
            json_output(
                "node.json",
                "已在设备上核对处理器架构、并行度和可用工具。",
                info,
            )
        }
        _ => bail!("未知的科研操作"),
    }
    .map(ResearchResult::inline)
}
