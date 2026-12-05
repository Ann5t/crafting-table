//! Hub：注册表 + 调度 + 任务状态。
//!
//! 传输是 TCP + 每行一个 JSON（NDJSON），信封就是 `nexus_protocol::Envelope`。
//! 选 NDJSON 不是因为优雅，是因为 Python 那套节点协议就是这个格式——
//! 新旧实现能直接互通，迁移期不用停机。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use nexus_protocol::{Caps, Envelope, matches, sha256_hex};
use nexus_store::{JobRecord, Store};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

pub type Shared = Arc<Mutex<State>>;

#[derive(Default)]
pub struct State {
    pub nodes: HashMap<String, Node>,
    pub jobs: HashMap<String, Job>,
    pub seq: u64,
    pub conn_seq: u64,
    pub store: Option<Arc<Store>>,
    pub files: HashMap<String, Transfer>,
    pub codes: HashMap<String, f64>,
    pub stopped: bool,
    /// 被踢下线的节点：重连一律拒绝，直到解除
    pub revoked: std::collections::HashSet<String>,
    /// 分片传输最近一次的节点回报（received/done），接口层拿来转述
    pub last_chunk_reply: HashMap<String, Value>,
    pub xfer_seq: u64,
}

pub struct Node {
    pub id: String,
    pub name: String,
    pub caps: Caps,
    pub tx: mpsc::UnboundedSender<String>,
    pub online: bool,
    pub load: f64,
    pub last_seen: f64,
    pub conn_id: u64,
    pub quarantined: bool,
    /// 用来让这条连接主动断开（踢下线）
    pub shutdown: Arc<tokio::sync::Notify>,
    /// 这条连接的对端 IP：直传时告诉另一台往哪连
    pub peer: String,
}

/// 心跳丢多久算离线。
pub const OFFLINE_AFTER: f64 = 3.0;
/// 单任务默认超时（秒）。
pub const JOB_TIMEOUT: f64 = 600.0;

#[derive(Clone, Debug)]
pub struct Transfer {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub name: String,
    pub bytes: usize,
    pub data_b64: String,
    pub error: Option<String>,
    /// 节点回报的原始字段（直传时要用 port / sha256 等）
    pub meta: Map<String, Value>,
}

pub struct Job {
    pub id: String,
    pub expr: String,
    pub cmd: String,
    pub node: String,
    pub status: String,
    pub lines: Vec<String>,
    pub artifacts: Vec<String>,
    pub outputs: Map<String, Value>,
    pub timeout: f64,
    pub duration: Option<f64>,
    pub started: f64,
    /// 幂等键：同一个键还在跑时，不再派第二次
    pub idem: String,
    pub attempt: u32,
    pub max_retries: u32,
    /// 派发时带的环境变量，重试时沿用
    pub env: Map<String, Value>,
    /// 重启时被标成失败的（节点还可能补报）
    pub lost: bool,
}

/// 重试需要带上的现场：命令、去哪台、第几次、预算、幂等键、超时、环境变量
type RetryInfo = (String, String, String, u32, u32, String, f64, Map<String, Value>);

/// 重启后修正任务状态：重启前没跑完的，重启后一定没在跑。
pub fn reconcile_restored(status: &str) -> &str {
    match status {
        "running" => "failed",
        "pending" => "cancelled",
        other => other,
    }
}

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn to_record(j: &Job) -> JobRecord {
    JobRecord {
        id: j.id.clone(),
        expr: j.expr.clone(),
        cmd: j.cmd.clone(),
        node: j.node.clone(),
        status: j.status.clone(),
        lines: j.lines.clone(),
        artifacts: j.artifacts.clone(),
        timeout: j.timeout,
        duration: j.duration,
        started: j.started,
    }
}

/// 把某个任务的最新状态写回库。失败不影响内存里的结果。
fn persist(s: &State, id: &str) {
    if let Some(st) = &s.store
        && let Some(j) = s.jobs.get(id)
    {
        let _ = st.save_job(&to_record(j));
    }
}

fn parse_caps(env: &Envelope) -> Caps {
    serde_json::from_value(env.payload.get("caps").cloned().unwrap_or(json!({}))).unwrap_or_default()
}

fn line(env: &Envelope) -> String {
    serde_json::to_string(env).unwrap_or_default()
}

/// 起一个 hub，返回共享状态和监听端口。
/// 生成一个 8 位一次性配对码，10 分钟有效。
pub fn new_code(state: &Shared) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    let code: String = buf
        .iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect();
    let mut s = state.lock().expect("state");
    s.codes.insert(code.clone(), now() + 600.0);
    println!("[hub] 配对码 {code}（10 分钟内有效）");
    code
}

fn take_code(s: &mut State, code: &str) -> bool {
    match s.codes.get(code).copied() {
        Some(exp) if exp > now() => {
            s.codes.remove(code);
            true
        }
        _ => false,
    }
}

fn clean_id(raw: &str) -> String {
    let id: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect::<String>()
        .to_uppercase();
    if id.is_empty() {
        "NODE".to_string()
    } else {
        id
    }
}

pub async fn serve(bind: &str, store: Option<Arc<Store>>) -> std::io::Result<(Shared, u16)> {
    let listener = TcpListener::bind(bind).await?;
    let port = listener.local_addr()?.port();
    let state: Shared = Arc::new(Mutex::new(State::default()));

    if let Some(st) = &store {
        let mut s = state.lock().expect("state");
        s.store = Some(st.clone());
        for rec in st.load_jobs() {
            s.seq = s.seq.max(
                rec.id
                    .trim_start_matches("J-")
                    .parse::<u64>()
                    .unwrap_or(0),
            );
            // 重启后没人还在跑：running → failed，pending → cancelled
            let status = reconcile_restored(&rec.status).to_string();
            let lost = status != rec.status && status == "failed";
            let mut lines = rec.lines.clone();
            if status != rec.status {
                lines.push(format!(
                    "（hub 重启时状态为 {}，已标记为 {}）",
                    rec.status, status
                ));
            }
            s.jobs.insert(
                rec.id.clone(),
                Job {
                    id: rec.id,
                    expr: rec.expr,
                    cmd: rec.cmd,
                    node: rec.node,
                    status,
                    lost,
                    lines,
                    artifacts: rec.artifacts,
                    outputs: Map::new(),
                    timeout: rec.timeout,
                    idem: String::new(),
                    attempt: 0,
                    max_retries: 0,
                    env: Map::new(),
                    duration: rec.duration,
                    started: rec.started,
                },
            );
        }
    }
    let st = state.clone();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let st2 = st.clone();
            tokio::spawn(handle_conn(sock, st2));
        }
    });

    // 巡检：心跳超时判离线、任务超时判失败
    let sweep = state.clone();
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_millis(500));
        loop {
            iv.tick().await;
            let t = now();
            let mut s = sweep.lock().expect("state");
            for n in s.nodes.values_mut() {
                if n.online && t - n.last_seen > OFFLINE_AFTER {
                    n.online = false;
                    println!("[hub] {} 心跳超时，判离线", n.id);
                }
            }
            for j in s.jobs.values_mut() {
                if j.status == "running" && j.duration.is_none() && t - j.started > j.timeout {
                    j.status = "failed".to_string();
                    j.duration = Some((t - j.started).round());
                    println!("[hub] {} 执行超时", j.id);
                }
            }
        }
    });

    Ok((state, port))
}

async fn handle_conn(sock: TcpStream, state: Shared) {
    // 直传要用：记下这台节点是从哪个 IP 连来的
    let peer_ip = sock
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let (r, w) = sock.into_split();
    let mut reader = BufReader::new(r).lines();

    let first = match reader.next_line().await {
        Ok(Some(l)) => l,
        _ => return,
    };
    let env: Envelope = match serde_json::from_str(&first) {
        Ok(e) => e,
        Err(_) => return,
    };
    let (node_id, caps) = match env.kind.as_str() {
        "node.hello" => {
            let id = env
                .payload
                .get("node_id")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            (id, parse_caps(&env))
        }
        "node.enroll" => {
            let code = env
                .payload
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let ok = {
                let mut s = state.lock().expect("state");
                take_code(&mut s, &code)
            };
            if !ok {
                println!("[hub] 配对码无效或已过期：{code}");
                return;
            }
            let host = env
                .payload
                .get("hostname")
                .and_then(|v| v.as_str())
                .unwrap_or("node");
            (clean_id(host), parse_caps(&env))
        }
        _ => return,
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    // 写给这个节点的通道；被踢时也要能主动结束，否则 socket 关不掉
    let shutdown = Arc::new(tokio::sync::Notify::new());
    let writer_shutdown = shutdown.clone();
    let mut writer = w;
    tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                _ = writer_shutdown.notified() => break,
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
            };
            if writer.write_all(msg.as_bytes()).await.is_err() {
                break;
            }
            if writer.write_all(b"\n").await.is_err() {
                break;
            }
            let _ = writer.flush().await;
        }
    });

    let conn_id = {
        let mut probe = state.lock().expect("state");
        probe.conn_seq += 1;
        probe.conn_seq
    };

    // 被踢过的节点：重连一律拒绝，直到解除
    {
        let s = state.lock().expect("state");
        if s.revoked.contains(&node_id) {
            println!("[hub] 拒绝已封禁节点重连：{node_id}");
            return;
        }
    }

    let welcome = {
        let mut s = state.lock().expect("state");
        s.nodes.insert(
            node_id.clone(),
            Node {
                id: node_id.clone(),
                name: node_id.clone(),
                caps: caps.clone(),
                tx,
                online: true,
                load: 0.0,
                last_seen: now(),
                conn_id,
                quarantined: false,
                shutdown: shutdown.clone(),
                peer: peer_ip.clone(),
            },
        );
        if let Some(st) = &s.store {
            let rec = nexus_store::DeviceRecord {
                id: node_id.clone(),
                os: caps.os.clone(),
                arch: caps.arch.clone(),
                tags: caps.tags.clone(),
                last_seen: now(),
            };
            let _ = st.upsert_device(&rec);
        }
        let w = Envelope::new(
            "node.welcome",
            "",
            json!({ "heartbeat_ms": 1000, "node_id": node_id.clone() }),
        );
        s.nodes.get(&node_id).map(|n| (n.tx.clone(), line(&w)))
    };
    if let Some((tx, msg)) = welcome {
        let _ = tx.send(msg);
    }
    println!(
        "[hub] 节点接入 {node_id}  {}/{}",
        caps.os, caps.arch
    );

    loop {
        let raw = tokio::select! {
            _ = shutdown.notified() => break,
            r = reader.next_line() => match r {
                Ok(Some(line)) => line,
                _ => break,
            },
        };
        let Ok(env) = serde_json::from_str::<Envelope>(&raw) else {
            continue;
        };
        handle_msg(&state, &node_id, conn_id, env);
    }

    let mut s = state.lock().expect("state");
    if let Some(n) = s.nodes.get_mut(&node_id)
        && n.conn_id == conn_id
    {
        n.online = false;
    }
    println!("[hub] 节点断开 {node_id}");
}

fn handle_msg(state: &Shared, node_id: &str, conn_id: u64, env: Envelope) {
    let mut s = state.lock().expect("state");
    let stale = s
        .nodes
        .get(node_id)
        .map(|n| n.conn_id != conn_id)
        .unwrap_or(false);
    if stale {
        return; // 旧连接的残留消息，丢弃
    }
    if let Some(n) = s.nodes.get_mut(node_id) {
        n.last_seen = now();
        n.online = true;
    }
    let cid = env.corr_id.clone();
    let mut retry_info: Option<RetryInfo> = None;
    match env.kind.as_str() {
        "node.heartbeat" => {
            if let Some(n) = s.nodes.get_mut(node_id) {
                n.online = true;
                n.load = env.payload.get("load").and_then(|v| v.as_f64()).unwrap_or(0.0);
            }
        }
        "step.stdout" => {
            if let Some(j) = s.jobs.get_mut(&env.corr_id)
                && let Some(text) = env.payload.get("line").and_then(|v| v.as_str())
            {
                j.lines.push(text.to_string());
            }
        }
        "file.result" | "file.recv.ready" | "file.recv.done" | "file.send.done" => {
            // 分片/直传要转述节点回报的字段，单独留一份
            if env.payload.get("received").is_some() {
                let mut keep = serde_json::Map::new();
                for k in ["received", "done", "duplicate"] {
                    if let Some(v) = env.payload.get(k) {
                        keep.insert(k.to_string(), v.clone());
                    }
                }
                s.last_chunk_reply
                    .insert(env.corr_id.clone(), Value::Object(keep));
                if s.last_chunk_reply.len() > 500 {
                    let old: Vec<String> = s.last_chunk_reply.keys().take(250).cloned().collect();
                    for k in old {
                        s.last_chunk_reply.remove(&k);
                    }
                }
            }
            if let Some(t) = s.files.get_mut(&env.corr_id) {
                t.meta = env.payload.as_object().cloned().unwrap_or_default();
                t.meta.insert("kind".to_string(), Value::String(env.kind.clone()));
                let ok = env.payload.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if ok {
                    t.status = "ok".to_string();
                    t.bytes = env.payload.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(n) = env.payload.get("name").and_then(|v| v.as_str()) {
                        t.name = n.to_string();
                    }
                    if let Some(d) = env.payload.get("data_b64").and_then(|v| v.as_str()) {
                        t.data_b64 = d.to_string();
                    }
                } else {
                    t.status = "failed".to_string();
                    t.error = env
                        .payload
                        .get("error")
                        .and_then(|v| v.as_str())
                        .map(|x| x.to_string());
                }
                // 对端回来的哈希要和我们对得上，不然就当失败（"传坏了自己不知道"最坑）
                if t.status == "ok"
                    && let Some(back) = env.payload.get("sha256").and_then(|v| v.as_str())
                    && !back.is_empty()
                    && back != sha256_hex(&B64.decode(&t.data_b64).unwrap_or_default())
                    && t.kind == "pull"
                {
                    t.status = "failed".to_string();
                    t.error = Some(format!("校验不通过：期望 {back}"));
                    t.data_b64.clear();
                }
            }
        }
        "step.result" | "step.reject" => {
            if let Some(j) = s.jobs.get_mut(&env.corr_id) {
                if j.status == "cancelled" {
                    return;
                }
                let ok = env
                    .payload
                    .get("exit_code")
                    .and_then(|v| v.as_i64())
                    .map(|c| c == 0)
                    .unwrap_or(false);
                let dur = env
                    .payload
                    .get("duration_s")
                    .and_then(|v| v.as_f64())
                    .unwrap_or_else(|| (now() - j.started * 1.0).max(0.0));
                j.duration = Some((dur * 100.0).round() / 100.0);
                let was_lost = j.lost;
                j.lost = false;
                j.status = if ok { "ok" } else { "failed" }.to_string();
                if was_lost {
                    j.lines.push(
                        "（节点重启后补报了结果，状态已按实际结果更新）".to_string(),
                    );
                }
                if let Some(arr) = env.payload.get("artifacts").and_then(|v| v.as_array()) {
                    j.artifacts = arr
                        .iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect();
                }
                if !ok && nexus_retry::should_retry(j.attempt, j.max_retries, true, false) {
                    retry_info = Some((
                        j.expr.clone(),
                        j.cmd.clone(),
                        j.node.clone(),
                        j.attempt,
                        j.max_retries,
                        j.idem.clone(),
                        j.timeout,
                        j.env.clone(),
                    ));
                }
            }
        }
        _ => {}
    }

    // 失败自动重试：同一条命令、同一台机器，attempt + 1
    if let Some((expr, cmd, node, attempt, max, idem, timeout, env_map)) = retry_info {
        s.seq += 1;
        let new_id = format!("J-{:03}", s.seq);
        let env = Envelope::new(
            "job.dispatch",
            &new_id,
            json!({ "cmd": cmd, "workdir": ".", "timeout_s": timeout, "env": Value::Object(env_map.clone()) }),
        );
        if let Some(n) = s.nodes.get(&node) {
            let _ = n.tx.send(line(&env));
        }
        s.jobs.insert(
            new_id.clone(),
            Job {
                id: new_id.clone(),
                expr,
                cmd,
                node,
                status: "running".to_string(),
                lines: Vec::new(),
                artifacts: Vec::new(),
                outputs: Map::new(),
                timeout,
                duration: None,
                started: now(),
                idem,
                attempt: attempt + 1,
                max_retries: max,
                env: env_map,
                lost: false,
            },
        );
        println!("[hub] {new_id} 重试（{}/{}）", attempt + 1, max);
    }

    persist(&s, &cid);
}

/// 取消一个正在跑的任务，并通知节点杀掉进程。
pub fn cancel(state: &Shared, id: &str) -> bool {
    let mut s = state.lock().expect("state");
    let node_id = {
        let Some(job) = s.jobs.get_mut(id) else {
            return false;
        };
        if job.status != "running" {
            return false;
        }
        job.status = "cancelled".to_string();
        job.duration = Some(((now() - job.started) * 100.0).round() / 100.0);
        job.node.clone()
    };
    if let Some(n) = s.nodes.get(&node_id) {
        let env = Envelope::new("job.cancel", id, json!({}));
        let _ = n.tx.send(line(&env));
    }
    persist(&s, id);
    println!("[hub] 取消 {id} → {node_id}");
    true
}

/// 派发结果：可能需要人工确认。
#[derive(Debug, Clone)]
pub struct Ticket {
    pub id: String,
    pub pending: bool,
}

// ---------------------------------------------------------------- 设备管理

/// 改显示名（不影响节点 id，调度和连接都用 id）。
pub fn rename(state: &Shared, id: &str, name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    let mut s = state.lock().expect("state");
    match s.nodes.get_mut(id) {
        Some(n) => {
            n.name = name.to_string();
            println!("[hub] {id} 改名为 {name}");
            true
        }
        None => false,
    }
}

/// 覆盖节点的标签（影响能力匹配）。
pub fn set_tags(state: &Shared, id: &str, tags: Vec<String>) -> bool {
    let mut s = state.lock().expect("state");
    let rec = {
        let Some(n) = s.nodes.get_mut(id) else {
            return false;
        };
        n.caps.tags = tags;
        let rec = nexus_store::DeviceRecord {
            id: n.id.clone(),
            os: n.caps.os.clone(),
            arch: n.caps.arch.clone(),
            tags: n.caps.tags.clone(),
            last_seen: now(),
        };
        println!("[hub] {id} 标签更新：{:?}", n.caps.tags);
        rec
    };
    if let Some(st) = &s.store {
        let _ = st.upsert_device(&rec);
    }
    true
}

/// 踢下线：断连并拒绝重连，直到 `unrevoke`。返回是否成功。
pub fn kick(state: &Shared, id: &str) -> bool {
    let mut s = state.lock().expect("state");
    let exists = s.nodes.contains_key(id);
    if !exists {
        return false;
    }
    s.revoked.insert(id.to_string());
    if let Some(n) = s.nodes.get_mut(id) {
        let _ = n.tx.send(line(&Envelope::new("node.bye", "", json!({ "reason": "kicked" }))));
        n.shutdown.notify_waiters();
        // 把旧发送端换掉：写任务那边 rx 会立刻拿到 None，从而关闭写半边，
        // 节点才会真的看到 EOF 并开始重连（只标记 offline 是关不掉 socket 的）。
        let (dead_tx, _dead_rx) = mpsc::unbounded_channel::<String>();
        n.tx = dead_tx;
        n.online = false;
    }
    s.jobs.values_mut().for_each(|j| {
        if j.node == id && (j.status == "running" || j.status == "pending") {
            j.status = "cancelled".to_string();
        }
    });
    println!("[hub] {id} 被踢下线（拒绝重连）");
    true
}

/// 解除封禁：允许它重新接入。
pub fn unrevoke(state: &Shared, id: &str) -> bool {
    let mut s = state.lock().expect("state");
    let was = s.revoked.remove(id);
    println!("[hub] {id} 解除封禁");
    was
}

/// 隔离：不再接新任务，但保持连接（还能看日志、还能恢复）。
pub fn quarantine(state: &Shared, id: &str, on: bool) -> bool {
    let mut s = state.lock().expect("state");
    match s.nodes.get_mut(id) {
        Some(n) => {
            n.quarantined = on;
            println!("[hub] {id} {}隔离", if on { "" } else { "解除" });
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------- 急停

/// 全局急停：拒接新任务，并把正在跑的全部取消。返回被取消的任务数。
pub fn stop(state: &Shared) -> usize {
    let mut s = state.lock().expect("state");
    s.stopped = true;
    let mut cancelled = Vec::new();
    for j in s.jobs.values_mut() {
        if j.status == "running" || j.status == "pending" {
            j.status = "cancelled".to_string();
            j.duration.get_or_insert(0.0);
            cancelled.push((j.id.clone(), j.node.clone()));
        }
    }
    for (id, node) in &cancelled {
        if let Some(n) = s.nodes.get(node) {
            let _ = n.tx.send(line(&Envelope::new("job.cancel", id, json!({}))));
        }
    }
    let ids: Vec<String> = cancelled.iter().map(|(id, _)| id.clone()).collect();
    drop(s);
    for id in &ids {
        let s = state.lock().expect("state");
        persist(&s, id);
    }
    println!("[hub] 急停：取消 {} 条任务", cancelled.len());
    cancelled.len()
}

/// 恢复：允许新任务。
pub fn resume(state: &Shared) -> bool {
    let mut s = state.lock().expect("state");
    let was = s.stopped;
    s.stopped = false;
    println!("[hub] 恢复接收任务");
    was
}

fn ensure_running(s: &State) -> Result<(), String> {
    if s.stopped {
        Err("E_STOPPED：已急停，先说「恢复」再派任务".to_string())
    } else {
        Ok(())
    }
}

fn pick_node(s: &State, expr: &str) -> Option<(String, mpsc::UnboundedSender<String>)> {
    // node:<id>：直接点名，不走能力匹配
    if let Some(id) = expr.strip_prefix("node:") {
        return s
            .nodes
            .values()
            .find(|n| n.id == id && n.online && !n.quarantined)
            .map(|n| (n.id.clone(), n.tx.clone()));
    }
    s.nodes
        .values()
        .find(|n| n.online && !n.quarantined && matches(expr, &n.caps).unwrap_or(false))
        .map(|n| (n.id.clone(), n.tx.clone()))
}

fn insert_job(s: &mut State, expr: &str, cmd: &str, node: &str, status: &str) -> String {
    s.seq += 1;
    let id = format!("J-{:03}", s.seq);
    s.jobs.insert(
        id.clone(),
        Job {
            id: id.clone(),
            expr: expr.to_string(),
            cmd: cmd.to_string(),
            node: node.to_string(),
            status: status.to_string(),
            lines: Vec::new(),
            artifacts: Vec::new(),
            outputs: serde_json::Map::new(),
            timeout: 600.0,
            duration: None,
            started: now(),
            idem: String::new(),
            attempt: 0,
            max_retries: 0,
            env: Map::new(),
            lost: false,
        },
    );
    id
}

/// 带策略的派发：L3 拒绝，L2 挂起等确认，其余直接派。
pub fn dispatch_checked(state: &Shared, expr: &str, cmd: &str) -> Result<Ticket, String> {
    match nexus_policy::classify(cmd) {
        nexus_policy::Risk::L3 => Err(format!("E_POLICY_301：高危命令被拦截：{cmd}")),
        nexus_policy::Risk::L2 => {
            let mut s = state.lock().expect("state");
            ensure_running(&s)?;
            let (node_id, _tx) = pick_node(&s, expr).ok_or_else(|| format!("没有节点满足：{expr}"))?;
            let id = insert_job(&mut s, expr, cmd, &node_id, "pending");
            persist(&s, &id);
            println!("[hub] {id} 待确认（L2：{cmd}）");
            Ok(Ticket { id, pending: true })
        }
        _ => {
            let id = dispatch(state, expr, cmd)?;
            Ok(Ticket { id, pending: false })
        }
    }
}

/// 人工确认一条待确认的任务。
pub fn confirm(state: &Shared, id: &str) -> Result<(), String> {
    let mut s = state.lock().expect("state");
    let (node_id, cmd) = {
        let j = s.jobs.get_mut(id).ok_or_else(|| "没有这个任务".to_string())?;
        if j.status != "pending" {
            return Err(format!("{id} 不在待确认状态"));
        }
        (j.node.clone(), j.cmd.clone())
    };
    let tx = s
        .nodes
        .get(&node_id)
        .map(|n| n.tx.clone())
        .ok_or_else(|| format!("{node_id} 不在了"))?;
    let env = Envelope::new(
        "job.dispatch",
        id,
        json!({ "cmd": cmd, "workdir": ".", "timeout_s": 600 }),
    );
    let _ = tx.send(line(&env));
    if let Some(j) = s.jobs.get_mut(id) {
        j.status = "running".to_string();
        j.started = now();
    }
    persist(&s, id);
    println!("[hub] {id} 已确认执行");
    Ok(())
}

/// 拒绝一条待确认的任务。
pub fn reject(state: &Shared, id: &str) -> bool {
    let mut s = state.lock().expect("state");
    let ok = match s.jobs.get_mut(id) {
        Some(j) if j.status == "pending" => {
            j.status = "cancelled".to_string();
            j.duration = Some(0.0);
            true
        }
        _ => false,
    };
    if ok {
        persist(&s, id);
        println!("[hub] {id} 被拒绝");
    }
    ok
}

/// 直传编排用：给某台节点发一条消息，并登记一条传输记录。
///
/// 返回传输号；节点的回报会落到 `state.files[id]`（含原始 `meta`）。
pub fn send_tracked(
    state: &Shared,
    expr: &str,
    msg: &str,
    payload: Value,
) -> Result<String, String> {
    let mut s = state.lock().expect("state");
    ensure_running(&s)?;
    let (node_id, tx) = pick_node(&s, expr).ok_or_else(|| format!("没有节点满足：{expr}"))?;
    s.xfer_seq += 1;
    let id = format!("F-{:03}", s.xfer_seq);
    let name = payload
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    s.files.insert(
        id.clone(),
        Transfer {
            id: id.clone(),
            kind: msg.to_string(),
            status: "pending".to_string(),
            name,
            bytes: 0,
            data_b64: String::new(),
            error: None,
            meta: Map::new(),
        },
    );
    let env = Envelope::new(msg, &id, payload);
    let _ = tx.send(line(&env));
    println!("[hub] {msg} {id} → {node_id}");
    Ok(id)
}

/// 某台节点从 hub 看到的来源 IP（直传时告诉对端往哪连）。
pub fn peer_of(state: &Shared, expr: &str) -> Option<(String, String)> {
    let s = state.lock().expect("state");
    s.nodes
        .values()
        .find(|n| n.online && !n.quarantined && matches(expr, &n.caps).unwrap_or(false))
        .map(|n| (n.id.clone(), n.peer.clone()))
}

/// 把文件推到节点上。返回传输号，结果异步回填到 `state.files`。
pub fn push_file(state: &Shared, expr: &str, path: &str, data: &[u8]) -> Result<String, String> {
    let mut s = state.lock().expect("state");
    ensure_running(&s)?;
    let (node_id, tx) = pick_node(&s, expr).ok_or_else(|| format!("没有节点满足：{expr}"))?;
    s.xfer_seq += 1;
    let id = format!("F-{:03}", s.xfer_seq);
    s.files.insert(
        id.clone(),
        Transfer {
            id: id.clone(),
            kind: "push".to_string(),
            status: "pending".to_string(),
            name: path.to_string(),
            bytes: data.len(),
            data_b64: String::new(),
            error: None,
            meta: Map::new(),
        },
    );
    // 大文件切块发：每块 256 KiB，节点按 seq 追加，
    // 重传时已收到的块会被跳过 —— 断点续传就是这么来的。
    const CHUNK: usize = 256 * 1024;
    let whole_sha = sha256_hex(data);
    let chunks: Vec<&[u8]> = if data.len() > CHUNK {
        data.chunks(CHUNK).collect()
    } else {
        vec![data]
    };
    let total = chunks.len();
    for (seq, piece) in chunks.iter().enumerate() {
        let mut payload = json!({
            "path": path,
            "bytes": data.len(),
            "sha256": whole_sha,
            "data_b64": B64.encode(piece),
        });
        if total > 1 {
            payload["seq"] = json!(seq);
            payload["total"] = json!(total);
        }
        let _ = tx.send(line(&Envelope::new("file.push", &id, payload)));
    }
    println!("[hub] 推文件 {id} → {node_id}  {path}（{}B，{} 片）", data.len(), total);
    Ok(id)
}

/// 发一片：和 push_file 的切块走同一条消息，只是由调用方决定分片。
pub struct Chunk<'a> {
    pub expr: &'a str,
    pub path: &'a str,
    pub seq: usize,
    pub total: usize,
    pub sha: &'a str,
    pub piece: &'a [u8],
    pub whole_bytes: usize,
}

pub fn send_chunk(state: &Shared, c: &Chunk<'_>) -> Result<String, String> {
    let mut s = state.lock().expect("state");
    ensure_running(&s)?;
    let (_node_id, tx) = pick_node(&s, c.expr).ok_or_else(|| format!("没有节点满足：{}", c.expr))?;
    s.xfer_seq += 1;
    let id = format!("F-{:03}", s.xfer_seq);
    s.files.insert(
        id.clone(),
        Transfer {
            id: id.clone(),
            kind: "push".to_string(),
            name: c.path.to_string(),
            status: "pending".to_string(),
            bytes: c.whole_bytes,
            data_b64: String::new(),
            error: None,
            meta: Map::new(),
        },
    );
    let env = Envelope::new(
        "file.push",
        &id,
        json!({
            "path": c.path,
            "bytes": c.whole_bytes,
            "sha256": c.sha,
            "seq": c.seq,
            "total": c.total,
            "data_b64": B64.encode(c.piece),
        }),
    );
    let _ = tx.send(line(&env));
    Ok(id)
}

/// 从节点拉一个文件。结果异步回填。
pub fn pull_file(state: &Shared, expr: &str, path: &str, max_bytes: usize) -> Result<String, String> {
    let mut s = state.lock().expect("state");
    ensure_running(&s)?;
    let (node_id, tx) = pick_node(&s, expr).ok_or_else(|| format!("没有节点满足：{expr}"))?;
    s.xfer_seq += 1;
    let id = format!("F-{:03}", s.xfer_seq);
    s.files.insert(
        id.clone(),
        Transfer {
            id: id.clone(),
            kind: "pull".to_string(),
            status: "pending".to_string(),
            name: path.to_string(),
            bytes: 0,
            data_b64: String::new(),
            error: None,
            meta: Map::new(),
        },
    );
    let env = Envelope::new("file.pull", &id, json!({ "path": path, "max_bytes": max_bytes }));
    let _ = tx.send(line(&env));
    println!("[hub] 拉文件 {id} ← {node_id}  {path}");
    Ok(id)
}

/// 按能力表达式挑一台在线节点，派一个任务，返回任务号。
pub fn dispatch(state: &Shared, expr: &str, cmd: &str) -> Result<String, String> {
    dispatch_with_timeout(state, expr, cmd, 600.0)
}

/// 同 dispatch，但可以指定超时（适配器里有自己的 timeout_sec）。
pub fn dispatch_with_timeout(
    state: &Shared,
    expr: &str,
    cmd: &str,
    timeout_s: f64,
) -> Result<String, String> {
    dispatch_full(state, expr, cmd, timeout_s, "", 0)
}

/// 完整版：超时 + 幂等键 + 重试预算。
///
/// 幂等键命中"还在跑"的同名任务时直接返回它，不再派第二次。
pub fn dispatch_full(
    state: &Shared,
    expr: &str,
    cmd: &str,
    timeout_s: f64,
    idem: &str,
    max_retries: u32,
) -> Result<String, String> {
    dispatch_ex(state, expr, cmd, timeout_s, idem, max_retries, &Map::new())
}

/// 最完整的一版：还能带环境变量。
pub fn dispatch_ex(
    state: &Shared,
    expr: &str,
    cmd: &str,
    timeout_s: f64,
    idem: &str,
    max_retries: u32,
    env: &Map<String, Value>,
) -> Result<String, String> {
    // 刹车：高危命令在 Hub 侧就拦掉，不进入执行队列
    if nexus_policy::classify(cmd) == nexus_policy::Risk::L3 {
        return Err(format!("E_POLICY_301：高危命令被拦截：{cmd}"));
    }
    // 幂等：同一个键还在跑，就把那条还给你
    if let Some(key) = nexus_retry::normalize_key(idem) {
        let existing = {
            let s = state.lock().expect("state");
            s.jobs
                .values()
                .find(|j| {
                    j.idem == key
                        && (nexus_retry::already_running(&j.status)
                            || now() - j.started < nexus_retry::IDEM_WINDOW)
                })
                .map(|j| j.id.clone())
        };
        if let Some(id) = existing {
            println!("[hub] 幂等命中 {key} → {id}");
            return Ok(id);
        }
    }

    let mut s = state.lock().expect("state");
    ensure_running(&s)?;
    let (node_id, tx) = pick_node(&s, expr).ok_or_else(|| format!("没有节点满足：{expr}"))?;
    s.seq += 1;
    let id = format!("J-{:03}", s.seq);
    s.jobs.insert(
        id.clone(),
        Job {
            id: id.clone(),
            expr: expr.to_string(),
            cmd: cmd.to_string(),
            node: node_id.clone(),
            status: "running".to_string(),
            lines: Vec::new(),
            artifacts: Vec::new(),
            outputs: Map::new(),
            timeout: timeout_s,
            duration: None,
            lost: false,
            started: now(),
            idem: nexus_retry::normalize_key(idem).unwrap_or_default(),
            attempt: 0,
            max_retries,
            env: env.clone(),
        },
    );
    let env = Envelope::new(
        "job.dispatch",
        &id,
        json!({ "cmd": cmd, "workdir": ".", "timeout_s": timeout_s, "env": Value::Object(env.clone()) }),
    );
    let _ = tx.send(line(&env));
    persist(&s, &id);
    println!("[hub] 调度 {id} → {node_id}  [{expr}]");
    Ok(id)
}

























































