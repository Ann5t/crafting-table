mod codex;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
pub(super) use codex::{available as codex_available, bind, chat as codex_chat};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ARTIFACT_LIMIT: usize = 12 * 1024 * 1024;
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
fn matlab() -> Option<PathBuf> {
    env::var_os("ANTOU_MATLAB")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
        .or_else(|| executable("matlab"))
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
    env::var_os("ANTOU_STORAGE_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
}
pub(super) fn capabilities() -> Vec<&'static str> {
    let mut caps = vec!["node-info"];
    let gpu = executable("nvidia-smi").is_some();
    if matlab().is_some() {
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
    mut cmd: Command,
    input: Option<&[u8]>,
    limit: Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    let mut output = tempfile::tempfile()?;
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::from(output.try_clone()?))
    .stderr(Stdio::null());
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
fn input(detail: &Value) -> Result<(&str, String, Vec<u8>)> {
    let i = &detail["input"];
    let name = i["name"].as_str().context("缺少输入文件")?;
    let data = STANDARD.decode(i["data"].as_str().context("缺少输入原件")?)?;
    ensure!(data.len() <= ARTIFACT_LIMIT, "原件过大");
    let sha = format!("{:x}", Sha256::digest(&data));
    ensure!(i["sha"].as_str() == Some(&sha), "输入版本摘要不符");
    Ok((name, sha, data))
}
fn matlab_run(op: &str) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    let script = if op == "thermal-sim" {
        include_str!("thermal.m")
    } else {
        include_str!("gpu_fft.m")
    };
    fs::write(dir.path().join("workbench_case.m"), script)?;
    let mut cmd = command(matlab().context("此设备未安装 MATLAB")?.as_os_str());
    // On Windows, the launcher otherwise returns while MATLAB is still running.
    #[cfg(windows)]
    cmd.args(["-wait", "-singleCompThread"]);
    cmd.current_dir(dir.path())
        .arg("-sd")
        .arg(dir.path())
        .args(["-batch", "workbench_case"]);
    let (exit, _) = process(cmd, None, Duration::from_secs(160))?;
    let mut result: Value = serde_json::from_reader(
        fs::File::open(dir.path().join("result.json"))
            .context("MATLAB 未提交完整结果，请检查本机许可证和工具箱")?,
    )?;
    ensure!(result["completed"] == true, "MATLAB 未提交完整结果");
    result["solver_exit_code"] = json!(exit.code());
    result["solver_exit_clean"] = json!(exit.success());
    let status = if exit.success() {
        ""
    } else {
        " 数值文件已完整提交，MATLAB 随后异常退出，退出码保存在结果中。"
    };
    if op == "thermal-sim" {
        let values = result["ratios"].as_array().context("仿真结果缺少样本")?;
        ensure!(
            result["format"] == "thermal-prediction-v1"
                && values.len() == 4
                && values.iter().enumerate().all(|(i, r)| r
                    .as_f64()
                    .is_some_and(|v| (v - (-(i as f64) / 60.0).exp()).abs() < 0.00001)),
            "仿真未通过数值校验"
        );
        json_output(
            "thermal-prediction.json",
            &format!("MATLAB 已完成热衰减仿真，可将此版本交给 ARM 设备实测。{status}"),
            result,
        )
    } else {
        ensure!(
            result["format"] == "gpu-fft-v1"
                && result["peak_bin"] == 17
                && result["peak_magnitude"]
                    .as_f64()
                    .is_some_and(|n| (n - 32768.0).abs() < 1.0),
            "GPU 未通过数值校验"
        );
        json_output(
            "gpu-fft.json",
            &format!("已在本机 GPU 完成 FFT 并记录数值校验。{status}"),
            result,
        )
    }
}
fn arm_test(detail: &Value) -> Result<Value> {
    let (_, sha, bytes) = input(detail)?;
    let simulation: Value = serde_json::from_slice(&bytes)?;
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
        let measured = fs::read_to_string(&sensor)?.trim().parse::<f64>()? / 1000.0;
        ensure!((-50.0..=160.0).contains(&measured), "传感器数值无效");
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
        "format":"thermal-measurements-v1","input_sha256":sha,"sensor":sensor,"samples":samples}),
    )
}
fn disk(project: &Value, op: &str, detail: &Value) -> Result<Value> {
    let project = uuid::Uuid::parse_str(project.as_str().context("缺少项目")?)?.to_string();
    let folder = storage().context("此设备尚未配置扩展存储")?.join(&project);
    fs::create_dir_all(&folder)?;
    let (name, sha, bytes) = input(detail)?;
    if op == "storage-store" {
        let path = folder.join(&sha);
        let mut file = tempfile::NamedTempFile::new_in(&folder)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(&path) {
            Ok(_) => {}
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                ensure!(stored_digest(&path)? == sha, "设备上已有副本的摘要不符");
            }
            Err(e) => return Err(e.error.into()),
        }
        return json_output(
            "storage-receipt.json",
            "已将所选版本复制到设备存储，回执可用于取回原件。",
            json!({
            "format":"storage-receipt-v1","project":project,"name":name,"bytes":bytes.len(),"sha256":sha}),
        );
    }
    let receipt: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        receipt["format"] == "storage-receipt-v1" && receipt["project"] == project,
        "此回执与当前项目不匹配"
    );
    let sha = receipt["sha256"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("摘要无效")?;
    let name = receipt["name"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(['/', '\\']) && s.len() < 400)
        .context("文件名无效")?;
    let mut data = Vec::new();
    fs::File::open(folder.join(sha))?
        .take(ARTIFACT_LIMIT as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(
        data.len() <= ARTIFACT_LIMIT && format!("{:x}", Sha256::digest(&data)) == sha,
        "设备原件摘要不符"
    );
    Ok(output(
        name,
        "已从设备扩展存储取回原件并复核 SHA-256。",
        &data,
    ))
}
fn stored_digest(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?.take(ARTIFACT_LIMIT as u64 + 1);
    let mut digest = Sha256::new();
    std::io::copy(&mut f, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}
pub(super) fn run(job: &Value) -> Result<Value> {
    let detail = &job["research"];
    let op = detail["operation"].as_str().context("缺少科研操作")?;
    match op {
        "thermal-sim" | "gpu-compute" => matlab_run(op),
        "thermal-test" => arm_test(detail),
        "storage-store" | "storage-fetch" => disk(&job["project"], op, detail),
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
}
