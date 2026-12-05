# -*- coding: utf-8 -*-
"""hub：直传用的三条发送助手（stat / prepare / send）。"""

path = r"crates\nexus-hub\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) 记录节点回报的原始字段
old = """            if let Some(t) = s.files.get_mut(&env.corr_id) {
                let ok = env.payload.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);"""
new = """            if let Some(t) = s.files.get_mut(&env.corr_id) {
                t.meta = env.payload.as_object().cloned().unwrap_or_default();
                let ok = env.payload.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);"""
assert old in src, "file.result 头没匹配"
src = src.replace(old, new, 1)

# 2) 通用发送助手（放在 push_file 前面）
anchor = "/// 把文件推到节点上。返回传输号，结果异步回填到 `state.files`。"
assert anchor in src
helper = '''/// 直传编排用：给某台节点发一条消息，并登记一条传输记录。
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

/// 把文件推到节点上。返回传输号，结果异步回填到 `state.files`。'''
src = src.replace(anchor, helper, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
