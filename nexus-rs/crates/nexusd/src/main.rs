//! nexusd：一个二进制，既是入口也是执行者。
//!
//! 组合方式：内部起一个 hub（注册表 + 调度），再起一个指向自己的 agent（本机执行）。
//! 远程节点（WSL / 树莓派 / 手机）连到 hub 端口就成了同一张网里的设备。

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    Json, Router,
    response::{IntoResponse, Response},
    extract::{DefaultBodyLimit, Path, State},
    http::{StatusCode, header},
    middleware,
    routing::{get, post},
};
use base64::Engine;
use chrono::Timelike;
use nexus_adapter::Adapter;
use nexus_metrics::{JobStat, Snapshot};
use nexus_search::{Doc, search};
use nexus_script::{default_shell, render as render_script};
use nexus_audit::{Entry, Log as AuditLog};
use nexus_trend::{JobRow, bucketize, render as render_trend};
use nexus_cron::Cron;
use nexus_notify::{Backlog, Budget, Deduper, Notice};
use base64::engine::general_purpose::STANDARD as B64;
use nexus_hub::Shared;
use nexus_memory::{Memory, Meta};
use nexus_store::Store;
use serde::Deserialize;
use serde_json::{Value, json};

const INDEX: &str = include_str!("../../../web/index.html");
const CSS: &str = include_str!("../../../web/style.css");
const JS: &str = include_str!("../../../web/app.js");

struct Schedule {
    id: u32,
    raw: String,
    cron: Cron,
    expr: String,
    cmd: String,
    next: chrono::NaiveDateTime,
}

/// 一个对等 hub。
#[derive(Debug, Clone)]
struct Peer {
    url: String,
    token: String,
}

/// NEXUS_PEERS="http://a:8081|token1,http://b:8082|token2"
fn peers_from_env() -> Vec<Peer> {
    let Ok(raw) = std::env::var("NEXUS_PEERS") else {
        return Vec::new();
    };
    raw.split(',')
        .filter_map(|item| {
            let item = item.trim();
            if item.is_empty() {
                return None;
            }
            let (url, token) = match item.split_once('|') {
                Some((u, t)) => (u.trim().to_string(), t.trim().to_string()),
                None => (item.to_string(), String::new()),
            };
            Some(Peer { url, token })
        })
        .collect()
}

/// 记忆合并规则：对端更新时间更晚才覆盖（本地新写的不会被旧数据盖掉）。
fn take_remote(local_updated: f64, remote_updated: f64) -> bool {
    remote_updated > local_updated + 0.001
}

struct App {
    hub: Shared,
    store: Option<Arc<Store>>,
    mem: Arc<Memory>,
    notices: Mutex<Vec<Value>>,
    schedules: Mutex<Vec<Schedule>>,
    audit: Mutex<AuditLog>,
    audit_path: Option<std::path::PathBuf>,
    adapters: Vec<Adapter>,
    job_adapters: Mutex<std::collections::HashMap<String, String>>,
    webhook: Mutex<Option<String>>,
    dedupe: Mutex<Deduper>,
    thread_seq: Mutex<u64>,
    /// 待确认的自动沉淀
    pending_memory: Mutex<Option<String>>,
    budget: Mutex<Budget>,
    backlog: Mutex<Backlog>,
    /// 用户说过「别推了」的标题（持久化到 muted.txt）
    muted: Mutex<Vec<String>>,
    sched_seq: Mutex<u32>,
    thread: Mutex<Vec<Value>>,
    token: Mutex<String>,
    /// 对等 hub（NEXUS_PEERS="url|token,url|token"）
    peers: Mutex<Vec<Peer>>,
    /// 从对端看到的最新状态：设备镜像 + 上次同步结果
    mirror: Mutex<Value>,
    hub_port: u16,
    started: f64,
}

/// 加密标记：文件以它开头就是"加密过的"
const ENC_PREFIX: &str = "dpapi:";

/// Windows：用 DPAPI 加密，密钥绑定当前用户，拷走文件也解不开。
#[cfg(windows)]
fn dpapi(protect: bool, data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err("DPAPI 调用失败".to_string());
    }
    let out = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe { LocalFree(output.pbData as *mut core::ffi::c_void) };
    Ok(out)
}

/// 把 token 变成"落盘形式"。
fn encode_token(token: &str) -> String {
    #[cfg(windows)]
    {
        if let Ok(blob) = dpapi(true, token.as_bytes()) {
            use base64::Engine;
            return format!("{ENC_PREFIX}{}", B64.encode(blob));
        }
    }
    let _ = ENC_PREFIX;
    token.to_string()
}

/// 从落盘形式还原；不是加密格式就原样当明文。
fn decode_token(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(b64) = raw.strip_prefix(ENC_PREFIX) {
        #[cfg(windows)]
        {
            use base64::Engine;
            if let Ok(blob) = B64.decode(b64)
                && let Ok(plain) = dpapi(false, &blob)
                && let Ok(s) = String::from_utf8(plain)
            {
                return s;
            }
            // 换了用户/换了机器解不开：当作没有，让上层重新生成
            return String::new();
        }
        #[cfg(not(windows))]
        {
            return String::new();
        }
    }
    raw.to_string()
}

/// 访问令牌：NEXUS_TOKEN > 文件 > 随机生成。
/// 生成的会写进 `nexus.token`，重启不变。
fn load_token() -> String {
    if let Ok(t) = std::env::var("NEXUS_TOKEN") {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return t;
        }
    }
    let path = std::env::var("NEXUS_TOKEN_FILE").unwrap_or_else(|_| "nexus.token".to_string());
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let t = decode_token(&raw);
        if !t.is_empty() {
            return t;
        }
    }
    let mut buf = [0u8; 32];
    let _ = getrandom::fill(&mut buf);
    let token: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    write_token_file(&path, &token);
    token
}

/// 写 token：顺手把权限收到 0600（Windows 上做不到就跳过，文档里说清楚）。
fn write_token_file(path: &str, token: &str) {
    let _ = std::fs::write(path, encode_token(token));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

fn token_path() -> String {
    std::env::var("NEXUS_TOKEN_FILE").unwrap_or_else(|_| "nexus.token".to_string())
}

/// 常数时间比较：不让响应时间泄露"前几位对不对"。
fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// 除了静态页，所有 /api 都要求 `Authorization: Bearer <token>` 或 `?token=`。
async fn require_token(
    State(app): State<Arc<App>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    if !req.uri().path().starts_with("/api") {
        return Ok(next.run(req).await);
    }
    let header_ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| token_eq(t, &app.token.lock().expect("token")))
        .unwrap_or(false);
    let query_ok = req
        .uri()
        .query()
        .map(|q| {
            let token = app.token.lock().expect("token").clone();
            q.split('&').any(|kv| match kv.strip_prefix("token=") {
                Some(v) => token_eq(v, &token),
                None => false,
            })
        })
        .unwrap_or(false);
    if header_ok || query_ok {
        Ok(next.run(req).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn meta_json(m: &Meta) -> Value {
    json!({
        "name": m.name, "title": m.title, "scope": m.scope,
        "updated": m.updated, "bytes": m.bytes,
    })
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn host() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "local".to_string())
        .to_uppercase()
}

// ---------------------------------------------------------------- 视图

fn nodes_json(app: &App) -> Vec<Value> {
    let s = app.hub.lock().expect("hub");
    let revoked = s.revoked.clone();
    let mut v: Vec<Value> = s
        .nodes
        .values()
        .map(|n| {
            json!({
                "id": n.id,
                "name": n.name,
                "quarantined": n.quarantined,
                "revoked": revoked.contains(&n.id),
                "os": n.caps.os,
                "arch": n.caps.arch,
                "tags": n.caps.tags,
                "software": n.caps.software,
                "commands": n.caps.commands,
                "status": if n.online { "online" } else { "offline" },
                "load": n.load,
            })
        })
        .collect();
    v.sort_by_key(|n| n["id"].as_str().unwrap_or("").to_string());
    v
}

fn jobs_json(app: &App) -> Vec<Value> {
    let s = app.hub.lock().expect("hub");
    let mut v: Vec<Value> = s
        .jobs
        .values()
        .map(|j| {
            json!({
                "id": j.id,
                "expr": j.expr,
                "cmd": j.cmd,
                "node": j.node,
                "candidates": [j.node],
                "status": j.status,
                "lines": j.lines,
                "artifacts": j.artifacts,
                "outputs": j.outputs,
                "duration": j.duration,
                "started": j.started,
                "risk": nexus_policy::classify(&j.cmd).as_str(),
            })
        })
        .collect();
    v.sort_by_key(|j| j["id"].as_str().unwrap_or("").to_string());
    v
}

// ---------------------------------------------------------------- 对话（规则版）

fn extract_cmd(t: &str) -> Option<String> {
    for kw in ["跑一下", "跑", "执行", "运行"] {
        if let Some(i) = t.find(kw) {
            let rest = t[i + kw.len()..]
                .trim_start_matches([' ', '：', ':', '，', '、'])
                .trim();
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

fn resolve(app: &Arc<App>, t: &str) -> String {
    let l = t.to_lowercase();
    // 先看有没有直接点名某台机器（id 或显示名），优先级最高
    {
        let s = app.hub.lock().expect("hub");
        for n in s.nodes.values() {
            let id = n.id.to_lowercase();
            let name = n.name.to_lowercase();
            if (!id.is_empty() && l.contains(&id)) || (!name.is_empty() && name != id && l.contains(&name)) {
                return format!("node:{}", n.id);
            }
        }
    }
    if l.contains("wsl") {
        "tag:wsl".to_string()
    } else if l.contains("树莓") || l.contains("rpi") {
        "tag:rpi".to_string()
    } else if l.contains("手机") || l.contains("android") {
        "os=android".to_string()
    } else {
        format!("os={}", std::env::consts::OS)
    }
}

fn reply_text(app: &Arc<App>, text: &str, idem: &str) -> (String, Option<Value>) {
    let t = text.trim();

    // 上一条问了「要不要记」，先看这句是不是回答
    // 先把值取出来再判断：直接 if let 里锁，后面再锁会死锁（std Mutex 不可重入）
    let pending_now = app.pending_memory.lock().expect("pending").clone();
    if let Some(pending) = pending_now {
        if t == "记" || t == "记住" || t == "要" || t.starts_with("记下") {
            *app.pending_memory.lock().expect("pending") = None;
            let line = format!("自动沉淀：{}", pending.trim());
            return match app.mem.append("global", &line) {
                Ok(_) => ("记下了。".to_string(), None),
                Err(e) => (format!("没记成：{e}"), None),
            };
        }
        if t == "不" || t == "算了" || t == "不用" {
            *app.pending_memory.lock().expect("pending") = None;
            return ("好，不记。".to_string(), None);
        }
    }

    if t.contains("简报") && !t.starts_with("定时简报") {
        let b = brief_value(app);
        let lines = b["lines"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        return (lines, None);
    }

    if t.contains("提醒") {
        let n = app.notices.lock().expect("notices");
        let total = n.len();
        let unread = n.iter().filter(|x| x["read"] == json!(false)).count();
        return (format!("提醒 {total} 条，未读 {unread} 条。"), None);
    }

    if let Some(rest) = t.strip_prefix("记住") {
        let line = rest.trim_start_matches([':', '：', ' ', '，']).trim();
        if line.is_empty() {
            return ("要记住什么？说「记住：xxx」。".to_string(), None);
        }
        // 回复里也要用抹除后的内容：记忆落盘时脱敏了，会话里却把原样复述一遍，
        // 等于把秘密从文件搬到了聊天记录里。
        let redacted_info = nexus_memory::scrub(line);
        let safe = redacted_info.text;
        let redacted = redacted_info.hits > 0;
        return match app.mem.append("global", line) {
            Ok(_) => (
                if redacted {
                    format!("记住了：{safe}\n（里面像密钥的部分已经抹掉了）")
                } else {
                    format!("记住了：{safe}")
                },
                None,
            ),
            Err(e) => (format!("记不进去：{e}"), None),
        };
    }

    if t.contains("记忆") {
        let items = app.mem.list();
        if items.is_empty() {
            return ("还没有记忆。说「记住：xxx」开始。".to_string(), None);
        }
        let list = items
            .iter()
            .map(|m| format!("{}  {}  ({}B)", m.name, m.title, m.bytes))
            .collect::<Vec<_>>()
            .join("\n");
        return (format!("现在有 {} 条记忆：\n{}", items.len(), list), None);
    }

    if let Some(rest) = t.strip_prefix("跑适配器") {
        let id = rest.split_whitespace().next().unwrap_or("");
        let Some(a) = app.adapters.iter().find(|a| a.id == id) else {
            return (format!("没有这个适配器：{id}"), None);
        };
        let mut params = std::collections::BTreeMap::new();
        params.insert("workdir".to_string(), ".".to_string());
        let cmd = build_adapter_cmd(a, &params);
        let expr = if a.os.is_empty() { "*".to_string() } else { format!("os={}", a.os[0]) };
        let env_map: serde_json::Map<String, Value> = a
        .render_env(&params)
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    match nexus_hub::dispatch_ex(
        &app.hub,
        &expr,
        &cmd,
        a.run.timeout_sec as f64,
        "",
        a.retry.max,
        &env_map,
    ) {
            Ok(id) => {
                app.job_adapters.lock().expect("ja").insert(id.clone(), a.id.clone());
                app.audit("dispatch.adapter", &a.id, true, id.clone());
                return (
                    format!("好，用适配器 {} 跑了（{id}）。", a.id),
                    Some(json!({ "id": id })),
                );
            }
            Err(e) => return (format!("跑不了：{e}"), None),
        }
    } else if t.contains("适配器") {
        if app.adapters.is_empty() {
            return (
                "还没有适配器。把 YAML 放进 adapters/ 目录再重启。".to_string(),
                None,
            );
        }
        let list = app
            .adapters
            .iter()
            .map(|a| format!("{}  {}  {}s", a.id, a.display, a.run.timeout_sec))
            .collect::<Vec<_>>()
            .join("\n");
        return (format!("{} 个适配器：\n{list}", app.adapters.len()), None);
    }

    if t.contains("趋势") {
        let rows: Vec<nexus_trend::JobRow> = {
            let st = app.hub.lock().expect("hub");
            st.jobs
                .values()
                .map(|j| nexus_trend::JobRow {
                    started: j.started,
                    status: j.status.clone(),
                    duration: j.duration.unwrap_or(0.0),
                })
                .collect()
        };
        let buckets = nexus_trend::bucketize(&rows, now(), 12);
        let text = nexus_trend::render(&buckets, 18, |h| {
            chrono::DateTime::from_timestamp(h as i64, 0)
                .map(|dt| dt.with_timezone(&chrono::Local).format("%H:00").to_string())
                .unwrap_or_else(|| "--:--".to_string())
        });
        return (format!("最近 12 小时：\n{text}"), None);
    }

    if t.trim() == "审计" {
        let items = app
            .audit
            .lock()
            .map(|l| l.recent(10))
            .unwrap_or_default();
        if items.is_empty() {
            return ("还没有操作记录。".to_string(), None);
        }
        let body = items
            .iter()
            .map(|e| {
                format!(
                    "{} {} {} {}",
                    if e.ok { "✓" } else { "✗" },
                    e.action,
                    e.target,
                    e.detail
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        return (format!("最近 {} 条操作：\n{body}", items.len()), None);
    }

    // 以 $ 开头：当成 shell 命令直接跑（手机没法打中文时的入口）
    if let Some(rest) = t.strip_prefix("$ ") {
        let cmd = rest.trim();
        if cmd.is_empty() {
            return ("$ 后面写命令。".to_string(), None);
        }
        let expr = resolve(app, t);
        return match nexus_hub::dispatch_full(&app.hub, &expr, cmd, 600.0, idem, 0) {
            Ok(id) => {
                app.audit("dispatch", cmd, true, format!("{id} via $"));
                (format!("跑了（{id}）。"), Some(json!({ "id": id })))
            }
            Err(e) => (format!("派不出去：{e}"), None),
        };
    }

    if t.contains("换令牌") || t.contains("轮换令牌") {
        let mut buf = [0u8; 32];
        let _ = getrandom::fill(&mut buf);
        let fresh: String = buf.iter().map(|b| format!("{b:02x}")).collect();
        {
            let mut tk = app.token.lock().expect("token");
            *tk = fresh.clone();
        }
        if std::env::var("NEXUS_TOKEN").is_err() {
            write_token_file(&token_path(), &fresh);
        }
        app.audit("token.rotate", "hub", true, "");
        return (
            format!("新令牌：{fresh}\\n旧令牌立刻失效，记得用新的重新打开界面。"),
            None,
        );
    }

    // 「在 <机器> 上说 xxx」→ 指定机器念
    if t.starts_with("在 ")
        && let Some((node_part, text)) = t[3..].split_once("上说")
    {
        let text = text.trim().to_string();
        if text.is_empty() {
            return ("要念什么？说「说 你好」。".to_string(), None);
        }
        let expr = resolve(app, node_part);
        let cmd = format!("speak {text}");
        return match nexus_hub::dispatch_full(&app.hub, &expr, &cmd, 60.0, "", 0) {
            Ok(id) => {
                app.audit("speak", &text, true, &id);
                (format!("念了（{id}）。"), None)
            }
            Err(e) => (format!("没法念：{e}"), None),
        };
    }

    // 「说 xxx」→ 派一个 speak 到节点（语音播报）
    if t == "说" || t.starts_with("说 ") || t.starts_with("说：") || t.starts_with("说:") {
        let text = t
            .trim_start_matches('说')
            .trim_start_matches([' ', '：', ':'])
            .trim()
            .to_string();
        if text.is_empty() {
            return ("要念什么？说「说 你好」。".to_string(), None);
        }
        let expr = resolve(app, "");
        let cmd = format!("speak {text}");
        return match nexus_hub::dispatch_full(&app.hub, &expr, &cmd, 60.0, "", 0) {
            Ok(id) => {
                app.audit("speak", &text, true, &id);
                (format!("念了（{id}）。"), None)
            }
            Err(e) => (format!("没法念：{e}"), None),
        };
    }

    if let Some(rest) = t.strip_prefix("搜") {
        let q = rest.trim();
        if q.is_empty() {
            return ("要搜什么？例如：搜 应力".to_string(), None);
        }
        let docs = collect_docs(app);
        let hits = search(&docs, q, 8);
        if hits.is_empty() {
            return (format!("没搜到「{q}」。"), None);
        }
        let body = hits.iter().map(|h| h.line()).collect::<Vec<_>>().join("\n");
        return (format!("搜到 {} 条：\n{body}", hits.len()), None);
    }

    if let Some(rest) = t.strip_prefix("通知") {
        let rest = rest.trim();
        if rest.is_empty() {
            let url = app.webhook.lock().expect("webhook").clone();
            return (
                match url {
                    Some(u) => format!("通知已接到 {u}。改成别的：通知 <url>"),
                    None => "还没有通知渠道。设置：通知 http://127.0.0.1:9999/hook".to_string(),
                },
                None,
            );
        }
        let mut w = app.webhook.lock().expect("webhook");
        *w = Some(rest.to_string());
        return (format!("通知已接到 {rest}。"), None);
    }

    if let Some(rest) = t.strip_prefix("定时简报") {
        let rest = rest.trim();
        let cron = match Cron::parse(rest) {
            Ok(c) => c,
            Err(e) => return (format!("cron 不对：{e}。例如：定时简报 0 8 * * *"), None),
        };
        let now_dt = chrono::Local::now().naive_local();
        let next = cron.next_after(now_dt).unwrap_or(now_dt);
        let mut seq = app.sched_seq.lock().expect("seq");
        *seq += 1;
        let id = *seq;
        drop(seq);
        app.schedules.lock().expect("sched").push(Schedule {
            id,
            raw: rest.to_string(),
            cron,
            expr: String::new(),
            cmd: "__brief__".to_string(),
            next,
        });
        app.audit("schedule.add", &format!("#{id}"), true, "brief");
        return (
            format!("每天这个点推一次简报（#{id}），下次 {}。", next.format("%m-%d %H:%M")),
            None,
        );
    }

    if let Some(rest) = t.strip_prefix("定时") {
        let rest = rest.trim();
        let toks: Vec<&str> = rest.split_whitespace().collect();
        if toks.len() < 6 {
            return (
                "格式：定时 0 8 * * * 在 windows 上跑 echo daily".to_string(),
                None,
            );
        }
        let cron_str = toks[..5].join(" ");
        let tail = toks[5..].join(" ");
        let cron = match Cron::parse(&cron_str) {
            Ok(c) => c,
            Err(e) => return (format!("cron 不对：{e}"), None),
        };
        let cmd = extract_cmd(&tail).unwrap_or_else(|| "echo tick".to_string());
        let expr = resolve(app, &tail);
        let now = chrono::Local::now().naive_local();
        let next = cron.next_after(now).unwrap_or(now);
        let mut seq = app.sched_seq.lock().expect("seq");
        *seq += 1;
        let id = *seq;
        drop(seq);
        app.schedules.lock().expect("sched").push(Schedule {
            id,
            raw: cron_str.clone(),
            cron,
            expr: expr.clone(),
            cmd: cmd.clone(),
            next,
        });
        return (
            format!(
                "定时任务 #{id} 已建：{cron_str} → {expr} 执行「{cmd}」，下次 {}。",
                next.format("%m-%d %H:%M")
            ),
            None,
        );
    }

    if t.contains("添加设备") || t.contains("配对") {
        let code = nexus_hub::new_code(&app.hub);
        return (
            format!(
                "配对码：{code}（10 分钟，一次性）\n\n在设备上执行：\n  nexus-agentd --hub 127.0.0.1:{} --code {code}\n\n（不在同一台机器上，先用 SSH 反向隧道把 {} 送过去。）",
                app.hub_port, app.hub_port
            ),
            None,
        );
    }

    if t.contains("设备") || t.contains("节点") {
        let nodes = nodes_json(app);
        let list = nodes
            .iter()
            .map(|n| {
                format!(
                    "{}  {}/{}  {}",
                    n["id"].as_str().unwrap_or("?"),
                    n["os"].as_str().unwrap_or("?"),
                    n["arch"].as_str().unwrap_or("?"),
                    n["status"].as_str().unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        return (format!("现在网里有 {} 个节点：\n{}", nodes.len(), list), None);
    }

    if t.contains("取消") {
        let target = {
            let s = app.hub.lock().expect("hub");
            s.jobs
                .values()
                .filter(|j| j.status == "running")
                .max_by(|a, b| a.started.partial_cmp(&b.started).unwrap_or(std::cmp::Ordering::Equal))
                .map(|j| j.id.clone())
        };
        if let Some(id) = target {
            let ok = nexus_hub::cancel(&app.hub, &id);
            return (
                if ok { format!("已取消 {id}。") } else { format!("{id} 已经结束了。") },
                None,
            );
        }
        return ("现在没有正在跑的任务。".to_string(), None);
    }

    if t.contains("急停") || t.contains("全停") {
        let n = nexus_hub::stop(&app.hub);
        app.audit("stop", "hub", true, format!("cancelled={n}"));
        return (
            format!("已急停：取消 {n} 条在跑的任务，新任务一律拒绝。说「恢复」继续。"),
            None,
        );
    }

    if t.trim() == "恢复" || t.trim() == "恢复运行" {
        let was = nexus_hub::resume(&app.hub);
        app.audit("resume", "hub", true, format!("was_stopped={was}"));
        return (
            if was { "已恢复，可以继续派任务了。" } else { "本来就没停。" }.to_string(),
            None,
        );
    }

    // GUI 动作：点击 / 输入 / 按键。都要人工确认（L2），所以走 dispatch_checked。
    let gui_cmd = if let Some(rest) = t.strip_prefix("点击") {
        Some(format!("click {}", rest.trim()))
    } else if let Some(rest) = t.strip_prefix("输入") {
        Some(format!("type {}", rest.trim()))
    } else if let Some(rest) = t.strip_prefix("按键") {
        let k = rest.trim();
        Some(format!("key {{{}}}", k.to_uppercase()))
    } else {
        None
    };
    if let Some(cmd) = gui_cmd {
        let expr = resolve(app, t);
        return match nexus_hub::dispatch_checked(&app.hub, &expr, &cmd) {
            Ok(ticket) => {
                app.audit("dispatch", &cmd, !ticket.pending, format!("{} gui", ticket.id));
                if ticket.pending {
                    (
                        format!("GUI 动作要确认（L2）：在「任务」里点确认才执行（{}）。", ticket.id),
                        None,
                    )
                } else {
                    (format!("好，{} 已下发（{}）。", cmd, ticket.id), None)
                }
            }
            Err(e) => (format!("派不出去：{e}"), None),
        };
    }

    let maybe_cmd = if t.contains("窗口") || t.trim().eq_ignore_ascii_case("windows") {
        Some("windows".to_string())
    } else if t.contains("截图") || t.to_lowercase().contains("screenshot") {
        Some("screenshot".to_string())
    } else {
        extract_cmd(t)
    };
    if let Some(cmd) = maybe_cmd {
        let expr = resolve(app, t);
        match nexus_hub::dispatch_checked(&app.hub, &expr, &cmd) {
            Ok(ticket) => {
                let node = {
                    let s = app.hub.lock().expect("hub");
                    s.jobs.get(&ticket.id).map(|j| j.node.clone()).unwrap_or_default()
                };
                app.audit("dispatch", &cmd, !ticket.pending, format!("{} → {}", ticket.id, node));
                let reply = if ticket.pending {
                    format!("这条命令是破坏性的（L2），在「任务」里点确认才会执行（{}）。", ticket.id)
                } else {
                    format!("好，派给 {node} 了（{}）。", ticket.id)
                };
                return (reply, Some(json!({ "id": ticket.id })));
            }
            Err(e) => return (format!("派不出去：{e}"), None),
        }
    }

    // 自动沉淀：看着像长期约定，先问一句再写
    if nexus_memory::should_distill(t) {
        // NEXUS_AUTO_CONFIRM=1 时免确认直接写（默认关闭：写记忆是"记得住"的事，先问一句更稳）
        if std::env::var("NEXUS_AUTO_CONFIRM").map(|v| v == "1").unwrap_or(false) {
            let line = format!("自动沉淀：{}", t.trim());
            return match app.mem.append("global", &line) {
                Ok(_) => ("记下了（免确认模式）。".to_string(), None),
                Err(e) => (format!("没记成：{e}"), None),
            };
        }
        *app.pending_memory.lock().expect("pending") = Some(t.to_string());
        return (
            format!("这句像是要长期记住的：「{t}」。要存进记忆吗？回「记」存下，回「不」就算了。"),
            None,
        );
    }

    (
        "现在会四件事：说「设备」看节点、说「跑 <命令>」执行、说「在 <机器> 上跑 <命令>」指定机器、说「说 你好」让它念出来。"
            .to_string(),
        None,
    )
}

// ---------------------------------------------------------------- HTTP

#[derive(Deserialize)]
struct InMsg {
    text: String,
    #[serde(default)]
    attachment: Option<String>,
    /// 幂等键：同一条请求重发不会派两次
    #[serde(default)]
    key: Option<String>,
}

async fn index() -> ([(header::HeaderName, &'static str); 2], &'static str) {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        INDEX,
    )
}

async fn style() -> ([(header::HeaderName, &'static str); 2], &'static str) {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        CSS,
    )
}

async fn script() -> ([(header::HeaderName, &'static str); 2], &'static str) {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        JS,
    )
}

async fn wait_transfer(app: &App, id: &str) -> Option<nexus_hub::Transfer> {
    for _ in 0..200 {
        {
            let s = app.hub.lock().expect("hub");
            // 等到终态：分片上传时"刚创建"和"已收到"必须分清
            if let Some(t) = s.files.get(id)
                && (t.status == "ok" || t.status == "failed")
            {
                return Some(t.clone());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    None
}

#[derive(Deserialize)]
struct PushReq {
    expr: String,
    path: String,
    data_b64: String,
}

#[derive(Deserialize)]
struct PullReq {
    expr: String,
    path: String,
    #[serde(default)]
    max_bytes: Option<usize>,
}

#[derive(Deserialize)]
struct ChunkReq {
    expr: String,
    path: String,
    seq: usize,
    total: usize,
    #[serde(default)]
    sha256: String,
    data_b64: String,
    #[serde(default)]
    whole_bytes: Option<usize>,
}

/// 上传一片：客户端分片调用，服务端不再受单个请求体大小限制。
async fn file_chunk(State(app): State<Arc<App>>, Json(r): Json<ChunkReq>) -> Json<Value> {
    let piece = match B64.decode(r.data_b64.as_bytes()) {
        Ok(d) => d,
        Err(_) => return Json(json!({ "ok": false, "error": "data_b64 不是合法 base64" })),
    };
    let whole = r.whole_bytes.unwrap_or(0);
    let chunk = nexus_hub::Chunk {
        expr: &r.expr,
        path: &r.path,
        seq: r.seq,
        total: r.total,
        sha: &r.sha256,
        piece: &piece,
        whole_bytes: whole,
    };
    let id = match nexus_hub::send_chunk(&app.hub, &chunk) {
        Ok(id) => id,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    match wait_transfer(&app, &id).await {
        Some(t) => {
            let s = app.hub.lock().expect("hub");
            let extra = s
                .last_chunk_reply
                .get(&t.id)
                .cloned()
                .unwrap_or_else(|| json!({}));
            Json(json!({
                "ok": t.status == "ok",
                "id": t.id,
                "status": t.status,
                "error": t.error,
                "received": extra.get("received").cloned().unwrap_or(json!(0)),
                "done": extra.get("done").cloned().unwrap_or(json!(false)),
                "duplicate": extra.get("duplicate").cloned().unwrap_or(json!(false)),
            }))
        }
        None => Json(json!({ "ok": false, "id": id, "error": "传输超时" })),
    }
}

#[derive(Deserialize)]
struct DirectReq {
    /// 源节点（表达式或 node:<id>）
    from: String,
    /// 目标节点
    to: String,
    /// 源机器上的路径
    path_from: String,
    /// 目标机器上的路径
    path_to: String,
    /// 目标地址覆盖（本机节点的 peer 是 127.0.0.1，跨机时得显式给一个）
    #[serde(default)]
    host: Option<String>,
}

/// 等某条传输收到指定类型的回报（ready / done / result 会先后到）。
async fn wait_meta(app: &App, id: &str, want: &str) -> Option<serde_json::Map<String, Value>> {
    for _ in 0..600 {
        {
            let s = app.hub.lock().expect("hub");
            if let Some(t) = s.files.get(id)
                && t.meta.get("kind").and_then(|v| v.as_str()) == Some(want)
            {
                return Some(t.meta.clone());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    None
}

/// 点对点直传：A 开端口，B 连过去，hub 只在中间传话。
async fn file_direct(
    State(app): State<Arc<App>>,
    Json(r): Json<DirectReq>,
) -> Json<Value> {
    // 1) 源文件多大、哈希是什么（校验要靠它）
    let stat_id = match nexus_hub::send_tracked(
        &app.hub,
        &r.from,
        "file.stat",
        json!({ "path": r.path_from }),
    ) {
        Ok(id) => id,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    let stat = match wait_meta(&app, &stat_id, "file.result").await {
        Some(m) => m,
        None => return Json(json!({ "ok": false, "error": "源节点没回 stat（超时）" })),
    };
    if stat.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = stat.get("error").and_then(|v| v.as_str()).unwrap_or("stat 失败");
        return Json(json!({ "ok": false, "error": format!("读源文件失败：{err}") }));
    }
    let sha = stat.get("sha256").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let bytes = stat.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);

    // 2) 目标节点准备接收
    let target_peer = match r.host.clone().filter(|h| !h.trim().is_empty()) {
        Some(h) => h,
        None => match nexus_hub::peer_of(&app.hub, &r.to) {
            Some((_id, peer)) if !peer.is_empty() => peer,
            _ => return Json(json!({ "ok": false, "error": "目标节点没有可用的来源地址" })),
        },
    };
    let prep_id = match nexus_hub::send_tracked(
        &app.hub,
        &r.to,
        "file.recv.prepare",
        json!({ "path": r.path_to, "sha256": sha, "bytes": bytes }),
    ) {
        Ok(id) => id,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    let ready = match wait_meta(&app, &prep_id, "file.recv.ready").await {
        Some(m) => m,
        None => return Json(json!({ "ok": false, "error": "目标节点没回 ready（超时）" })),
    };
    if ready.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = ready.get("error").and_then(|v| v.as_str()).unwrap_or("prepare 失败");
        return Json(json!({ "ok": false, "error": format!("目标节点准备失败：{err}") }));
    }
    let port = ready.get("port").and_then(|v| v.as_u64()).unwrap_or(0);

    // 3) 让源节点直连过去发数据
    let send_id = match nexus_hub::send_tracked(
        &app.hub,
        &r.from,
        "file.send.direct",
        json!({ "host": target_peer, "port": port, "path": r.path_from }),
    ) {
        Ok(id) => id,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    let sent = match wait_meta(&app, &send_id, "file.send.done").await {
        Some(m) => m,
        None => return Json(json!({ "ok": false, "error": "源节点没回 send.done（超时）" })),
    };
    if sent.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = sent.get("error").and_then(|v| v.as_str()).unwrap_or("发送失败");
        return Json(json!({ "ok": false, "error": format!("发送失败：{err}") }));
    }

    // 4) 收方校验结果
    let done = match wait_meta(&app, &prep_id, "file.recv.done").await {
        Some(m) => m,
        None => return Json(json!({ "ok": false, "error": "等接收结果超时" })),
    };
    app.audit("file.direct", &r.path_to, done.get("ok").and_then(|v| v.as_bool()) == Some(true), "");
    Json(json!({
        "ok": done.get("ok").and_then(|v| v.as_bool()) == Some(true),
        "bytes": done.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0),
        "sha256": done.get("sha256").and_then(|v| v.as_str()).unwrap_or(""),
        "from": r.from,
        "to": r.to,
        "peer": target_peer,
        "error": done.get("error").and_then(|v| v.as_str()).unwrap_or(""),
    }))
}

async fn file_push(State(app): State<Arc<App>>, Json(r): Json<PushReq>) -> Json<Value> {
    let data = match B64.decode(r.data_b64.as_bytes()) {
        Ok(d) => d,
        Err(_) => return Json(json!({ "ok": false, "error": "data_b64 不是合法 base64" })),
    };
    let id = match nexus_hub::push_file(&app.hub, &r.expr, &r.path, &data) {
        Ok(id) => id,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    match wait_transfer(&app, &id).await {
        Some(t) => Json(json!({
            "ok": t.status == "ok", "id": t.id, "status": t.status,
            "bytes": t.bytes, "error": t.error,
        })),
        None => Json(json!({ "ok": false, "id": id, "error": "传输超时" })),
    }
}

async fn file_pull(State(app): State<Arc<App>>, Json(r): Json<PullReq>) -> Json<Value> {
    // 截图这类产物动辄 2–3 MB，默认放到 8 MB
    let limit = r.max_bytes.unwrap_or(8 * 1024 * 1024);
    let id = match nexus_hub::pull_file(&app.hub, &r.expr, &r.path, limit) {
        Ok(id) => id,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    match wait_transfer(&app, &id).await {
        Some(t) => {
            let sha = B64
                .decode(&t.data_b64)
                .map(|d| nexus_protocol::sha256_hex(&d))
                .unwrap_or_default();
            Json(json!({
                "ok": t.status == "ok", "id": t.id, "status": t.status,
                "name": t.name, "bytes": t.bytes, "sha256": sha,
                "data_b64": t.data_b64, "error": t.error,
            }))
        }
        None => Json(json!({ "ok": false, "id": id, "error": "传输超时" })),
    }
}

async fn memory_list(State(app): State<Arc<App>>) -> Json<Value> {
    let items: Vec<Value> = app.mem.list().iter().map(meta_json).collect();
    Json(json!({ "items": items }))
}

async fn memory_get(State(app): State<Arc<App>>, Path(name): Path<String>) -> Json<Value> {
    match app.mem.get(&name) {
        Ok(d) => Json(json!({ "ok": true, "meta": meta_json(&d.meta), "body": d.body })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

#[derive(Deserialize)]
struct MemPut {
    body: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

async fn memory_put(
    State(app): State<Arc<App>>,
    Path(name): Path<String>,
    Json(p): Json<MemPut>,
) -> Json<Value> {
    let title = p.title.unwrap_or_else(|| name.clone());
    let scope = p.scope.unwrap_or_else(|| "global".to_string());
    match app.mem.put(&name, &title, &scope, &p.body) {
        Ok(m) => Json(json!({ "ok": true, "meta": meta_json(&m) })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn memory_delete(State(app): State<Arc<App>>, Path(name): Path<String>) -> Json<Value> {
    match app.mem.delete(&name) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

fn brief_value(app: &App) -> Value {
    let jobs = app.store.as_ref().map(|s| s.load_jobs()).unwrap_or_default();
    let mems = app.mem.list();
    let b = nexus_duty::build(now(), &jobs, &mems);
    let mut lines = b.lines.clone();
    // 把超预算压下来的提醒带进简报
    let suppressed: Vec<String> = app
        .backlog
        .lock()
        .map(|mut b| b.take())
        .unwrap_or_default();
    if !suppressed.is_empty() {
        let shown = suppressed.iter().take(5).cloned().collect::<Vec<_>>().join("、");
        let more = if suppressed.len() > 5 {
            format!(" 等 {} 条", suppressed.len())
        } else {
            String::new()
        };
        lines.push(format!("另有 {} 条被压下的提醒：{shown}{more}", suppressed.len()));
    }
    json!({
        "title": b.title,
        "lines": lines,
        "stats": {
            "total": b.stats.total, "ok": b.stats.ok, "failed": b.stats.failed,
            "cancelled": b.stats.cancelled, "running": b.stats.running,
        },
    })
}

#[derive(Deserialize)]
struct RenameReq {
    name: String,
}

#[derive(Deserialize)]
struct TagsReq {
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct QuarReq {
    on: bool,
}

async fn device_rename(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(r): Json<RenameReq>,
) -> Json<Value> {
    let ok = nexus_hub::rename(&app.hub, &id, &r.name);
    app.audit("device.rename", &id, ok, format!("name={}", r.name));
    Json(json!({ "ok": ok }))
}

async fn device_tags(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(r): Json<TagsReq>,
) -> Json<Value> {
    let ok = nexus_hub::set_tags(&app.hub, &id, r.tags.clone());
    app.audit("device.tags", &id, ok, format!("tags={:?}", r.tags));
    Json(json!({ "ok": ok }))
}

#[derive(Deserialize)]
struct KickReq {
    on: bool,
}

async fn device_kick(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(r): Json<KickReq>,
) -> Json<Value> {
    let ok = if r.on {
        nexus_hub::kick(&app.hub, &id)
    } else {
        nexus_hub::unrevoke(&app.hub, &id)
    };
    app.audit(if r.on { "device.kick" } else { "device.unrevoke" }, &id, ok, "");
    Json(json!({ "ok": ok, "revoked": r.on }))
}

async fn device_quarantine(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(r): Json<QuarReq>,
) -> Json<Value> {
    let ok = nexus_hub::quarantine(&app.hub, &id, r.on);
    app.audit("device.quarantine", &id, ok, format!("on={}", r.on));
    Json(json!({ "ok": ok }))
}

async fn api_enroll(State(app): State<Arc<App>>) -> Json<Value> {
    let code = nexus_hub::new_code(&app.hub);
    Json(json!({ "code": code, "ttl": 600, "hub_port": app.hub_port }))
}

async fn api_brief(State(app): State<Arc<App>>) -> Json<Value> {
    Json(brief_value(&app))
}


/// 从对等 hub 拉一次快照并合并。
async fn sync_once(app: &Arc<App>) {
    let peers = app.peers.lock().map(|p| p.clone()).unwrap_or_default();
    if peers.is_empty() {
        return;
    }
    let mut results = Vec::new();
    let mut devices: Vec<Value> = Vec::new();
    for p in peers {
        let snap = match fetch_peer_snapshot(&p).await {
            Ok(v) => v,
            Err(e) => {
                results.push(json!({ "url": p.url, "ok": false, "error": e }));
                continue;
            }
        };
        let mut taken = 0;
        if let Some(items) = snap.get("memory").and_then(|v| v.as_array()) {
            for it in items {
                let name = it.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let body = it.get("body").and_then(|v| v.as_str()).unwrap_or("");
                let title = it.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let scope = it.get("scope").and_then(|v| v.as_str()).unwrap_or("global");
                let remote_updated = it.get("updated").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if name.is_empty() {
                    continue;
                }
                let local_updated = app
                    .mem
                    .get(name)
                    .map(|d| d.meta.updated)
                    .unwrap_or(0.0);
                if take_remote(local_updated, remote_updated) {
                    let _ = app.mem.put(name, title, scope, body);
                    taken += 1;
                }
            }
        }
        if let Some(ds) = snap.get("devices").and_then(|v| v.as_array()) {
            for d in ds {
                devices.push(d.clone());
            }
        }
        results.push(json!({
            "url": p.url,
            "ok": true,
            "memory_taken": taken,
            "devices": snap.get("devices").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
        }));
    }
    if let Ok(mut m) = app.mirror.lock() {
        *m = json!({ "devices": devices, "last": results });
    }
}

/// 拉对端快照（对端要开着 /api/sync/snapshot）。
async fn fetch_peer_snapshot(peer: &Peer) -> Result<Value, String> {
    let url = format!("{}/api/sync/snapshot", peer.url.trim_end_matches('/'));
    let (status, body) = http_get_json(&url, &peer.token).await?;
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

/// 极简 GET：只用来互相拉快照，不值得引入新依赖。
async fn http_get_json(url: &str, token: &str) -> Result<(u16, String), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "只支持 http://".to_string())?;
    let (hostport, path) = match rest.split_once('/') {
        Some((h, p)) => (h.to_string(), format!("/{p}")),
        None => (rest.to_string(), "/".to_string()),
    };
    let mut stream = tokio::net::TcpStream::connect(&hostport)
        .await
        .map_err(|e| e.to_string())?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {hostport}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let body = match text.split_once("\r\n\r\n") {
        Some((_, b)) => b.to_string(),
        None => String::new(),
    };
    Ok((status, body))
}

/// 每 NEXUS_SYNC_SECS 秒（默认 30）跟对等 hub 对一次账。
fn spawn_sync(app: Arc<App>) {
    if app.peers.lock().map(|p| p.is_empty()).unwrap_or(true) {
        return;
    }
    let secs: u64 = std::env::var("NEXUS_SYNC_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(secs.max(5)));
        loop {
            iv.tick().await;
            sync_once(&app).await;
        }
    });
}

async fn api_sync_snapshot(State(app): State<Arc<App>>) -> Json<Value> {
    let memory: Vec<Value> = app
        .mem
        .list()
        .into_iter()
        .filter_map(|m| app.mem.get(&m.name).ok())
        .map(|d| {
            json!({
                "name": d.meta.name,
                "title": d.meta.title,
                "scope": d.meta.scope,
                "updated": d.meta.updated,
                "bytes": d.meta.bytes,
                "body": d.body,
            })
        })
        .collect();
    let devices = nodes_json(&app);
    Json(json!({ "memory": memory, "devices": devices }))
}

async fn api_sync_now(State(app): State<Arc<App>>) -> Json<Value> {
    sync_once(&app).await;
    let m = app.mirror.lock().map(|x| x.clone()).unwrap_or_else(|_| json!({}));
    Json(json!({ "ok": true, "mirror": m }))
}

async fn api_token_rotate(State(app): State<Arc<App>>) -> Json<Value> {
    let mut buf = [0u8; 32];
    let _ = getrandom::fill(&mut buf);
    let fresh: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    {
        let mut t = app.token.lock().expect("token");
        *t = fresh.clone();
    }
    if std::env::var("NEXUS_TOKEN").is_err() {
        write_token_file(&token_path(), &fresh);
    }
    app.audit("token.rotate", "hub", true, "");
    Json(json!({ "ok": true, "token": fresh }))
}

fn muted_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("NEXUS_MUTED").unwrap_or_else(|_| "muted.txt".to_string()))
}

fn load_muted() -> Vec<String> {
    std::fs::read_to_string(muted_path())
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn save_muted(list: &[String]) {
    let body = list.join("\n");
    let _ = std::fs::write(muted_path(), body);
}

#[derive(Deserialize)]
struct FeedbackReq {
    title: String,
    verdict: String,
}

async fn api_feedback(
    State(app): State<Arc<App>>,
    Json(r): Json<FeedbackReq>,
) -> Json<Value> {
    match r.verdict.as_str() {
        "mute" => {
            let mut m = app.muted.lock().expect("muted");
            if !m.iter().any(|x| x == &r.title) {
                m.push(r.title.clone());
            }
            save_muted(&m);
            app.audit("notice.mute", &r.title, true, "");
            Json(json!({ "ok": true, "muted": m.len() }))
        }
        "useful" => {
            app.audit("notice.useful", &r.title, true, "");
            Json(json!({ "ok": true }))
        }
        _ => Json(json!({ "ok": false, "error": "verdict 只能是 useful 或 mute" })),
    }
}

async fn api_notices(State(app): State<Arc<App>>) -> Json<Value> {
    let used = app
        .budget
        .lock()
        .map(|b| b.used_today())
        .unwrap_or(0);
    let n = app.notices.lock().expect("notices").clone();
    Json(json!({ "items": n, "budget_used": used }))
}

async fn api_notices_read(State(app): State<Arc<App>>) -> Json<Value> {
    let mut n = app.notices.lock().expect("notices");
    for item in n.iter_mut() {
        item["read"] = json!(true);
    }
    Json(json!({ "ok": true, "count": n.len() }))
}

async fn state(State(app): State<Arc<App>>) -> Json<Value> {
    let thread = app.thread.lock().expect("thread").clone();
    let unread = app
        .notices
        .lock()
        .map(|n| n.iter().filter(|x| x["read"] == json!(false)).count())
        .unwrap_or(0);
    let stopped = app.hub.lock().map(|s| s.stopped).unwrap_or(false);
    Json(json!({
        "nodes": nodes_json(&app),
        "peers": app
            .peers
            .lock()
            .map(|p| p.iter().map(|x| json!({ "url": x.url })).collect::<Vec<_>>())
            .unwrap_or_default(),
        "mirror": app.mirror.lock().map(|m| m.clone()).unwrap_or_else(|_| json!({})),
        "jobs": jobs_json(&app),
        "thread": thread,
        "unread": unread,
        "stopped": stopped,
        "version": env!("CARGO_PKG_VERSION"),
        "uptime": (now() - app.started).round(),
    }))
}

#[derive(Deserialize)]
struct CancelReq {
    id: String,
}

#[derive(Deserialize)]
struct ConfirmReq {
    id: String,
    approve: bool,
}

async fn confirm_job(State(app): State<Arc<App>>, Json(r): Json<ConfirmReq>) -> Json<Value> {
    if r.approve {
        match nexus_hub::confirm(&app.hub, &r.id) {
            Ok(()) => {
                app.audit("confirm", &r.id, true, "");
                Json(json!({ "ok": true, "id": r.id }))
            }
            Err(e) => Json(json!({ "ok": false, "error": e })),
        }
    } else {
        let ok = nexus_hub::reject(&app.hub, &r.id);
        app.audit("reject", &r.id, ok, "");
        Json(json!({ "ok": ok, "id": r.id }))
    }
}

async fn cancel(State(app): State<Arc<App>>, Json(req): Json<CancelReq>) -> Json<Value> {
    let ok = nexus_hub::cancel(&app.hub, &req.id);
    Json(json!({ "ok": ok, "id": req.id }))
}

async fn message(State(app): State<Arc<App>>, Json(m): Json<InMsg>) -> Json<Value> {
    let text = m.text.trim().to_string();
    let attach = m.attachment.unwrap_or_default().trim().to_string();
    if text.is_empty() && attach.is_empty() {
        return Json(json!({ "reply": "说点什么。" }));
    }
    let user_item = if attach.is_empty() {
        json!({ "kind": "msg", "role": "user", "text": text, "ts": now() })
    } else {
        json!({ "kind": "msg", "role": "user", "text": text, "attachment": attach, "ts": now() })
    };
    app.push_thread(user_item.clone());

    // 带图的消息不走"命令解析"：图到了，就当聊天处理
    let idem = m.key.unwrap_or_default();
    let (reply, job) = if attach.is_empty() {
        reply_text(&app, &text, &idem)
    } else {
        let name = attach.rsplit('/').next().unwrap_or(&attach).to_string();
        (
            format!("收到图片 {name}（已存为 {attach}）。视觉理解还没接，先留着。"),
            None,
        )
    };
    let bot_item = json!({ "kind": "msg", "role": "bot", "text": reply, "ts": now() });
    let job_item = job.as_ref().map(|j| json!({ "kind": "job", "id": j["id"] }));

    app.push_thread(bot_item.clone());
    if let Some(ji) = &job_item {
        app.push_thread(ji.clone());
    }

    if let Some(st) = &app.store {
        let _ = st.add_thread(&user_item.to_string(), now());
        let _ = st.add_thread(&bot_item.to_string(), now());
        if let Some(ji) = &job_item {
            let _ = st.add_thread(&ji.to_string(), now());
        }
    }

    Json(json!({ "reply": reply, "job": job }))
}

// ---------------------------------------------------------------- 值班提醒

/// 每 5 秒扫一次：任务失败、节点掉线，各提醒一次（同一个只报一次）。
fn spawn_alerts(app: Arc<App>) {
    tokio::spawn(async move {
        let mut seen_failed: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut offline: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(5));
        loop {
            iv.tick().await;
            let (jobs, nodes) = {
                let s = app.hub.lock().expect("hub");
                (
                    s.jobs
                        .values()
                        .map(|j| (j.id.clone(), j.status.clone(), j.node.clone(), j.started))
                        .collect::<Vec<_>>(),
                    s.nodes.values().map(|n| (n.id.clone(), n.online)).collect::<Vec<_>>(),
                )
            };

            for (id, status, node, started) in jobs {
                if status == "failed" && started >= app.started && seen_failed.insert(id.clone()) {
                    app.push_notice(
                        Notice::alert("任务失败", &format!("{id} 在 {node} 失败"), now()),
                        &format!("job:{id}"),
                    );
                    // NEXUS_SPEAK_ON_FAIL=1：任务失败时让那台机器念一句
                    if std::env::var("NEXUS_SPEAK_ON_FAIL").is_ok() {
                        let expr = format!("node:{node}");
                        let text = format!("speak {id} 失败了");
                        let _ = nexus_hub::dispatch_full(&app.hub, &expr, &text, 30.0, "", 0);
                    }
                }
            }
            for (id, online) in nodes {
                if !online && offline.insert(id.clone()) {
                    app.push_notice(
                        Notice::alert("节点离线", &format!("{id} 掉线了"), now()),
                        &format!("node:{id}"),
                    );
                } else if online {
                    offline.remove(&id);
                }
            }
        }
    });
}

impl App {
    /// 往会话里追加一条：自动编号并裁剪。
    ///
    /// 编号是给前端用的：界面按 seq 增量渲染，裁剪不会让下标错位。
    fn push_thread(&self, mut item: Value) {
        let seq = {
            let mut n = self.thread_seq.lock().expect("seq");
            *n += 1;
            *n
        };
        item["seq"] = json!(seq);
        let mut thread = self.thread.lock().expect("thread");
        thread.push(item);
        if thread.len() > 120 {
            let cut = thread.len() - 120;
            thread.drain(0..cut);
        }
    }

    /// 记一条审计：内存环 + 追加到文件（如果配了）。
    fn audit(&self, action: &str, target: &str, ok: bool, detail: impl Into<String>) {
        let e = Entry::new(now(), action, target, ok).with_detail(detail);
        if let Ok(mut log) = self.audit.lock() {
            log.push(e.clone());
        }
        if let Some(path) = &self.audit_path {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(f, "{}", e.line());
            }
        }
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    format: Option<String>,
}

#[derive(Deserialize)]
struct TrendQuery {
    #[serde(default)]
    hours: Option<usize>,
}

async fn api_trend(
    State(app): State<Arc<App>>,
    axum::extract::Query(q): axum::extract::Query<TrendQuery>,
) -> Json<Value> {
    let hours = q.hours.unwrap_or(12).clamp(1, 168);
    let rows: Vec<JobRow> = {
        let s = app.hub.lock().expect("hub");
        s.jobs
            .values()
            .map(|j| JobRow {
                started: j.started,
                status: j.status.clone(),
                duration: j.duration.unwrap_or(0.0),
            })
            .collect()
    };
    let buckets = bucketize(&rows, now(), hours);
    let text = render_trend(&buckets, 18, |h| {
        chrono::DateTime::from_timestamp(h as i64, 0)
            .map(|dt| dt.with_timezone(&chrono::Local).format("%H:00").to_string())
            .unwrap_or_else(|| "--:--".to_string())
    });
    let items: Vec<Value> = buckets
        .iter()
        .map(|b| {
            json!({
                "hour_start": b.hour_start, "total": b.total, "ok": b.ok,
                "failed": b.failed, "duration_sum": b.duration_sum,
            })
        })
        .collect();
    Json(json!({ "items": items, "text": text, "hours": hours }))
}

#[derive(Deserialize)]
struct UploadQuery {
    #[serde(default)]
    name: Option<String>,
}

fn uploads_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("NEXUS_UPLOADS").unwrap_or_else(|_| "uploads".to_string()))
}

#[derive(Deserialize)]
struct ClientLog {
    msg: String,
    #[serde(default)]
    where_: Option<String>,
}

async fn api_job_script(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<AuditQuery>,
) -> Response {
    let _ = q;
    let (cmd, node, started) = {
        let s = app.hub.lock().expect("hub");
        match s.jobs.get(&id) {
            Some(j) => (j.cmd.clone(), j.node.clone(), j.started),
            None => return (axum::http::StatusCode::NOT_FOUND, "没有这个任务").into_response(),
        }
    };
    let os = {
        let s = app.hub.lock().expect("hub");
        s.nodes
            .get(&node)
            .map(|n| n.caps.os.clone())
            .unwrap_or_default()
    };
    let shell = if os.is_empty() { default_shell("") } else { default_shell(&os) };
    let when = chrono::DateTime::from_timestamp(started as i64, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| started.to_string());
    let body = render_script(shell, &cmd, &node, &when, &id);
    let name = format!("{id}.{}", shell.ext());
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (axum::http::header::CONTENT_DISPOSITION, "attachment"),
        ],
        [("x-suggested-name", name.as_str())],
        body,
    )
        .into_response()
}

async fn api_clientlog(Json(r): Json<ClientLog>) -> Json<Value> {
    eprintln!("[client] {} ({})", r.msg, r.where_.unwrap_or_default());
    Json(json!({ "ok": true }))
}

async fn api_upload(
    State(app): State<Arc<App>>,
    axum::extract::Query(q): axum::extract::Query<UploadQuery>,
    body: axum::body::Bytes,
) -> Json<Value> {
    let kind = match nexus_attach::check(&body) {
        Ok(k) => k,
        Err(e) => return Json(json!({ "ok": false, "error": e.0 })),
    };
    let stem = q.name.unwrap_or_else(|| format!("img-{}", now() as u64));
    let name = nexus_attach::safe_name(&stem, kind.ext());
    let dir = uploads_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return Json(json!({ "ok": false, "error": "建不了上传目录" }));
    }
    if std::fs::write(dir.join(&name), &body).is_err() {
        return Json(json!({ "ok": false, "error": "写文件失败" }));
    }
    app.audit("upload", &name, true, format!("{}B", body.len()));
    Json(json!({
        "ok": true, "name": name, "url": format!("/uploads/{name}"),
        "bytes": body.len(), "mime": kind.mime(),
    }))
}

async fn serve_upload(Path(name): Path<String>) -> Response {
    // 只允许纯文件名：挡掉路径穿越
    let bad = name.contains('/') || name.contains('\\') || name.contains("..");
    if bad {
        return (axum::http::StatusCode::BAD_REQUEST, "bad name").into_response();
    }
    let dir = uploads_dir();
    match std::fs::read(dir.join(&name)) {
        Ok(bytes) => {
            let mime = nexus_attach::sniff(&bytes)
                .map(|k| k.mime())
                .unwrap_or("application/octet-stream");
            ([(axum::http::header::CONTENT_TYPE, mime)], bytes).into_response()
        }
        Err(_) => (axum::http::StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn api_audit(
    State(app): State<Arc<App>>,
    axum::extract::Query(q): axum::extract::Query<AuditQuery>,
) -> Response {
    if q.format.as_deref() == Some("jsonl") {
        let body = app
            .audit
            .lock()
            .map(|l| {
                l.recent(1000)
                    .iter()
                    .map(|e| e.line())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        return (
            [
                (axum::http::header::CONTENT_TYPE, "application/x-ndjson"),
                (axum::http::header::CONTENT_DISPOSITION, "attachment; filename=audit.jsonl"),
            ],
            body,
        )
            .into_response();
    }
    let limit = q.limit.unwrap_or(100).min(1000);
    let items: Vec<Value> = app
        .audit
        .lock()
        .map(|l| {
            l.recent(limit)
                .iter()
                .map(|e| json!({
                    "ts": e.ts, "actor": e.actor, "action": e.action,
                    "target": e.target, "ok": e.ok, "detail": e.detail,
                }))
                .collect()
        })
        .unwrap_or_default();
    Json(json!({ "items": items })).into_response()
}

// ---------------------------------------------------------------- 适配器

fn load_adapters(dir: &str) -> Vec<Adapter> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
        if ext != "yaml" && ext != "yml" {
            continue;
        }
        match Adapter::from_file(&p) {
            Ok(a) => {
                println!("[adapter] 载入 {}（{}）", a.id, p.display());
                out.push(a);
            }
            Err(err) => eprintln!("[adapter] 跳过 {}：{err}", p.display()),
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn adapters_json(app: &App) -> Vec<Value> {
    app.adapters
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "display": a.display,
                "os": a.os,
                "software": a.requires.software,
                "license": a.requires.license,
                "timeout_sec": a.run.timeout_sec,
                "inputs": a.inputs.keys().cloned().collect::<Vec<_>>(),
                "artifacts": a.artifacts.len(),
            })
        })
        .collect()
}

/// 命令行参数按 shell 习惯加引号：带空格或特殊字符的包起来。
fn quote_arg(a: &str) -> String {
    if a.is_empty() {
        return "\"\"".to_string();
    }
    let needs = a.chars().any(|c| matches!(c, ' ' | '\t' | '&' | '|' | '>' | '<'));
    if needs { format!("\"{a}\"") } else { a.to_string() }
}

fn build_adapter_cmd(a: &Adapter, params: &std::collections::BTreeMap<String, String>) -> String {
    let args = a.render(params);
    let mut cmd = quote_arg(&a.run.cmd);
    for x in args {
        cmd.push(' ');
        cmd.push_str(&quote_arg(&x));
    }
    cmd
}

#[derive(Deserialize)]
struct RunReq {
    adapter: String,
    #[serde(default)]
    params: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    expr: Option<String>,
}

async fn api_run_adapter(State(app): State<Arc<App>>, Json(r): Json<RunReq>) -> Json<Value> {
    let Some(a) = app.adapters.iter().find(|a| a.id == r.adapter) else {
        return Json(json!({ "ok": false, "error": format!("没有这个适配器：{}", r.adapter) }));
    };
    let mut params = r.params.clone();
    params.entry("workdir".to_string()).or_insert_with(|| ".".to_string());
    let cmd = build_adapter_cmd(a, &params);
    let expr = r.expr.unwrap_or_else(|| {
        if a.os.is_empty() {
            "*".to_string()
        } else {
            format!("os={}", a.os[0])
        }
    });
    let env_map: serde_json::Map<String, Value> = a
        .render_env(&params)
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    match nexus_hub::dispatch_ex(
        &app.hub,
        &expr,
        &cmd,
        a.run.timeout_sec as f64,
        "",
        a.retry.max,
        &env_map,
    ) {
        Ok(id) => {
            app.job_adapters.lock().expect("ja").insert(id.clone(), a.id.clone());
            Json(json!({ "ok": true, "id": id, "cmd": cmd }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// 任务跑完后，用适配器的 parse 规则从输出里提取字段。
fn spawn_adapter_outputs(app: Arc<App>) {
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(2));
        loop {
            iv.tick().await;
            let map = app.job_adapters.lock().expect("ja").clone();
            if map.is_empty() {
                continue;
            }
            let mut done: Vec<(String, String, String)> = Vec::new();
            {
                let s = app.hub.lock().expect("hub");
                for (job_id, adapter_id) in &map {
                    if let Some(j) = s.jobs.get(job_id) {
                        if j.status == "running" || j.status == "pending" || !j.outputs.is_empty() {
                            continue;
                        }
                        done.push((job_id.clone(), adapter_id.clone(), j.lines.join("\n")));
                    }
                }
            }
            for (job_id, adapter_id, text) in done {
                let Some(a) = app.adapters.iter().find(|a| a.id == adapter_id) else {
                    continue;
                };
                let got = a.extract(&text);
                let mut s = app.hub.lock().expect("hub");
                if let Some(j) = s.jobs.get_mut(&job_id) {
                    for (k, v) in got {
                        j.outputs.insert(k, Value::String(v));
                    }
                }
            }
        }
    });
}

/// 把记忆、任务、适配器摊平成可检索的文档。
fn collect_docs(app: &App) -> Vec<Doc> {
    let mut docs: Vec<Doc> = Vec::new();
    {
        let s = app.hub.lock().expect("hub");
        for j in s.jobs.values() {
            docs.push(Doc {
                kind: "job".to_string(),
                id: j.id.clone(),
                title: format!("{} {}", j.id, j.cmd),
                body: format!("{}\n{}", j.node, j.lines.join("\n")),
                ts: j.started,
            });
        }
    }
    {
        let items = app.mem.list();
        for m in items {
            if let Ok(view) = app.mem.get(&m.name) {
                docs.push(Doc {
                    kind: "memory".to_string(),
                    id: m.name.clone(),
                    title: m.title.clone(),
                    body: view.body,
                    ts: m.updated,
                });
            }
        }
    }
    for a in &app.adapters {
        docs.push(Doc {
            kind: "adapter".to_string(),
            id: a.id.clone(),
            title: format!("{} {}", a.id, a.display),
            body: format!("{} {}", a.requires.software, a.requires.license),
            ts: 0.0,
        });
    }
    docs
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

async fn api_search(
    State(app): State<Arc<App>>,
    axum::extract::Query(q): axum::extract::Query<SearchQuery>,
) -> Json<Value> {
    let docs = collect_docs(&app);
    let hits = search(&docs, &q.q, q.limit.unwrap_or(20));
    let items: Vec<Value> = hits
        .iter()
        .map(|h| {
            json!({
                "kind": h.kind, "id": h.id, "title": h.title,
                "snippet": h.snippet, "score": h.score, "ts": h.ts,
            })
        })
        .collect();
    Json(json!({ "q": q.q, "items": items }))
}

async fn api_stop(State(app): State<Arc<App>>) -> Json<Value> {
    let n = nexus_hub::stop(&app.hub);
    app.audit("stop", "hub", true, format!("cancelled={n}"));
    Json(json!({ "ok": true, "cancelled": n, "stopped": true }))
}

async fn api_resume(State(app): State<Arc<App>>) -> Json<Value> {
    let was = nexus_hub::resume(&app.hub);
    app.audit("resume", "hub", true, format!("was_stopped={was}"));
    Json(json!({ "ok": true, "was_stopped": was, "stopped": false }))
}

async fn api_metrics(State(app): State<Arc<App>>) -> Response {
    let mut jobs: std::collections::BTreeMap<String, JobStat> = std::collections::BTreeMap::new();
    let (nodes_online, nodes_total, nodes_q, files) = {
        let s = app.hub.lock().expect("hub");
        for j in s.jobs.values() {
            let e = jobs.entry(j.status.clone()).or_insert_with(|| JobStat {
                status: j.status.clone(),
                count: 0,
                duration_sum: 0.0,
            });
            e.count += 1;
            e.duration_sum += j.duration.unwrap_or(0.0);
        }
        (
            s.nodes.values().filter(|n| n.online).count(),
            s.nodes.len(),
            s.nodes.values().filter(|n| n.quarantined).count(),
            s.files.len(),
        )
    };
    let unread = app
        .notices
        .lock()
        .map(|n| n.iter().filter(|x| x["read"] == json!(false)).count())
        .unwrap_or(0);
    let snap = Snapshot {
        uptime_sec: now() - app.started,
        nodes_online,
        nodes_total,
        nodes_quarantined: nodes_q,
        jobs: jobs.into_values().collect(),
        files,
        notices_unread: unread,
        schedules: app.schedules.lock().map(|s| s.len()).unwrap_or(0),
        adapters: app.adapters.len(),
    };
    (
        [(axum::http::header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        nexus_metrics::render(&snap),
    )
        .into_response()
}

async fn api_adapters(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "items": adapters_json(&app) }))
}

// ---------------------------------------------------------------- 通知

impl App {
    /// 记录一条提醒；去重、免打扰、webhook 都在这里收口。
    fn push_notice(&self, n: Notice, key: &str) {
        // 用户说过别推的，直接不发
        if let Ok(m) = self.muted.lock()
            && nexus_notify::is_muted(&n.title, &m)
        {
            return;
        }
        let send = {
            let mut d = self.dedupe.lock().expect("dedupe");
            d.should_send(key, n.ts)
        };
        if !send {
            return;
        }
        {
            let mut list = self.notices.lock().expect("notices");
            list.push(json!({
                "kind": n.kind, "title": n.title, "body": n.body, "ts": n.ts, "read": false,
            }));
            if list.len() > 50 {
                let cut = list.len() - 50;
                list.drain(0..cut);
            }
        }

        let hour = chrono::Local::now().hour();
        if nexus_notify::in_quiet_hours(hour) && !nexus_notify::allowed_in_quiet(&n.title) {
            return;
        }
        // 失败/离线这类突破每日预算；其余按预算来，超了就只留在界面里
        let critical = nexus_notify::allowed_in_quiet(&n.title);
        let can = self.budget.lock().map(|mut b| b.can_send(n.ts)).unwrap_or(true);
        if !critical && !can {
            // 超预算不丢：攒着，下次简报里一起说
            if let Ok(mut b) = self.backlog.lock() {
                b.push(&n.title);
            }
            return;
        }
        if let Ok(mut b) = self.budget.lock() {
            b.record(n.ts);
        }

        let url = self.webhook.lock().expect("webhook").clone();
        if let Some(url) = url {
            let payload = n.to_payload();
            std::thread::spawn(move || {
                let r = ureq::post(&url)
                    .timeout(std::time::Duration::from_secs(8))
                    .send_json(payload);
                match r {
                    Ok(resp) => println!("[notify] → {url} {}", resp.status()),
                    Err(e) => eprintln!("[notify] 失败 {url}: {e}"),
                }
            });
        }
    }
}

// ---------------------------------------------------------------- 定时任务

/// 每 20 秒看一次有没有到点的定时任务。
fn spawn_schedules(app: Arc<App>) {
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(20));
        loop {
            iv.tick().await;
            let now = chrono::Local::now().naive_local();
            let mut due: Vec<(String, String, u32, String)> = Vec::new();
            {
                let mut list = app.schedules.lock().expect("sched");
                for s in list.iter_mut() {
                    if s.next <= now {
                        due.push((s.expr.clone(), s.cmd.clone(), s.id, s.raw.clone()));
                        s.next = match s.cron.next_after(now) {
                            Some(n) => n,
                            None => now + chrono::Duration::days(1),
                        };
                    }
                }
            }
            for (expr, cmd, id, raw) in due {
                println!("[cron] #{id} 触发 [{raw}] {cmd}");
                // 简报不是命令：生成后直接推提醒（+ webhook），不派给节点
                if cmd == "__brief__" {
                    let b = brief_value(&app);
                    let text = b["lines"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    // 每次简报都是不同的消息：去重键带上分钟，不然同一分钟内只会推一次
                    let key = format!("brief:{id}:{}", (nexus_hub::now() / 60.0) as u64);
                    app.push_notice(Notice::brief(&text, nexus_hub::now()), &key);
                    app.audit("brief.push", &format!("#{id}"), true, "");
                    continue;
                }
                if let Err(e) = nexus_hub::dispatch_checked(&app.hub, &expr, &cmd) {
                    eprintln!("[cron] #{id} 派发失败：{e}");
                }
            }
        }
    });
}

fn schedules_json(app: &App) -> Vec<Value> {
    let list = app.schedules.lock().expect("sched");
    list.iter()
        .map(|s| {
            json!({
                "id": s.id, "cron": s.raw, "expr": s.expr, "cmd": s.cmd,
                "next": s.next.format("%Y-%m-%d %H:%M").to_string(),
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct SchedReq {
    cron: String,
    expr: String,
    cmd: String,
}

#[derive(Deserialize)]
struct NotifyReq {
    url: Option<String>,
}

async fn api_notify_get(State(app): State<Arc<App>>) -> Json<Value> {
    let url = app.webhook.lock().expect("webhook").clone();
    Json(json!({ "url": url }))
}

async fn api_notify_set(State(app): State<Arc<App>>, Json(r): Json<NotifyReq>) -> Json<Value> {
    let url = r.url.unwrap_or_default().trim().to_string();
    {
        let mut w = app.webhook.lock().expect("webhook");
        *w = if url.is_empty() { None } else { Some(url.clone()) };
    }
    println!("[notify] webhook = {url}");
    Json(json!({ "ok": true, "url": if url.is_empty() { None } else { Some(url) } }))
}

async fn api_schedules(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "items": schedules_json(&app) }))
}

async fn api_schedule_add(State(app): State<Arc<App>>, Json(r): Json<SchedReq>) -> Json<Value> {
    let cron = match Cron::parse(&r.cron) {
        Ok(c) => c,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    let now = chrono::Local::now().naive_local();
    let next = cron.next_after(now).unwrap_or(now);
    let mut seq = app.sched_seq.lock().expect("seq");
    *seq += 1;
    let id = *seq;
    drop(seq);
    app.schedules.lock().expect("sched").push(Schedule {
        id,
        raw: r.cron.clone(),
        cron,
        expr: r.expr.clone(),
        cmd: r.cmd.clone(),
        next,
    });
    println!("[cron] 新增 #{id} {cron} → {expr} {cmd}", cron = r.cron, expr = r.expr, cmd = r.cmd);
    app.audit("schedule.add", &format!("#{id}"), true, format!("{} {}", r.cron, r.cmd));
    Json(json!({ "ok": true, "id": id, "next": next.format("%Y-%m-%d %H:%M").to_string() }))
}

async fn api_schedule_del(State(app): State<Arc<App>>, Path(id): Path<u32>) -> Json<Value> {
    let mut list = app.schedules.lock().expect("sched");
    let before = list.len();
    list.retain(|s| s.id != id);
    let ok = list.len() != before;
    drop(list);
    app.audit("schedule.del", &format!("#{id}"), ok, "");
    Json(json!({ "ok": ok }))
}

// ---------------------------------------------------------------- 入口

#[tokio::main]
async fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(8081);

    let db = std::env::var("NEXUS_DB").unwrap_or_else(|_| "nexus.db".to_string());
    let store = match Store::open(&db) {
        Ok(s) => Some(Arc::new(s)),
        Err(e) => {
            eprintln!("[store] 打不开 {db}：{e}");
            None
        }
    };

    let hub_bind = std::env::var("NEXUS_HUB_BIND").unwrap_or_else(|_| "127.0.0.1:0".to_string());
    let (hub, hub_port) = nexus_hub::serve(&hub_bind, store.clone())
        .await
        .expect("hub 起不来");

    // 本机 agent：连自己的 hub
    let local = nexus_agent::Agent {
        id: host(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        tags: vec!["local".to_string()],
        addr: {
            // 本地 agent 连 hub：hub 绑在 0.0.0.0 时走回环
            let host = if hub_bind.starts_with("0.0.0.0") { "127.0.0.1".to_string() } else { hub_bind.split(':').next().unwrap_or("127.0.0.1").to_string() };
            format!("{host}:{hub_port}")
        },
        code: None,
    };
    tokio::spawn(async move {
        local.run().await;
    });

    // 恢复历史时补上 seq：前端按 seq 增量渲染，缺了会重复渲染
    let restored: Vec<Value> = match &store {
        Some(st) => st
            .load_thread(120)
            .into_iter()
            .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
            .enumerate()
            .map(|(i, mut v)| {
                v["seq"] = json!(i as u64 + 1);
                v
            })
            .collect(),
        None => Vec::new(),
    };
    let restored_seq = restored.len() as u64;

    let mem_dir = std::env::var("NEXUS_MEMORY").unwrap_or_else(|_| "memory".to_string());
    let mem = Arc::new(Memory::open(&mem_dir).expect("记忆目录建不出来"));

    let token = load_token();
    let app = Arc::new(App {
        hub,
        store,
        mem,
        notices: Mutex::new(Vec::new()),
        schedules: Mutex::new(Vec::new()),
        audit: Mutex::new(AuditLog::new(1000)),
        audit_path: std::env::var("NEXUS_AUDIT").ok().map(std::path::PathBuf::from),
        adapters: load_adapters(&std::env::var("NEXUS_ADAPTERS").unwrap_or_else(|_| "adapters".to_string())),
        job_adapters: Mutex::new(std::collections::HashMap::new()),
        webhook: Mutex::new(std::env::var("NEXUS_WEBHOOK").ok().filter(|s| !s.is_empty())),
        dedupe: Mutex::new(Deduper::default()),
        thread_seq: Mutex::new(restored_seq),
        pending_memory: Mutex::new(None),
        budget: Mutex::new(Budget::new(
            std::env::var("NEXUS_DAILY_NOTICES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(20),
        )),
        backlog: Mutex::new(Backlog::new(50)),
        muted: Mutex::new(load_muted()),
        sched_seq: Mutex::new(0),
        thread: Mutex::new(restored),
        token: Mutex::new(token.clone()),
        peers: Mutex::new(peers_from_env()),
        mirror: Mutex::new(json!({ "devices": [], "last": [] })),
        hub_port,
        started: now(),
    });
    spawn_alerts(app.clone());
    spawn_schedules(app.clone());
    spawn_adapter_outputs(app.clone());
    spawn_sync(app.clone());

    let router = Router::new()
        .route("/", get(index))
        .route("/style.css", get(style))
        .route("/app.js", get(script))
        .route("/api/state", get(state))
        .route("/api/message", post(message))
        .route("/api/cancel", post(cancel))
        .route("/api/confirm", post(confirm_job))
        .route("/api/files/push", post(file_push))
        .route("/api/files/direct", post(file_direct))
        .route(
            "/api/files/chunk",
            post(file_chunk).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route("/api/files/pull", post(file_pull))
        .route("/api/devices/{id}/rename", post(device_rename))
        .route("/api/devices/{id}/tags", post(device_tags))
        .route("/api/devices/{id}/quarantine", post(device_quarantine))
        .route("/api/devices/{id}/kick", post(device_kick))
        .route("/api/metrics", get(api_metrics))
        .route("/api/search", get(api_search))
        .route("/api/jobs/{id}/script", get(api_job_script))
        .route("/api/clientlog", post(api_clientlog))
        .route(
            "/api/upload",
            post(api_upload).layer(DefaultBodyLimit::max(nexus_attach::MAX_BYTES + 4096)),
        )
        .route("/uploads/{name}", get(serve_upload))
        .route("/api/audit", get(api_audit))
        .route("/api/trend", get(api_trend))
        .route("/api/stop", post(api_stop))
        .route("/api/resume", post(api_resume))
        .route("/api/adapters", get(api_adapters))
        .route("/api/run", post(api_run_adapter))
        .route("/api/notify", get(api_notify_get).post(api_notify_set))
        .route("/api/schedules", get(api_schedules).post(api_schedule_add))
        .route("/api/schedules/{id}", axum::routing::delete(api_schedule_del))
        .route("/api/enroll", post(api_enroll))
        .route("/api/brief", get(api_brief))
        .route("/api/notices", get(api_notices))
        .route("/api/notices/read", post(api_notices_read))
        .route("/api/notices/feedback", post(api_feedback))
        .route("/api/token/rotate", post(api_token_rotate))
        .route("/api/sync/snapshot", get(api_sync_snapshot))
        .route("/api/sync/now", post(api_sync_now))
        .route("/api/memory", get(memory_list))
        .route(
            "/api/memory/{name}",
            get(memory_get).put(memory_put).delete(memory_delete),
        )
        .with_state(app.clone())
        .layer(middleware::from_fn_with_state(app.clone(), require_token));

    let http_host = std::env::var("NEXUS_HTTP_BIND").unwrap_or_else(|_| "127.0.0.1".to_string());
    let addr = format!("{http_host}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("端口 {port} 绑定失败：{e}"));
    println!(
        "\n  nexusd v{}  →  http://{addr}/?token={token}\n  hub :{hub_port}  db {db}\n",
        env!("CARGO_PKG_VERSION")
    );
    axum::serve(listener, router).await.expect("server");
}



















































































#[cfg(test)]
mod token_tests {
    #[test]
    fn constant_time_compare_behaves_like_equality() {
        assert!(super::token_eq("abc", "abc"));
        assert!(!super::token_eq("abc", "abd"));
        assert!(!super::token_eq("abc", "abcd"));
        assert!(!super::token_eq("", "a"));
        assert!(super::token_eq("", ""));
    }
}




#[cfg(test)]
mod sync_tests {
    #[test]
    fn newer_remote_wins_only_strictly_newer() {
        use super::take_remote;
        assert!(take_remote(100.0, 200.0));
        assert!(!take_remote(200.0, 100.0));
        assert!(!take_remote(100.0, 100.0));
        assert!(!take_remote(100.0, 100.0005));
    }
}

#[cfg(test)]
mod token_crypto_tests {
    use super::{decode_token, encode_token, token_eq};

    #[test]
    fn encode_then_decode_roundtrips() {
        let token = "0123456789abcdef0123456789abcdef";
        let stored = encode_token(token);
        assert_eq!(decode_token(&stored), token, "存进去再读出来要一致");
        assert_eq!(decode_token("plain-token"), "plain-token", "老格式仍能读");
    }

    #[test]
    fn windows_encrypts_the_file() {
        let stored = encode_token("secret-token-value");
        if cfg!(windows) {
            assert!(stored.starts_with("dpapi:"), "Windows 上应当加密: {stored}");
            assert!(!stored.contains("secret-token-value"), "明文不该出现在文件里");
        } else {
            assert_eq!(stored, "secret-token-value", "非 Windows 暂不加密");
        }
    }

    #[test]
    fn garbage_ciphertext_does_not_panic() {
        assert_eq!(decode_token("dpapi:not-base64"), "");
        assert_eq!(decode_token("dpapi:AAAA"), "");
        assert!(token_eq("", ""));
    }
}
