# -*- coding: utf-8 -*-
"""B-05 多 hub 同步：Peer 结构、拉取合并、两个接口、后台循环。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

anchor = "struct App {"
assert anchor in src

prelude = '''/// 一个对等 hub。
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

struct App {'''

src = src.replace(anchor, prelude, 1)

# 在 main 里启动同步循环，并在 api 路由上挂两个接口
anchor2 = '    let app = Arc::new(App {'
assert anchor2 in src

# 同步循环放在 app 构造之后：找 app 构造结束的位置不可靠，改为单独函数 + main 里 spawn
helper = '''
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
        "GET {path} HTTP/1.1\\r\\nHost: {hostport}\\r\\nAuthorization: Bearer {token}\\r\\nConnection: close\\r\\n\\r\\n"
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
    let body = match text.split_once("\\r\\n\\r\\n") {
        Some((_, b)) => b.to_string(),
        None => String::new(),
    };
    Ok((status, body))
}

'''

# 插在 App 定义之前（prelude 已插过，这里插到 sync 相关的 API 函数之前）
anchor3 = "async fn api_token_rotate("
assert anchor3 in src
src = src.replace(anchor3, helper + anchor3, 1)

# 两个接口
anchor4 = "async fn api_token_rotate(State(app): State<Arc<App>>) -> Json<Value> {"
routes_before = '''async fn api_sync_snapshot(State(app): State<Arc<App>>) -> Json<Value> {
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

'''
src = src.replace(anchor4, routes_before + anchor4, 1)

old_route = '        .route("/api/token/rotate", post(api_token_rotate))'
new_route = '''        .route("/api/token/rotate", post(api_token_rotate))
        .route("/api/sync/snapshot", get(api_sync_snapshot))
        .route("/api/sync/now", post(api_sync_now))'''
assert old_route in src
src = src.replace(old_route, new_route, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
