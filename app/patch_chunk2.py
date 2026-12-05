# -*- coding: utf-8 -*-
"""D-04：hub 侧把大文件切块发送。"""

path = r"crates\nexus-hub\src\lib.rs"
src = open(path, encoding="utf-8").read()

old = """    let env = Envelope::new(
        "file.push",
        &id,
        json!({
            "path": path,
            "bytes": data.len(),
            "sha256": sha256_hex(data),
            "data_b64": B64.encode(data),
        }),
    );
    let _ = tx.send(line(&env));"""

new = """    // 大文件切块发：每块 256 KiB，节点按 seq 追加，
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
    }"""

assert old in src, "push 载荷没匹配"
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
