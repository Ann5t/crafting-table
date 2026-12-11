use std::{
    cell::RefCell,
    io::{self, BufRead, BufReader, Read, Write},
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    ptr::null,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::{Builder, NamedTempFile};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

pub(super) mod desktop_apps;

const EXE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ct-windows-tools.exe"));
const BROWSER: &str = include_str!("windows/browser.cjs");
const RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

pub(super) fn origin(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.origin().ascii_serialization())
}

pub(super) fn origins(prompt: &str) -> Vec<String> {
    let mut allowed = Vec::new();
    for (start, _) in prompt.match_indices("http") {
        let value = prompt[start..]
            .split(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '"' | '\''
                            | '<'
                            | '>'
                            | '('
                            | ')'
                            | '（'
                            | '）'
                            | '，'
                            | '。'
                            | '；'
                            | '！'
                            | '、'
                    )
            })
            .next()
            .unwrap_or_default();
        if let Some(url) = origin(value)
            && !allowed.contains(&url)
        {
            allowed.push(url);
            if allowed.len() == 8 {
                break;
            }
        }
    }
    allowed
}

pub(super) fn identifier(config: &Path, conversation: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(config.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(conversation.as_bytes());
    format!(
        "CraftingTable.Workspace.{:.24}",
        format!("{:x}", digest.finalize())
    )
}

fn host(spool: &Path) -> Result<Command> {
    let hash = format!("{:x}", Sha256::digest(EXE));
    let path = spool.join(format!("ct-win-tools-{}.exe", &hash[..16]));
    if !path.is_file() {
        let mut staging = NamedTempFile::new_in(spool)?;
        staging.write_all(EXE)?;
        match staging.persist_noclobber(&path) {
            Ok(_) => (),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(tool_process(&path))
}

pub(super) fn persistent_command(spool: &Path, profile: &str) -> Result<Command> {
    let mut command = host(spool)?;
    command.args(["--persistent-terminal", profile]);
    Ok(command)
}

pub(super) fn protect_process(child: &Child) -> Result<OwnedHandle> {
    let job = kill_on_close()?;
    // SAFETY: the child and job handles are both live for this call.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error()).context("无法管理本机工具进程。");
    }
    Ok(job)
}

pub(super) fn workspace(
    spool: &Path,
    profile: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<PathBuf> {
    let result = Helper::start(host(spool)?, None)?.request(
        &json!({"action":"prepare","profile":profile}),
        Duration::from_secs(8),
        stopped,
    )?;
    let path = PathBuf::from(
        result["path"]
            .as_str()
            .context("Windows 未返回对话工作目录。")?,
    );
    ensure!(
        path.is_absolute() && path.is_dir(),
        "Windows 对话工作目录无法访问。"
    );
    Ok(path)
}

pub(super) fn run(
    spool: &Path,
    profile: &str,
    cwd: &str,
    script: &str,
    shell: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<Value> {
    let start = Instant::now();
    let result = Helper::start(host(spool)?, None)?.request(
        &json!({"action":"run","profile":profile,"cwd":cwd,"script":script,"shell":shell}),
        Duration::from_secs(46),
        stopped,
    );
    if stopped() {
        return Ok(
            json!({"status":"stopped","exit_code":null,"elapsed_ms":start.elapsed().as_millis()}),
        );
    }
    result
}

fn tool_process(bin: &Path) -> Command {
    let mut command = crate::research::command(bin.as_os_str());
    command.env_clear();
    for name in [
        "SystemRoot",
        "WINDIR",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
        "USERDOMAIN",
        "USERNAME",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

fn browser_runtime() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    let tools = exe.parent()?.join("windows-tools");
    let package = tools.join("playwright-core");
    if !package.join("package.json").is_file() {
        return None;
    }
    let bundled = tools.join("node.exe");
    let node = crate::setting_os("CRAFTING_TABLE_NODE")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
        .or_else(|| bundled.is_file().then_some(bundled))
        .or_else(|| {
            std::env::var_os("ProgramFiles")
                .map(|root| PathBuf::from(root).join(r"nodejs\node.exe"))
        })
        .filter(|path| path.is_absolute() && path.is_file())?;
    let edge = std::env::var_os("ProgramFiles(x86)")
        .map(|root| PathBuf::from(root).join(r"Microsoft\Edge\Application\msedge.exe"))
        .is_some_and(|path| path.is_file());
    edge.then_some((node, package))
}

pub(super) struct Automation {
    browser_runtime: Option<(PathBuf, PathBuf)>,
    browser: RefCell<Option<Helper>>,
    desktop: RefCell<Option<Helper>>,
    isolated_qa: bool,
}

impl Automation {
    pub(super) fn new(isolated_qa: bool) -> Self {
        Self {
            browser_runtime: browser_runtime(),
            browser: RefCell::new(None),
            desktop: RefCell::new(None),
            isolated_qa,
        }
    }

    pub(super) fn browser_available(&self) -> bool {
        self.browser_runtime.is_some()
    }

    pub(super) fn browse(
        &self,
        spool: &Path,
        request: &Value,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let (node, package) = self
            .browser_runtime
            .as_ref()
            .context("此 Windows 执行端需要 Edge、Node.js 和 Playwright 浏览器组件。")?;
        let mut browser = self.browser.borrow_mut();
        if browser.is_none() {
            ensure!(
                request["action"] == "open",
                "请先在本轮浏览器里打开一个网页。"
            );
            let mut script = Builder::new().suffix(".cjs").tempfile_in(spool)?;
            script.write_all(BROWSER.as_bytes())?;
            let mut cmd = tool_process(node);
            cmd.arg(script.path()).arg(package);
            *browser = Some(Helper::start(cmd, Some(script))?);
        }
        let result = browser.as_mut().context("浏览器已关闭。")?.request(
            request,
            Duration::from_secs(28),
            stopped,
        );
        if result.is_err() || stopped() {
            browser.take();
        }
        result
    }

    pub(super) fn desktop(
        &self,
        spool: &Path,
        arguments: Value,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let mut desktop = self.desktop.borrow_mut();
        if desktop.is_none() {
            ensure!(
                matches!(arguments["action"].as_str(), Some("select" | "open")),
                "先让 Windows 用户选择本轮可以操作的窗口，或打开独立文本编辑器。"
            );
            let mut command = host(spool)?;
            let isolated = arguments["action"] == "open";
            if isolated {
                command.arg("--isolated-host");
                if self.isolated_qa {
                    command.env("CRAFTING_TABLE_QA_DESKTOP", "1");
                }
            }
            let mut helper = Helper::start(command, None)?;
            helper.finish_on_eof = isolated;
            *desktop = Some(helper);
        }
        let result = desktop.as_mut().context("桌面操控已结束。")?.request(
            &json!({"action":"desktop","arguments":arguments}),
            Duration::from_secs(54),
            stopped,
        );
        if result.is_err() || stopped() {
            desktop.take();
        }
        result
    }
}

struct Helper {
    job: Option<OwnedHandle>,
    child: Child,
    input: Option<ChildStdin>,
    finish_on_eof: bool,
    lines: mpsc::Receiver<Result<Value>>,
    _script: Option<NamedTempFile>,
}

impl Helper {
    fn start(mut command: Command, script: Option<NamedTempFile>) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("无法启动本机工具进程。")?;
        // The helper waits for a request on stdin before starting any subprocesses.
        let job = protect_process(&child).inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })?;
        let input = child.stdin.take().context("无法向本机工具发送请求。")?;
        let stdout = child.stdout.take().context("无法读取本机工具结果。")?;
        let (sender, lines) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut buffer = Vec::new();
                let result = match reader
                    .by_ref()
                    .take(RESPONSE_BYTES + 1)
                    .read_until(b'\n', &mut buffer)
                {
                    Ok(0) => return,
                    Ok(n) if n as u64 <= RESPONSE_BYTES => {
                        serde_json::from_slice(&buffer).context("本机工具返回了无效结果。")
                    }
                    Ok(_) => Err(anyhow::anyhow!("本机工具输出超出上限。")),
                    Err(error) => Err(error.into()),
                };
                let failed = result.is_err();
                if sender.send(result).is_err() || failed {
                    return;
                }
            }
        });
        Ok(Self {
            job: Some(job),
            child,
            input: Some(input),
            finish_on_eof: false,
            lines,
            _script: script,
        })
    }

    fn request(
        &mut self,
        request: &Value,
        limit: Duration,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Value> {
        ensure!(!stopped(), "已停止本轮操作。");
        let input = self.input.as_mut().context("本机工具已关闭。")?;
        serde_json::to_writer(&mut *input, request)?;
        input.write_all(b"\n")?;
        input.flush()?;
        let since = Instant::now();
        loop {
            ensure!(!stopped(), "已停止本轮操作。");
            ensure!(since.elapsed() < limit, "本机工具操作超时。");
            match self.lines.recv_timeout(Duration::from_millis(65)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("本机工具已退出。"),
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        drop(self.input.take());
        if self.finish_on_eof {
            let deadline = Instant::now() + Duration::from_millis(520);
            while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
                thread::sleep(Duration::from_millis(16));
            }
        }
        // Closing the job terminates the helper along with its browser or command children.
        drop(self.job.take());
        let _ = self.child.wait();
    }
}

fn kill_on_close() -> Result<OwnedHandle> {
    // SAFETY: no optional attributes or name. A non-null result is newly owned.
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    ensure!(!handle.is_null(), "无法创建本机工具的进程组。");
    // SAFETY: CreateJobObjectW returned a valid handle owned by this caller.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the information layout and byte length match the selected information class.
    let set = unsafe {
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error()).context("无法设置本机工具的进程清理策略。");
    }
    Ok(job)
}
