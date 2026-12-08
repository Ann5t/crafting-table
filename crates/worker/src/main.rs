mod attachment_tool;
mod followup;
mod model;
mod model_http;
mod net;
mod nexus;
mod pdf;
mod photo;
mod replies;
mod research;
mod transport;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Write},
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
        ensure!(
            !pair.id.is_empty() && !pair.token.is_empty(),
            "配对文件缺少设备身份或凭据"
        );
        let server = net::endpoint(&pair.server)?
            .as_str()
            .trim_end_matches('/')
            .to_owned();
        Ok(Self {
            server,
            pair,
            http: net::client(Duration::from_secs(45), None)?,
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

fn flush(remote: &NodeClient, dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let receipt: Value = serde_json::from_reader(BufReader::new(File::open(&path)?))
            .context("待回传的回执无法读取")?;
        let id = Uuid::parse_str(receipt["id"].as_str().context("待回传的任务缺少编号")?)?;
        let has_output = receipt["output"]["bytes"].is_u64();
        if has_output {
            transport::stage_output(remote, dir, id, &receipt)?;
        }
        remote.post("finish", &receipt)?;
        fs::remove_file(&path)?;
        if has_output {
            transport::remove_output(dir, id)?;
        }
        sync_directory(dir)?;
    }
    Ok(())
}

fn cycle(remote: &NodeClient, dir: &Path, caps: &[&str], wait_for_job: bool) -> Result<Duration> {
    flush(remote, dir)?;
    let job = remote.post(
        "claim",
        &json!({"caps":caps,"managed_connections":true,"streamed_inputs":true,"live_replies":true,
            "chat_images":true,"conversation_followup":true,"model_effort":true,"literal_chat":true,
            "attachment_reads":true,"stop_reply":true,
            "wait_for_job":wait_for_job}),
    )?;
    if job.is_null() {
        // A center without long polling still returns null immediately.
        return Ok(Duration::from_secs(2));
    }
    if job["idle"] == true {
        return Ok(Duration::ZERO);
    }
    let id = Uuid::parse_str(job["id"].as_str().context("任务缺少编号")?)?;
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
                let smaller = original.and_then(|path| photo::for_model(&job, path, dir));
                let input = smaller.as_ref().map(|file| file.path()).or(original);
                model::chat(&job, remote, &reply, input).map(|receipt| (receipt, None))
            })(),
            Some("research") => (|| {
                let input =
                    transport::download_input(remote, dir, identity, &job["research"]["input"])?;
                let result = research::run(&job, input.as_ref().map(|file| file.path()))?;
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
            return Ok(Duration::ZERO);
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
    receipt["id"] = identity["id"].clone();
    receipt["lease"] = identity["lease"].clone();
    save_receipt(dir, id, &receipt)?;
    flush(remote, dir)?;
    Ok(Duration::ZERO)
}

fn capabilities() -> Vec<&'static str> {
    let mut caps = model::capabilities();
    caps.extend(research::capabilities());
    if pdf::available() {
        caps.push("pdf");
    }
    caps
}

const USAGE: &str = "工作台执行端（Crafting Table Worker）\n\n\
    crafting-table-worker <配对文件> [--once]\n\
    crafting-table-worker --capabilities\n\
    crafting-table-worker codex-status\n\
    crafting-table-worker codex-login [--device-auth]\n\
    crafting-table-worker codex-bind <工作目录> <会话编号>\n\
    crafting-table-worker nexus-devices <Nexus 中心地址>\n\
    crafting-table-worker --version";

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [op, ticket] if op == "attachment-mcp" => return attachment_tool::serve(Path::new(ticket)),
        [op] if op == "--capabilities" => {
            println!("{}", serde_json::to_string(&capabilities())?);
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
    let remote = Arc::new(NodeClient::connect(config)?);
    let (dir, _lock) = private_spool(config)?;
    if !once && remote.pair.id == "center" {
        let remote = remote.clone();
        thread::Builder::new()
            .name("crafting-table-cloud-codex".into())
            .spawn(move || research::cloud_codex(&remote))?;
    }
    const CAPABILITY_REFRESH: Duration = Duration::from_secs(15);
    let mut caps = capabilities();
    let mut refresh = Instant::now() + CAPABILITY_REFRESH;
    let mut previous = String::new();
    loop {
        if Instant::now() >= refresh {
            caps = capabilities();
            refresh = Instant::now() + CAPABILITY_REFRESH;
        }
        let tick = cycle(&remote, &dir, &caps, !once);
        if once {
            tick?;
            return Ok(());
        }
        let wait = match tick {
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
        thread::sleep(wait);
    }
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
