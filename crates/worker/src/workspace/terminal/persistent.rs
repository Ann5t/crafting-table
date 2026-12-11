use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{OUTPUT_BYTES, TIMEOUT, linux_command, sandbox};

const IDLE: Duration = Duration::from_secs(15 * 60);
const REAP: Duration = Duration::from_secs(30);
const SUPERVISOR: &str = r#"
exec 2>&1 3<&0
staging=$(/usr/bin/mktemp -d) || exit 1
trap '/usr/bin/rm -f -- "$staging/input"; /usr/bin/rmdir -- "$staging"' EXIT
/usr/bin/mkfifo "$staging/input" || exit 1
"$@" <"$staging/input" 3<&- &
sandbox=$!
( /usr/bin/cat <&3 >"$staging/input"; kill -KILL "$sandbox" 2>/dev/null ) &
relay=$!
wait "$sandbox" 2>/dev/null
status=$?
kill "$relay" 2>/dev/null
wait "$relay" 2>/dev/null
exit "$status"
"#;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::workspace) enum Action {
    Run,
    Close,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::workspace) struct Input {
    pub(in crate::workspace) action: Action,
    pub(in crate::workspace) command: Option<String>,
    pub(in crate::workspace) cwd: Option<String>,
}

pub(in crate::workspace) struct Spec<'a> {
    pub(in crate::workspace) id: Uuid,
    pub(in crate::workspace) root: &'a Path,
    pub(in crate::workspace) mount: Option<&'a Path>,
    pub(in crate::workspace) spool: &'a Path,
    pub(in crate::workspace) profile: Option<&'a str>,
}

type Slots = HashMap<(PathBuf, PathBuf, Uuid), Slot>;
static SESSIONS: OnceLock<Mutex<Slots>> = OnceLock::new();

struct Slot {
    touched: Instant,
    shell: Arc<Mutex<Option<Shell>>>,
}

pub(in crate::workspace) fn session(
    spec: &Spec<'_>,
    input: Input,
    stopped: &dyn Fn() -> bool,
) -> Result<Value> {
    let slots = SESSIONS.get_or_init(|| {
        thread::spawn(|| {
            loop {
                thread::sleep(REAP);
                if let Some(mut rooms) = SESSIONS.get().and_then(|rooms| rooms.lock().ok()) {
                    rooms.retain(|_, slot| {
                        Arc::strong_count(&slot.shell) > 1 || slot.touched.elapsed() < IDLE
                    });
                }
            }
        });
        Mutex::new(HashMap::new())
    });
    let key = (spec.spool.to_owned(), spec.root.to_owned(), spec.id);
    let mut rooms = slots
        .lock()
        .map_err(|_| anyhow::anyhow!("无法获取终端状态。"))?;
    if matches!(input.action, Action::Close) {
        if let Some(slot) = rooms.get(&key) {
            ensure!(
                Arc::strong_count(&slot.shell) == 1,
                "请先停止正在运行的命令。"
            );
        }
        let removed = rooms.remove(&key);
        drop(rooms);
        drop(removed);
        return Ok(json!({"status":"closed"}));
    }
    let script = input.command.as_deref().context("请输入要运行的命令。")?;
    super::super::check_command(script)?;
    let slot = rooms.entry(key).or_insert_with(|| Slot {
        touched: Instant::now(),
        shell: Arc::new(Mutex::new(None)),
    });
    slot.touched = Instant::now();
    let room = slot.shell.clone();
    drop(rooms);
    let mut active = room
        .try_lock()
        .map_err(|_| anyhow::anyhow!("该对话的终端正在运行命令。"))?;
    let fresh = active.is_none();
    let shell = match active.as_mut() {
        Some(shell) => shell,
        None => active.insert(Shell::start(spec)?),
    };
    let result = shell.run(script, input.cwd.as_deref(), stopped);
    if result
        .as_ref()
        .map_or(true, |value| value["exit_code"].is_null())
    {
        active.take();
    }
    result.map(|mut result| {
        result["new_session"] = Value::Bool(fresh);
        result
    })
}

struct Shell {
    input: Option<ChildStdin>,
    child: Child,
    capture: Arc<(Mutex<Capture>, Condvar)>,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
    powershell: bool,
}

impl Shell {
    fn start(spec: &Spec<'_>) -> Result<Self> {
        let powershell = spec.profile.is_some();
        let command = if let Some(profile) = spec.profile {
            #[cfg(windows)]
            {
                super::super::windows::persistent_command(spec.spool, profile)?
            }
            #[cfg(not(windows))]
            {
                let _ = profile;
                anyhow::bail!("此执行端未启用 Windows 原生终端。")
            }
        } else {
            let mount = spec.mount.context("此执行端未启用隔离终端。")?;
            let mut command = linux_command("/bin/bash");
            command.args([
                "--noprofile",
                "--norc",
                "-p",
                "-c",
                SUPERVISOR,
                "workspace",
                "/usr/bin/bwrap",
            ]);
            sandbox(&mut command).arg("--bind").arg(mount).args([
                "/workspace",
                "--chdir",
                "/workspace",
                "--",
                "/bin/bash",
                "--noprofile",
                "--norc",
                "-p",
                "-s",
            ]);
            command
        };
        Self::start_process(command, powershell)
    }

    fn start_process(mut command: Command, powershell: bool) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("无法启动持久终端。")?;
        #[cfg(windows)]
        let job = match super::super::windows::protect_process(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let mut input = child.stdin.take().context("无法连接持久终端输入。")?;
        if powershell {
            input.write_all(b"\n")?;
        }
        let mut stdout = child.stdout.take().context("无法连接持久终端输出。")?;
        let capture = Arc::new((Mutex::new(Capture::default()), Condvar::new()));
        let receiver = capture.clone();
        thread::spawn(move || {
            let (capture, changed) = &*receiver;
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = stdout.read(&mut buffer) {
                let Ok(mut output) = capture.lock() else {
                    return;
                };
                output.push(&buffer[..n]);
                changed.notify_one();
            }
            if let Ok(mut output) = capture.lock() {
                output.eof = true;
                changed.notify_one();
            }
        });
        Ok(Self {
            input: Some(input),
            child,
            capture,
            #[cfg(windows)]
            _job: job,
            powershell,
        })
    }

    fn run(
        &mut self,
        script: &str,
        cwd: Option<&str>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Value> {
        ensure!(!stopped(), "已停止本轮。");
        let start = Instant::now();
        let tag = format!("\x1e{}:", Uuid::new_v4().simple());
        let (state, changed) = &*self.capture;
        let lock_error = |_| anyhow::anyhow!("持久终端输出状态不可用。");
        {
            let mut capture = state.lock().map_err(lock_error)?;
            ensure!(!capture.eof, "终端已经退出，请重新运行命令以开启新终端。");
            *capture = Capture {
                marker: tag.as_bytes().to_vec(),
                ..Capture::default()
            };
        }
        let request = if self.powershell {
            powershell_request(script, cwd, &tag)
        } else {
            bash_request(script, cwd, &tag)
        };
        let input = self.input.as_mut().context("终端已经退出。")?;
        input
            .write_all(request.as_bytes())
            .context("无法向终端发送命令。")?;
        input.flush()?;
        let mut capture = state.lock().map_err(lock_error)?;
        let (status, code) = loop {
            if stopped() {
                break ("stopped", None);
            }
            if let Some(code) = capture.code {
                break (if code == 0 { "ok" } else { "failed" }, Some(code));
            }
            if capture.eof {
                let tail = std::mem::take(&mut capture.tail);
                capture.keep(&tail);
                break ("closed", None);
            }
            if start.elapsed() >= TIMEOUT {
                break ("timeout", None);
            }
            capture = changed
                .wait_timeout(capture, Duration::from_millis(40))
                .map_err(|_| anyhow::anyhow!("持久终端输出状态不可用。"))?
                .0;
        };
        Ok(
            json!({"status":status,"exit_code":code,"output":super::super::plain(&String::from_utf8_lossy(&capture.kept)),
            "output_truncated":capture.truncated,"elapsed_ms":start.elapsed().as_millis()}),
        )
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(None) => thread::sleep(Duration::from_millis(15)),
                _ => return,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn bash_request(script: &str, cwd: Option<&str>, tag: &str) -> String {
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\"'\"'"));
    let prelude = cwd.map_or_else(String::new, |path| {
        format!("builtin cd -- {} && ", quote(&format!("/workspace/{path}")))
    });
    format!(
        "{prelude}builtin eval -- {} </dev/null; builtin printf '%s%s\\037' {} \"$?\"\n",
        quote(script),
        quote(tag)
    )
}

fn powershell_request(script: &str, cwd: Option<&str>, tag: &str) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let body = cwd.map_or_else(
        || script.to_owned(),
        |path| {
            format!(
                "Set-Location -LiteralPath 'Workspace:\\{}' -ErrorAction Stop\n{script}",
                path.replace('\'', "''")
            )
        },
    );
    let source = STANDARD.encode(body);
    let tag = tag.trim_start_matches('\x1e');
    format!(
        "$LASTEXITCODE=0; try {{ . ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{source}')))); if ($?) {{ $__ct_code=0 }} elseif ($LASTEXITCODE) {{ $__ct_code=$LASTEXITCODE }} else {{ $__ct_code=1 }} }} catch {{ Write-Error -ErrorAction Continue -ErrorRecord $_; $__ct_code=1 }}; [Console]::Write(([string][char]30)+'{tag}'+$__ct_code+([string][char]31))\n"
    )
}

#[derive(Default)]
struct Capture {
    kept: Vec<u8>,
    tail: Vec<u8>,
    marker: Vec<u8>,
    code: Option<i32>,
    eof: bool,
    truncated: bool,
}

impl Capture {
    fn keep(&mut self, data: &[u8]) {
        let end = (OUTPUT_BYTES - self.kept.len()).min(data.len());
        self.kept.extend_from_slice(&data[..end]);
        self.truncated |= end != data.len();
    }

    fn push(&mut self, data: &[u8]) {
        if self.marker.is_empty() || self.code.is_some() {
            return;
        }
        let mut tail = std::mem::take(&mut self.tail);
        tail.extend_from_slice(data);
        if let Some(start) = tail
            .windows(self.marker.len())
            .position(|bytes| bytes == self.marker)
        {
            let status = &tail[start + self.marker.len()..];
            if let Some(end) = status.iter().take(12).position(|byte| *byte == 31)
                && let Some(code) = std::str::from_utf8(&status[..end])
                    .ok()
                    .and_then(|code| code.parse().ok())
            {
                self.keep(&tail[..start]);
                self.code = Some(code);
                return;
            }
        }
        let remainder = self.marker.len() + 12;
        let end = tail.len().saturating_sub(remainder);
        self.keep(&tail[..end]);
        self.tail.extend_from_slice(&tail[end..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_a_split_marker_even_after_truncating_output() {
        let mut output = Capture {
            marker: b"\x1ect:".to_vec(),
            ..Capture::default()
        };
        output.push(&vec![b't'; OUTPUT_BYTES + 200]);
        output.push(b"last bytes\x1e");
        output.push(b"ct:2\x1f");
        assert_eq!(output.code, Some(2));
        assert_eq!(output.kept.len(), OUTPUT_BYTES);
        assert!(output.truncated);
    }
}
