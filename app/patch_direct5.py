# -*- coding: utf-8 -*-
"""nexusd：直传编排 + 接口。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

anchor = "async fn file_push(State(app): State<Arc<App>>, Json(r): Json<PushReq>) -> Json<Value> {"
assert anchor in src

code = '''#[derive(Deserialize)]
struct DirectReq {
    /// 源节点（表达式或 node:<id>）
    from: String,
    /// 目标节点
    to: String,
    /// 源机器上的路径
    path_from: String,
    /// 目标机器上的路径
    path_to: String,
}

/// 等某条传输变成终态，返回它的 meta。
async fn wait_meta(app: &App, id: &str) -> Option<serde_json::Map<String, Value>> {
    for _ in 0..600 {
        {
            let s = app.hub.lock().expect("hub");
            if let Some(t) = s.files.get(id) {
                if t.status == "ok" || t.status == "failed" {
                    return Some(t.meta.clone());
                }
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
    let stat = match wait_meta(&app, &stat_id).await {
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
    let target_peer = match nexus_hub::peer_of(&app.hub, &r.to) {
        Some((_id, peer)) if !peer.is_empty() => peer,
        _ => return Json(json!({ "ok": false, "error": "目标节点没有可用的来源地址" })),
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
    let ready = match wait_meta(&app, &prep_id).await {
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
    let sent = match wait_meta(&app, &send_id).await {
        Some(m) => m,
        None => return Json(json!({ "ok": false, "error": "源节点没回 send.done（超时）" })),
    };
    if sent.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = sent.get("error").and_then(|v| v.as_str()).unwrap_or("发送失败");
        return Json(json!({ "ok": false, "error": format!("发送失败：{err}") }));
    }

    // 4) 收方校验结果
    let done = match wait_meta(&app, &prep_id).await {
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

async fn file_push(State(app): State<Arc<App>>, Json(r): Json<PushReq>) -> Json<Value> {'''

src = src.replace(anchor, code, 1)

old_route = '        .route("/api/files/push", post(file_push))'
new_route = '''        .route("/api/files/push", post(file_push))
        .route("/api/files/direct", post(file_direct))'''
assert old_route in src
src = src.replace(old_route, new_route, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
