# -*- coding: utf-8 -*-
"""B-05 多 hub：对等同步（记忆 + 设备镜像）。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

# 1) App 里加字段
old = "    token: Mutex<String>,"
new = """    token: Mutex<String>,
    /// 对等 hub（NEXUS_PEERS="url|token,url|token"）
    peers: Mutex<Vec<Peer>>,
    /// 从对端看到的最新状态：设备镜像 + 上次同步结果
    mirror: Mutex<Value>,"""
assert old in src
src = src.replace(old, new, 1)

old = "        token: Mutex::new(token.clone()),"
new = """        token: Mutex::new(token.clone()),
        peers: Mutex::new(peers_from_env()),
        mirror: Mutex::new(json!({ "devices": [], "last": [] })),"""
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
