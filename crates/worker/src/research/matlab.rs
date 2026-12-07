use super::{command, executable, json_output, process};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    time::{Duration, Instant},
};

const THERMAL_SCRIPT: &str = concat!(
    include_str!("../thermal.m"),
    "\n",
    include_str!("publish.m")
);
const GPU_SCRIPT: &str = concat!(
    include_str!("../gpu_fft.m"),
    "\n",
    include_str!("publish.m")
);
const JOB_LIMIT: Duration = Duration::from_secs(160);
const WINDOWS_ACCESS_VIOLATION: i32 = 0xc000_0005_u32 as i32;

pub(super) fn executable_path() -> Option<PathBuf> {
    crate::setting_os("CRAFTING_TABLE_MATLAB")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
        .or_else(|| executable("matlab"))
}

pub(super) fn run(thermal: bool) -> Result<Value> {
    let matlab = executable_path().context("此设备未安装 MATLAB")?;
    let script = if thermal { THERMAL_SCRIPT } else { GPU_SCRIPT };
    let deadline = Instant::now() + JOB_LIMIT;
    let mut attempt = 1;
    loop {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("workbench_case.m"), script)?;
        let mut cmd = command(matlab.as_os_str());
        #[cfg(windows)]
        {
            // Keep unattended tasks independent of settings used by the desktop session.
            let prefs = dir.path().join("preferences");
            fs::create_dir(&prefs)?;
            cmd.env("MATLAB_PREFDIR", prefs)
                .args(["-wait", "-singleCompThread"]);
        }
        cmd.current_dir(dir.path())
            .env("CRAFTING_TABLE_MATLAB_CASE", dir.path())
            .arg("-sd")
            .arg(dir.path())
            .args([
                "-batch",
                "run(fullfile(getenv('CRAFTING_TABLE_MATLAB_CASE'),'workbench_case.m'))",
            ]);
        let execution = process(
            cmd,
            None,
            deadline.saturating_duration_since(Instant::now()),
        );
        let file = match fs::File::open(dir.path().join("result.json")) {
            Ok(file) => file,
            Err(error)
                if cfg!(windows)
                    && error.kind() == ErrorKind::NotFound
                    && attempt < 3
                    && Instant::now() < deadline
                    && execution
                        .as_ref()
                        .is_ok_and(|(exit, _)| exit.code() == Some(WINDOWS_ACCESS_VIOLATION)) =>
            {
                // The fixed case has no side effects outside its private scratch directory.
                attempt += 1;
                continue;
            }
            Err(error) => {
                let (exit, _) = execution.context("MATLAB 未提交完整结果")?;
                return Err(error).with_context(|| {
                    format!("MATLAB 未提交完整结果（{exit}），请检查本机许可证和工具箱")
                });
            }
        };
        let mut report: Value =
            serde_json::from_reader(file).context("MATLAB 提交的数值文件无法读取")?;
        ensure!(
            report["completed"] == true
                && report["matlab_release"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()),
            "MATLAB 未提交完整结果"
        );
        let exit = execution.ok().map(|(exit, _)| exit);
        report["solver_exit_code"] = json!(exit.and_then(|exit| exit.code()));
        report["solver_exit_clean"] = json!(exit.is_some_and(|exit| exit.success()));
        report["solver_attempts"] = json!(attempt);
        let status = match exit {
            Some(exit) if exit.success() => "",
            Some(_) => " 数值文件已完整提交，MATLAB 随后异常退出，退出码保存在结果中。",
            None => " 数值文件已完整提交，等待 MATLAB 退出时遇到错误。",
        };
        return validate_output(thermal, report, status);
    }
}

fn validate_output(thermal: bool, report: Value, status: &str) -> Result<Value> {
    if thermal {
        let ratios = report["ratios"].as_array().context("仿真结果缺少样本")?;
        let seconds = report["seconds"]
            .as_array()
            .context("仿真结果缺少采样时间")?;
        ensure!(
            report["format"] == "thermal-prediction-v1"
                && report["solver"] == "MATLAB ode45"
                && report["ambient_c"] == 25
                && report["tau_seconds"] == 60
                && seconds.iter().map(Value::as_u64).eq((0..4).map(Some))
                && ratios.len() == 4
                && ratios.iter().enumerate().all(|(i, ratio)| ratio
                    .as_f64()
                    .is_some_and(|v| (v - (-(i as f64) / 60.0).exp()).abs() < 0.00001)),
            "仿真未通过数值校验"
        );
        json_output(
            "thermal-prediction.json",
            &format!("MATLAB 已完成热衰减仿真，可将此版本交给 ARM 设备实测。{status}"),
            report,
        )
    } else {
        ensure!(
            report["format"] == "gpu-fft-v1"
                && report["backend"] == "MATLAB gpuArray FFT"
                && report["gpu_resident"] == true
                && report["device"]
                    .as_str()
                    .is_some_and(|name| !name.is_empty())
                && report["compute_capability"]
                    .as_str()
                    .is_some_and(|name| !name.is_empty())
                && report["samples"] == 65536
                && report["peak_bin"] == 17
                && report["peak_magnitude"]
                    .as_f64()
                    .is_some_and(|n| (n - 32768.0).abs() < 1.0),
            "GPU 未通过数值校验"
        );
        json_output(
            "gpu-fft.json",
            &format!("已在本机 GPU 完成 FFT 并记录数值校验。{status}"),
            report,
        )
    }
}
