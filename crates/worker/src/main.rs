#[cfg(windows)]
mod activity;
mod attachment_tool;
mod device_tool;
mod followup;
mod model;
mod model_http;
mod net;
mod nexus;
mod pdf;
mod photo;
mod replies;
mod research;
mod subagents;
mod transport;
mod workspace;
#[path = "../../../shared/workspaces.rs"]
mod workspaces;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Write},
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    runtime::{Builder as RuntimeBuilder, Runtime},
    sync::watch,
};
use uuid::Uuid;
use zeroize::Zeroizing;

fn setting_os(name: &str) -> Option<OsString> {
    env::var_os(name).or_else(|| {
        let suffix = name.strip_prefix("CRAFTING_TABLE_")?;
        env::var_os(format!("ANTOU_{suffix}"))
    })
}

fn setting(name: &str) -> Option<String> {
    setting_os(name)?.into_string().ok()
}

#[derive(Deserialize)]
struct Pairing {
    server: String,
    id: String,
    token: String,
    #[serde(default)]
    qa: bool,
}

struct NodeClient {
    server: String,
    pair: Pairing,
    http: ureq::Agent,
    async_http: reqwest::Client,
    runtime: Runtime,
}

impl NodeClient {
    fn connect(path: &Path) -> Result<Self> {
        let pair: Pairing = serde_json::from_reader(File::open(path).context("无法读取配对文件")?)?;
        Self::from_pair(pair)
    }

    fn from_pair(pair: Pairing) -> Result<Self> {
        ensure!(
            !pair.id.is_empty() && !pair.token.is_empty(),
            "配对文件缺少设备身份或凭据"
        );
        let server = net::endpoint(&pair.server)?
            .as_str()
            .trim_end_matches('/')
            .to_owned();
        let http = net::client(Duration::from_secs(45), None)?;
        if pair.qa {
            let health: Value =
                net::read_json(http.get(&format!("{server}/api/health")).call()?, 4096)?;
            ensure!(health["qa"] == true, "验收配对文件需要连接验收中枢。");
        }
        Ok(Self {
            server,
            pair,
            http,
            async_http: model_http::client(Duration::from_secs(8), None)?,
            runtime: RuntimeBuilder::new_multi_thread()
                .worker_threads(1)
                .thread_name("crafting-table-chat-http")
                .enable_all()
                .build()?,
        })
    }

    fn request(&self, action: &str, body: &Value) -> Result<ureq::Response> {
        net::post(self.request_builder("POST", action), body)
    }

    fn request_builder(&self, method: &str, action: &str) -> ureq::Request {
        let bearer = Zeroizing::new(format!("Bearer {}", self.pair.token));
        self.http
            .request(method, &format!("{}/node/{action}", self.server))
            .set("Authorization", &bearer)
            .set("X-Device", &self.pair.id)
    }

    fn post(&self, action: &str, body: &Value) -> Result<Value> {
        net::read_json(self.request(action, body)?, 20 * 1024 * 1024)
    }

    fn monitor_stop(
        &self,
        identity: &Value,
        stopped: watch::Sender<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let request = self
            .async_http
            .post(format!("{}/node/pulse", self.server))
            .bearer_auth(&self.pair.token)
            .header("X-Device", &self.pair.id)
            .json(&json!({"id":identity["id"],"lease":identity["lease"],"wait_for_stop":true}));
        self.runtime.spawn(async move {
            loop {
                let start = tokio::time::Instant::now();
                let Some(pulse) = request.try_clone() else {
                    return;
                };
                if let Ok(response) = pulse.send().await
                    && let Ok(receipt) = response.error_for_status()
                    && receipt
                        .json::<Value>()
                        .await
                        .is_ok_and(|value| value["stopped"] == true)
                {
                    let _ = stopped.send(true);
                    return;
                }
                tokio::time::sleep_until(start + Duration::from_secs(5)).await;
            }
        })
    }
}

fn private_spool(config: &Path) -> Result<(PathBuf, File)> {
    let dir = config.with_extension("outbox");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("worker.lock"))?;
    lock.try_lock()
        .context("此设备的执行端已在运行，或回执目录无法加锁")?;
    Ok((dir, lock))
}

fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn save_receipt(dir: &Path, id: Uuid, receipt: &Value) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut writer = BufWriter::new(tmp.as_file_mut());
        serde_json::to_writer(&mut writer, receipt)?;
        writer.flush()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(format!("{id}.json")))?;
    sync_directory(dir)
}

fn send_receipt(
    remote: &NodeClient,
    dir: &Path,
    path: &Path,
    id: Uuid,
    receipt: &Value,
) -> Result<()> {
    let has_output = receipt["output"]["bytes"].is_u64();
    if has_output {
        transport::stage_output(remote, dir, id, receipt)?;
    }
    remote.post("finish", receipt)?;
    fs::remove_file(path)?;
    if has_output {
        transport::remove_output(dir, id)?;
    }
    sync_directory(dir)
}

fn flush(remote: &NodeClient, dir: &Path, running: &HashSet<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "json")
            || path
                .file_stem()
                .and_then(|id| id.to_str())
                .is_some_and(|id| running.contains(id))
        {
            continue;
        }
        let receipt: Value = serde_json::from_reader(BufReader::new(File::open(&path)?))
            .context("待回传的回执无法读取")?;
        let id = Uuid::parse_str(receipt["id"].as_str().context("待回传的任务缺少编号")?)?;
        send_receipt(remote, dir, &path, id, &receipt)?;
    }
    Ok(())
}

fn execute(remote: &NodeClient, config: &Path, dir: &Path, id: Uuid, job: &Value) -> Result<()> {
    let mut tool_log = String::new();
    let lease = job["lease"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("任务缺少租约")?;
    let identity = json!({"id":id.to_string(),"lease":lease});
    let (stopped, stop_signal) = watch::channel(false);
    let monitor = (job["stop_reply"] == true).then(|| remote.monitor_stop(&identity, stopped));
    let outcome = thread::scope(|scope| {
        let (stop, done) = mpsc::channel::<()>();
        let identity = &identity;
        if monitor.is_none() {
            scope.spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    done.recv_timeout(Duration::from_secs(6))
                {
                    let _ = remote.post("pulse", identity);
                }
            });
        }
        let result = match job["kind"].as_str() {
            Some("pdf") => job["pdf"]
                .as_str()
                .context("任务缺少 PDF")
                .and_then(pdf::convert)
                .map(|receipt| (receipt, None)),
            Some("chat" | "followup") => (|| {
                let mut reply = if job["live_replies"] == true {
                    replies::Reply::start(scope, remote, identity, job["live_reasoning"] == true)
                } else {
                    replies::Reply::default()
                };
                if monitor.is_some() {
                    reply.watch_stop(stop_signal.clone());
                }
                let image = transport::download_input(remote, dir, identity, &job["image"])
                    .context("原图未能传到执行端，图片仍保存在对话里。")?;
                let original = image.as_ref().map(|file| file.path());
                let smaller = original.and_then(|path| photo::for_model(job, path, dir));
                let input = smaller.as_ref().map(|file| file.path()).or(original);
                let workspace = job["workspace_id"]
                    .as_str()
                    .map(|id| {
                        workspace::Directories::load(config).begin(
                            id,
                            dir,
                            config,
                            job,
                            remote.pair.qa,
                            &|| reply.stopped(),
                        )
                    })
                    .transpose()?;
                #[cfg(windows)]
                let activity = workspace
                    .as_ref()
                    .and_then(workspace::Session::activity_folder)
                    .map(|folder| activity::start(scope, remote, identity, folder.to_owned()));
                let result = model::chat(
                    job,
                    remote,
                    &reply,
                    input,
                    workspace.as_ref().map(|s| &s.tools),
                );
                #[cfg(windows)]
                if let Some(relay) = activity {
                    relay.finish();
                }
                if let Some(session) = workspace {
                    tool_log = session.log();
                }
                result.map(|receipt| (receipt, None))
            })(),
            Some("research") => (|| {
                let input =
                    transport::download_input(remote, dir, identity, &job["research"]["input"])?;
                let result = research::run(job, input.as_ref().map(|file| file.path()))?;
                Ok((result.receipt, result.output))
            })(),
            _ => Err(anyhow::anyhow!("节点不支持该任务类型")),
        };
        drop(stop);
        result
    });
    if let Some(monitor) = monitor {
        monitor.abort();
        if *stop_signal.borrow() {
            return finish(remote, dir, id, lease, json!({"workspace_log":tool_log}));
        }
    }
    let mut receipt = match outcome {
        Ok((mut receipt, output)) => {
            if let Some(output) = output
                && let Err(error) = transport::save_output(dir, id, output, &mut receipt)
            {
                receipt = json!({"error":error.to_string()});
            }
            receipt
        }
        Err(error) => json!({"error":error.to_string()}),
    };
    if !tool_log.is_empty() {
        receipt["workspace_log"] = json!(tool_log);
    }
    finish(remote, dir, id, lease, receipt)
}

fn finish(
    remote: &NodeClient,
    dir: &Path,
    id: Uuid,
    lease: &str,
    mut receipt: Value,
) -> Result<()> {
    receipt["id"] = json!(id.to_string());
    receipt["lease"] = json!(lease);
    save_receipt(dir, id, &receipt)?;
    send_receipt(remote, dir, &dir.join(format!("{id}.json")), id, &receipt)
}

fn work(remote: &NodeClient, config: &Path, dir: &Path, once: bool) -> Result<()> {
    const CAPABILITY_REFRESH: Duration = Duration::from_secs(15);
    let request_parallel = !once && remote.pair.id == "center";
    let workspace_write = request_parallel && research::codex_writes_workspace();
    thread::scope(|scope| {
        let (finished, completed) = mpsc::channel::<(String, Result<()>)>();
        let mut running = HashSet::new();
        let mut parallel = false;
        let mut delay = Duration::ZERO;
        let (mut caps, mut capability_report) = capabilities(remote.pair.qa);
        let mut directories = workspace::Directories::load(config);
        let mut refresh = Instant::now() + CAPABILITY_REFRESH;
        let mut previous = String::new();
        loop {
            let first = if !parallel && !running.is_empty() {
                Some(completed.recv().context("中枢任务接收中断")?)
            } else if delay.is_zero() {
                None
            } else {
                completed.recv_timeout(delay).ok()
            };
            for (id, outcome) in first.into_iter().chain(completed.try_iter()) {
                running.remove(&id);
                if let Err(error) = outcome {
                    eprintln!("任务回传暂未完成：{error}");
                }
            }
            if Instant::now() >= refresh {
                (caps, capability_report) = capabilities(remote.pair.qa);
                directories = workspace::Directories::load(config);
                refresh = Instant::now() + CAPABILITY_REFRESH;
            }
            let tick: Result<Duration> = (|| {
                // Active tasks post their own result, so this only retries abandoned receipts.
                flush(remote, dir, &running)?;
                let mut request = json!({"caps":caps,"capability_report":capability_report,
                    "managed_connections":true,"streamed_inputs":true,"anthropic_messages":true,
                    "chatgpt_plan":true,
                    "live_replies":true,"chat_images":true,"conversation_followup":true,"model_effort":true,
                    "literal_chat":true,"attachment_reads":true,"stop_reply":true,"wait_for_job":!once,
                    "workspace_activity":cfg!(windows),
                    "workspaces":directories.capabilities(),(workspaces::WINDOWS_TERMINAL):cfg!(windows)});
                if request_parallel {
                    request["parallel_chat"] = Value::Bool(true);
                    request["workspace_write"] = json!(workspace_write);
                }
                let job = remote.post("claim", &request)?;
                if job.is_null() {
                    return Ok(Duration::from_secs(2));
                }
                if job["idle"] == true {
                    return Ok(Duration::ZERO);
                }
                let id = Uuid::parse_str(job["id"].as_str().context("任务缺少编号")?)?;
                parallel = request_parallel && job["parallel_chat"] == true;
                if !parallel {
                    execute(remote, config, dir, id, &job)?;
                    return Ok(Duration::ZERO);
                }
                let reservation = id.to_string();
                let completed_id = reservation.clone();
                let lease = job["lease"].as_str().context("任务缺少租约")?.to_owned();
                let finished = finished.clone();
                match thread::Builder::new().spawn_scoped(scope, move || {
                    let result = panic::catch_unwind(AssertUnwindSafe(|| {
                        execute(remote, config, dir, id, &job)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("执行任务线程异常退出")));
                    let _ = finished.send((completed_id, result));
                }) {
                    Ok(_) => {
                        running.insert(reservation);
                    }
                    Err(error) => {
                        finish(
                            remote,
                            dir,
                            id,
                            &lease,
                            json!({"error":format!("中枢无法启动执行线程：{error}")}),
                        )?;
                    }
                }
                Ok(Duration::ZERO)
            })();
            if once {
                return tick.map(|_| ());
            }
            delay = match tick {
                Ok(wait) => {
                    previous.clear();
                    wait
                }
                Err(error) => {
                    let message = error.to_string();
                    if message != previous {
                        eprintln!("回传或领取暂未完成：{message}");
                        previous = message;
                    }
                    Duration::from_secs(4)
                }
            };
        }
    })
}

fn capabilities(qa: bool) -> (Vec<&'static str>, Value) {
    let mut observations = research::observe_capabilities();
    if pdf::available() {
        observations.push(research::CapabilityObservation::new(
            "pdf",
            true,
            "已核对 PDF 转图组件",
        ));
    }
    let mut caps = model::capabilities(qa);
    caps.extend(observations.iter().map(|entry| entry.id));
    let node = research::node_info();
    let hardware_model: String = node["hardware_model"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(128)
        .collect();
    let report = json!({
        "probe":Uuid::new_v4().to_string(),
        "platform":env::consts::OS,
        "architecture":env::consts::ARCH,
        "hardware_model":hardware_model,
        "cpu_threads":thread::available_parallelism().map_or(0, |count| count.get()),
        "capabilities":observations,
    });
    (caps, report)
}

const USAGE: &str = "工作台执行端（Crafting Table Worker）\n\n\
    crafting-table-worker <配对文件> [--once]\n\
    crafting-table-worker --capabilities\n\
    crafting-table-worker codex-status\n\
    crafting-table-worker codex-login [--device-auth]\n\
    crafting-table-worker codex-bind <工作目录> <会话编号>\n\
    crafting-table-worker workspace-add <配对文件> <名称> <绝对目录>\n\
    crafting-table-worker desktop-app-add <配对文件> <名称> <绝对 exe 路径> [固定参数...]\n\
    crafting-table-worker desktop-app-list <配对文件>\n\
    crafting-table-worker desktop-app-remove <配对文件> <名称>\n\
    crafting-table-worker nexus-devices <Nexus 中心地址>\n\
    crafting-table-worker --version";

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        #[cfg(windows)]
        [op, profile] if op == "--desktop-worker" => {
            return attached_desktop(Path::new(profile));
        }
        [op, ticket] if op == "attachment-mcp" => return attachment_tool::serve(Path::new(ticket)),
        [op, pair, name, root] if op == "workspace-add" => {
            workspace::register(
                Path::new(pair),
                name.to_str().context("名称须为文本")?,
                Path::new(root),
            )?;
            println!("已登记工作目录。");
            return Ok(());
        }
        #[cfg(windows)]
        [op, pair, name, executable, fixed @ ..] if op == "desktop-app-add" => {
            workspace::desktop_app_add(
                Path::new(pair),
                name.to_str().context("登记名须为文本。")?,
                Path::new(executable),
                fixed,
            )?;
            println!("已登记独立桌面应用。");
            return Ok(());
        }
        #[cfg(windows)]
        [op, pair] if op == "desktop-app-list" => {
            let pair = Path::new(pair)
                .canonicalize()
                .context("无法找到本机执行端配对文件。")?;
            ensure!(pair.is_file(), "请选择本机执行端配对文件。");
            let apps = workspace::desktop_app_list(&pair)?;
            println!("{}", serde_json::to_string_pretty(&apps)?);
            return Ok(());
        }
        #[cfg(windows)]
        [op, pair, name] if op == "desktop-app-remove" => {
            workspace::desktop_app_remove(
                Path::new(pair),
                name.to_str().context("登记名须为文本。")?,
            )?;
            println!("已移除独立桌面应用登记。");
            return Ok(());
        }
        [op] if op == "--capabilities" => {
            println!("{}", serde_json::to_string(&capabilities(false).0)?);
            return Ok(());
        }
        [op, url] if op == "nexus-devices" => {
            return nexus::inventory(url.to_str().context("地址须为文本")?);
        }
        [op] if op == "codex-status" => {
            println!("{}", research::codex_status());
            return Ok(());
        }
        [op] if op == "codex-login" => return research::codex_login(false),
        [op, flow] if op == "codex-login" && flow == "--device-auth" => {
            return research::codex_login(true);
        }
        [op, workspace, id] if op == "codex-bind" => {
            research::bind(Path::new(workspace), id.to_str().context("会话编号无效")?)?;
            println!("已绑定当前设备工作目录中的 Codex 会话。");
            return Ok(());
        }
        [op] if op == "--help" || op == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [op] if op == "--version" || op == "-V" => {
            println!(
                "工作台执行端（Crafting Table Worker）{}",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        _ => {}
    }
    let once = matches!(args.as_slice(),[_,opt] if opt=="--once");
    let config = match args.as_slice() {
        [path] | [path, _] if args.len() == 1 || once => Path::new(path),
        _ => bail!("{USAGE}"),
    };
    let config = config.canonicalize().context("无法读取配对文件")?;
    let remote = Arc::new(NodeClient::connect(&config)?);
    let (dir, _lock) = private_spool(&config)?;
    if !once && !remote.pair.qa && remote.pair.id == "center" {
        let remote = remote.clone();
        thread::Builder::new()
            .name("crafting-table-cloud-codex".into())
            .spawn(move || research::cloud_codex(&remote))?;
    }
    work(&remote, &config, &dir, once)
}

#[cfg(windows)]
fn attached_desktop(profile: &Path) -> Result<()> {
    use std::io::{BufRead, Read};

    let profile = profile.canonicalize().context("无法读取本机执行设置")?;
    let mut payload = Zeroizing::new(String::new());
    std::io::stdin().lock().take(8192).read_line(&mut payload)?;
    ensure!(payload.ends_with('\n'), "未收到完整的本机执行配对");
    let pair = serde_json::from_str(&payload)?;
    drop(payload);
    // The application keeps the pipe open while it is in the tray. Its exit
    // closes the pipe even if the session or process was terminated externally.
    thread::Builder::new()
        .name("crafting-table-desktop-lifetime".into())
        .spawn(|| {
            let _ = std::io::stdin().read(&mut [0]);
            std::process::exit(0);
        })?;
    let (dir, _lock) = private_spool(&profile)?;
    let remote = NodeClient::from_pair(pair)?;
    work(&remote, &profile, &dir, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_are_only_sent_over_tls_or_loopback() {
        for bad in [
            "http://10.1.2.3",
            "https://me:pw@host",
            "https://host/#token",
            "ftp://localhost",
        ] {
            assert!(net::endpoint(bad).is_err());
        }
        for good in [
            "http://127.0.0.1:8765",
            "http://[::1]:8765",
            "https://center.example/path",
        ] {
            assert!(net::endpoint(good).is_ok());
        }
    }
    #[test]
    fn receipt_survives_restart_and_same_device_cannot_run_twice() -> Result<()> {
        let base = tempfile::tempdir()?;
        let config = base.path().join("node.json");
        let (spool, lock) = private_spool(&config)?;
        assert!(private_spool(&config).is_err());
        let id = Uuid::from_u128(5);
        let body = json!({"id":id.to_string(),"lease":"test","message":"完成"});
        save_receipt(&spool, id, &body)?;
        drop(lock);
        let (again, _lock) = private_spool(&config)?;
        let read: Value = serde_json::from_reader(File::open(again.join(format!("{id}.json")))?)?;
        assert_eq!(read, body);
        Ok(())
    }
}
