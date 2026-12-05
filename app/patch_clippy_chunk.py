# -*- coding: utf-8 -*-
"""clippy：send_chunk 参数过多 → 收进结构体；未用变量加下划线。"""

hub_path = r"crates\nexus-hub\src\lib.rs"
hub = open(hub_path, encoding="utf-8").read()

old = """pub fn send_chunk(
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
    let (node_id, tx) = pick_node(&s, expr).ok_or_else(|| format!("没有节点满足：{expr}"))?;"""

new = """pub struct Chunk<'a> {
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
    let (_node_id, tx) = pick_node(&s, c.expr).ok_or_else(|| format!("没有节点满足：{}", c.expr))?;"""

assert old in hub, "send_chunk 头没匹配"
hub = hub.replace(old, new, 1)

pairs = [
    ('            name: path.to_string(),\n            status: "pending".to_string(),\n            bytes: whole_bytes,',
     '            name: c.path.to_string(),\n            status: "pending".to_string(),\n            bytes: c.whole_bytes,'),
    ('            "path": path,\n            "bytes": whole_bytes,\n            "sha256": sha,\n            "seq": seq,\n            "total": total,',
     '            "path": c.path,\n            "bytes": c.whole_bytes,\n            "sha256": c.sha,\n            "seq": c.seq,\n            "total": c.total,'),
    ('            "data_b64": B64.encode(piece),\n        }),\n    );\n    let _ = tx.send(line(&env));\n    Ok(id)\n}\n\n/// 从节点拉一个文件。',
     '            "data_b64": B64.encode(c.piece),\n        }),\n    );\n    let _ = tx.send(line(&env));\n    Ok(id)\n}\n\n/// 从节点拉一个文件。'),
]
for old, new in pairs:
    assert old in hub, "hub 片段没匹配: " + old.splitlines()[0][:40]
    hub = hub.replace(old, new, 1)
open(hub_path, "w", encoding="utf-8", newline="").write(hub)

main_path = r"crates\nexusd\src\main.rs"
src = open(main_path, encoding="utf-8").read()
old = """    let id = match nexus_hub::send_chunk(
        &app.hub,
        &r.expr,
        &r.path,
        r.seq,
        r.total,
        &r.sha256,
        &piece,
        whole,
    ) {"""
new = """    let chunk = nexus_hub::Chunk {
        expr: &r.expr,
        path: &r.path,
        seq: r.seq,
        total: r.total,
        sha: &r.sha256,
        piece: &piece,
        whole_bytes: whole,
    };
    let id = match nexus_hub::send_chunk(&app.hub, &chunk) {"""
assert old in src, "调用点没匹配"
src = src.replace(old, new, 1)
open(main_path, "w", encoding="utf-8", newline="").write(src)
print("ok")
