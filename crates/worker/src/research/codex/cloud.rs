use super::{Login, codex_executable, command, login_state, valid_effort, valid_model, workspace};
use crate::NodeClient;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const DEVICE_PAGE: &str = "https://auth.openai.com/codex/device";
const LOGIN_FOR: Duration = Duration::from_secs(600);
const RPC_REPLY: Duration = Duration::from_secs(15);

/// The center's control channel stays responsive while the worker is running a task.
pub(crate) fn run(remote: &NodeClient) {
    let mut state = State::new();
    loop {
        state.poll();
        let waiting = state
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.session.is_some());
        match remote.post("codex", &state.report()) {
            Ok(reply) => {
                let requested = reply["login"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok());
                state.apply(requested);
                thread::sleep(Duration::from_secs(if waiting || requested.is_some() {
                    2
                } else {
                    4
                }));
            }
            Err(_) => {
                state.attempt = None;
                thread::sleep(Duration::from_secs(15));
            }
        }
    }
}

struct State {
    worker: &'static str,
    models: Vec<Value>,
    next_check: Instant,
    next_models: Instant,
    attempt: Option<Attempt>,
}

impl State {
    fn new() -> Self {
        Self {
            worker: "unavailable",
            models: Vec::new(),
            next_check: Instant::now(),
            next_models: Instant::now(),
            attempt: None,
        }
    }

    fn poll(&mut self) {
        if let Some(attempt) = &mut self.attempt
            && let Some(success) = attempt.poll()
        {
            if success {
                self.next_check = Instant::now();
                self.next_models = Instant::now();
            }
            attempt.phase = if success { "done" } else { "failed" };
        }
        if Instant::now() >= self.next_check {
            self.next_check = Instant::now() + Duration::from_secs(15);
            self.inspect();
        }
        if self.worker != "ready"
            && let Some(attempt) = &mut self.attempt
            && attempt.phase == "done"
        {
            attempt.phase = "failed";
        }
    }

    fn inspect(&mut self) {
        let exe = codex_executable();
        let folder = workspace();
        let (worker, ready) = match (exe, folder) {
            (None, _) => ("missing_cli", None),
            (_, None) => ("missing_workspace", None),
            (Some(exe), Some(folder)) => match login_state(&exe) {
                Login::ChatGpt => ("ready", Some((exe, folder))),
                Login::SignedOut => ("signed_out", None),
                Login::Other => ("other_auth", None),
                _ => ("unavailable", None),
            },
        };
        if let Some((exe, folder)) = ready {
            if self.worker != worker || Instant::now() >= self.next_models {
                if let Ok(models) = Rpc::open(&exe, &folder).and_then(|mut rpc| rpc.models()) {
                    self.models = models;
                    self.next_models = Instant::now() + Duration::from_secs(120);
                } else {
                    self.next_models = Instant::now() + Duration::from_secs(15);
                }
            }
        } else {
            self.models.clear();
        }
        self.worker = worker;
    }

    fn apply(&mut self, requested: Option<Uuid>) {
        if requested == self.attempt.as_ref().map(|attempt| attempt.id) {
            return;
        }
        self.attempt = None;
        if let Some(id) = requested {
            self.attempt = Some(Attempt {
                id,
                session: (|| {
                    let exe = codex_executable().context("Codex CLI missing")?;
                    let folder = workspace().context("Codex workspace missing")?;
                    Session::start(&exe, &folder)
                })()
                .ok(),
                phase: "failed",
            });
        }
    }

    fn report(&self) -> Value {
        let login = self.attempt.as_ref().map(|attempt| {
            let id = attempt.id.to_string();
            if let Some(session) = &attempt.session {
                json!({"id":id,"phase":"verify","code":session.code})
            } else {
                json!({"id":id,"phase":attempt.phase})
            }
        });
        json!({"worker":self.worker,"models":self.models,"login":login})
    }
}

struct Attempt {
    id: Uuid,
    session: Option<Session>,
    phase: &'static str,
}

impl Attempt {
    fn poll(&mut self) -> Option<bool> {
        let session = self.session.as_mut()?;
        let result = session.poll()?;
        self.session = None;
        Some(result)
    }
}

struct Session {
    rpc: Rpc,
    login_id: Uuid,
    code: String,
    deadline: Instant,
}

impl Session {
    fn start(exe: &Path, workspace: &Path) -> Result<Self> {
        let mut rpc = Rpc::open(exe, workspace)?;
        let result = rpc.call(
            2,
            "account/login/start",
            json!({"type":"chatgptDeviceCode"}),
        )?;
        ensure!(
            result["type"] == "chatgptDeviceCode" && result["verificationUrl"] == DEVICE_PAGE,
            "unexpected Codex verification page"
        );
        let login_id = Uuid::parse_str(result["loginId"].as_str().context("missing login id")?)?;
        let code = result["userCode"]
            .as_str()
            .filter(|code| {
                (6..=20).contains(&code.len())
                    && code.bytes().all(|byte| {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            })
            .context("invalid verification code")?;
        Ok(Self {
            rpc,
            login_id,
            code: code.to_owned(),
            deadline: Instant::now() + LOGIN_FOR,
        })
    }

    fn poll(&mut self) -> Option<bool> {
        if Instant::now() >= self.deadline {
            return Some(false);
        }
        loop {
            match self.rpc.messages.try_recv() {
                Ok(message) => {
                    if message["method"] == "account/login/completed"
                        && message["params"]["loginId"]
                            .as_str()
                            .and_then(|id| Uuid::parse_str(id).ok())
                            == Some(self.login_id)
                    {
                        return Some(message["params"]["success"] == true);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => return Some(false),
            }
        }
    }
}

struct Rpc {
    child: Child,
    input: ChildStdin,
    messages: mpsc::Receiver<Value>,
}

impl Rpc {
    fn open(exe: &Path, workspace: &Path) -> Result<Self> {
        let mut child = command(exe.as_os_str())
            .args([
                "app-server",
                "--listen",
                "stdio://",
                "-c",
                "model_provider=\"openai\"",
            ])
            .current_dir(workspace)
            .env_remove("CODEX_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child.stdin.take().context("missing Codex stdin")?;
        let output = child.stdout.take().context("missing Codex stdout")?;
        let (send, messages) = mpsc::sync_channel(16);
        let mut rpc = Self {
            child,
            input,
            messages,
        };
        thread::Builder::new()
            .name("crafting-table-codex-rpc".into())
            .spawn(move || {
                let mut output = BufReader::new(output);
                let mut line = Vec::new();
                let mut message = (&mut output).take(256 * 1024);
                while message
                    .read_until(b'\n', &mut line)
                    .ok()
                    .is_some_and(|n| n > 0)
                    && line.last() == Some(&b'\n')
                {
                    if let Ok(value) = serde_json::from_slice(&line)
                        && send.send(value).is_err()
                    {
                        break;
                    }
                    line.clear();
                    message.set_limit(256 * 1024);
                }
            })?;
        rpc.call(1, "initialize", json!({
            "clientInfo":{"name":"crafting-table","title":"Crafting Table","version":env!("CARGO_PKG_VERSION")}
        }))?;
        rpc.write(&json!({"method":"initialized"}))?;
        Ok(rpc)
    }

    fn write(&mut self, message: &Value) -> Result<()> {
        serde_json::to_writer(&mut self.input, message)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        Ok(())
    }

    fn call(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        self.write(&json!({"id":id,"method":method,"params":params}))?;
        let deadline = Instant::now() + RPC_REPLY;
        loop {
            let message = self
                .messages
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
            if message["id"].as_u64() == Some(id) {
                return message.get("result").cloned().context("Codex rejected RPC");
            }
        }
    }

    fn models(&mut self) -> Result<Vec<Value>> {
        let result = self.call(3, "model/list", json!({"limit":64,"includeHidden":false}))?;
        let entries = result["data"].as_array().context("missing Codex models")?;
        Ok(entries
            .iter()
            .filter_map(|entry| {
                if entry["hidden"] == true {
                    return None;
                }
                let id = entry["model"]
                    .as_str()
                    .or_else(|| entry["id"].as_str())
                    .filter(|id| valid_model(id))?;
                let name = entry["displayName"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(id);
                let efforts: Vec<_> = entry["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|option| option["reasoningEffort"].as_str())
                    .filter(|effort| valid_effort(effort))
                    .take(8)
                    .collect();
                Some(json!({"id":id,"name":name,"efforts":efforts,"default":entry["isDefault"]==true}))
            })
            .take(64)
            .collect())
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
