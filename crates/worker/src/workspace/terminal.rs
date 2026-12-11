mod persistent;
pub(super) use persistent::{Action, Input, Spec, session};

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(45);
const OUTPUT_BYTES: usize = 8 * 1024;

// A closed control pipe ends the sandbox, including when the worker exits.
const SUPERVISOR: &str = r#"
exec 3<&0
"$@" </dev/null 3<&- &
sandbox=$!
( IFS= read -r _ <&3; kill -KILL "$sandbox" 2>/dev/null ) &
watchdog=$!
wait "$sandbox" 2>/dev/null
result=$?
kill "$watchdog" 2>/dev/null
wait "$watchdog" 2>/dev/null
exit "$result"
"#;

fn linux_command(binary: &str) -> Command {
    #[cfg(windows)]
    {
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let launcher = PathBuf::from(system).join("System32").join("wsl.exe");
        let mut command = crate::research::command(launcher.as_os_str());
        if let Some(distro) = crate::setting_os("CRAFTING_TABLE_WORKSPACE_WSL") {
            command.arg("--distribution").arg(distro);
        }
        command.args(["--cd", "/", "--exec", binary]);
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new(binary);
        command.env_clear().current_dir("/");
        command
    }
}

fn sandbox(command: &mut Command) -> &mut Command {
    command.args([
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--disable-userns",
        "--cap-drop",
        "ALL",
        "--new-session",
        "--die-with-parent",
        "--ro-bind",
        "/usr",
        "/usr",
        "--ro-bind-try",
        "/bin",
        "/bin",
        "--ro-bind-try",
        "/lib",
        "/lib",
        "--ro-bind-try",
        "/lib64",
        "/lib64",
        "--ro-bind-try",
        "/etc/ld.so.cache",
        "/etc/ld.so.cache",
        "--ro-bind-try",
        "/etc/localtime",
        "/etc/localtime",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--clearenv",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "LANG",
        "C.UTF-8",
    ])
}

pub(super) fn available() -> bool {
    if !cfg!(any(target_os = "linux", windows)) {
        return false;
    }
    #[cfg(target_os = "linux")]
    if !Path::new("/usr/bin/bwrap").is_file() {
        return false;
    }
    let mut command = linux_command("/usr/bin/bwrap");
    sandbox(&mut command).args(["--", "/bin/true"]);
    crate::research::process(command, None, Duration::from_secs(5))
        .is_ok_and(|(exit, _)| exit.success())
}

pub(super) fn mount_path(path: &Path) -> Result<PathBuf> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        ensure!(
            matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "终端需要本机磁盘上的工作目录。"
        );
        let value = path.to_str().context("工作目录无法传给 WSL。")?;
        let mut command = linux_command("/usr/bin/wslpath");
        command.args(["-a", "-u", value.strip_prefix(r"\\?\").unwrap_or(value)]);
        let (status, output) = crate::research::process(command, None, Duration::from_secs(5))?;
        let text = std::str::from_utf8(&output)?.trim_end();
        ensure!(
            status.success() && text.starts_with('/') && !text.chars().any(char::is_control),
            "WSL 无法访问该目录。"
        );
        Ok(PathBuf::from(text))
    }
    #[cfg(not(windows))]
    {
        Ok(path.to_owned())
    }
}

pub(super) fn run(
    mount: &Path,
    cwd: &str,
    script: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<Value> {
    ensure!(!stopped(), "已停止本轮。");
    let mut command = linux_command("/usr/bin/timeout");
    command.args([
        "--signal=KILL",
        "50s",
        "/bin/bash",
        "--noprofile",
        "--norc",
        "-p",
        "-c",
        SUPERVISOR,
        "workspace",
        "/usr/bin/bwrap",
    ]);
    sandbox(&mut command)
        .arg("--bind")
        .arg(mount)
        .args([
            "/workspace",
            "--chdir",
            cwd,
            "--",
            "/bin/bash",
            "--noprofile",
            "--norc",
            "-p",
            "-c",
            script,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().context("无法启动隔离终端。")?;
    let input = child.stdin.take().context("无法控制终端进程。")?;
    let stdout = child.stdout.take().context("无法读取终端输出。")?;
    let stderr = child.stderr.take().context("无法读取终端错误。")?;
    let start = Instant::now();
    let out = thread::spawn(move || capture(stdout));
    let err = thread::spawn(move || capture(stderr));
    let mut cancellation = None;
    let exit = loop {
        if let Some(exit) = child.try_wait()? {
            break Some(exit);
        }
        let reason = if stopped() {
            "stopped"
        } else if start.elapsed() >= TIMEOUT {
            "timeout"
        } else {
            thread::sleep(Duration::from_millis(25));
            continue;
        };
        cancellation = Some(reason);
        drop(input);
        let deadline = Instant::now() + Duration::from_secs(2);
        while child.try_wait()?.is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        break None;
    };
    if let Some(reason) = cancellation {
        return Ok(
            json!({"status":reason,"exit_code":null,"stdout":"","stderr":"",
            "elapsed_ms":start.elapsed().as_millis()}),
        );
    }
    let (stdout, stdout_truncated) = joined(out)?;
    let (stderr, stderr_truncated) = joined(err)?;
    let exit = exit.context("终端未返回退出状态。")?;
    Ok(json!({
        "status": if exit.success() { "ok" } else { "failed" },
        "exit_code": exit.code(), "stdout": stdout, "stderr": stderr,
        "stdout_truncated":stdout_truncated, "stderr_truncated":stderr_truncated,
        "elapsed_ms":start.elapsed().as_millis(),
    }))
}

fn capture(mut reader: impl Read) -> io::Result<(String, bool)> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(OUTPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > OUTPUT_BYTES;
    bytes.truncate(OUTPUT_BYTES);
    io::copy(&mut reader, &mut io::sink())?;
    Ok((super::plain(&String::from_utf8_lossy(&bytes)), truncated))
}

fn joined(thread: thread::JoinHandle<io::Result<(String, bool)>>) -> Result<(String, bool)> {
    Ok(thread
        .join()
        .map_err(|_| anyhow::anyhow!("读取终端输出的线程中断。"))??)
}
