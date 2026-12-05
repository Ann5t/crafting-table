# -*- coding: utf-8 -*-
"""分块上传接口：/api/files/chunk，解除 8 MB 请求体限制。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

# 1) hub 侧：发一片
old = "    // 大文件切块发：每块 256 KiB，节点按 seq 追加，"
assert old not in src

hub_path = r"crates\nexus-hub\src\lib.rs"
hub = open(hub_path, encoding="utf-8").read()

anchor = "/// 从节点拉一个文件。结果异步回填。"
assert anchor in hub
chunk_fn = '''/// 发一片：和 push_file 的切块走同一条消息，只是由调用方决定分片。
pub fn send_chunk(
    state: &Shared,
    expr: &str,
    path: &str,
    seq: usize,
    total: usize,
    sha: &str,
    piece: &[u8],
    whole_bytes: usize,
) -> Result<String, String> {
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
            node: node_id,
            path: path.to_string(),
            status: "running".to_string(),
            bytes: whole_bytes,
            data_b64: String::new(),
            error: None,
        },
    );
    let env = Envelope::new(
        "file.push",
        &id,
        json!({
            "path": path,
            "bytes": whole_bytes,
            "sha256": sha,
            "seq": seq,
            "total": total,
            "data_b64": B64.encode(piece),
        }),
    );
    let _ = tx.send(line(&env));
    Ok(id)
}

/// 从节点拉一个文件。结果异步回填。'''
hub = hub.replace(anchor, chunk_fn, 1)
open(hub_path, "w", encoding="utf-8", newline="").write(hub)

# 2) nexusd 侧：接口
old_handler = "async fn file_push(State(app): State<Arc<App>>, Json(r): Json<PushReq>) -> Json<Value> {"
new_handler = '''#[derive(Deserialize)]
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
    let id = match nexus_hub::send_chunk(
        &app.hub,
        &r.expr,
        &r.path,
        r.seq,
        r.total,
        &r.sha256,
        &piece,
        whole,
    ) {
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

async fn file_push(State(app): State<Arc<App>>, Json(r): Json<PushReq>) -> Json<Value> {'''

assert old_handler in src
src = src.replace(old_handler, new_handler, 1)

old_route = '        .route("/api/files/push", post(file_push))'
new_route = '''        .route("/api/files/push", post(file_push))
        .route(
            "/api/files/chunk",
            post(file_chunk).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )'''
assert old_route in src
src = src.replace(old_route, new_route, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
