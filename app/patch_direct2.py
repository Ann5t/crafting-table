# -*- coding: utf-8 -*-
"""hub 侧支撑：记住节点来源 IP、给传输记录加 meta、加直传相关的发送助手。"""

path = r"crates\nexus-hub\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) Node 记住对端地址
old = "    /// 用来让这条连接主动断开（踢下线）\n    pub shutdown: Arc<tokio::sync::Notify>,"
new = ("    /// 用来让这条连接主动断开（踢下线）\n    pub shutdown: Arc<tokio::sync::Notify>,\n"
       "    /// 这条连接的对端 IP：直传时告诉另一台往哪连\n    pub peer: String,")
assert old in src
src = src.replace(old, new, 1)

# 2) Transfer 加 meta
old = """pub struct Transfer {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub name: String,
    pub bytes: usize,
    pub data_b64: String,
    pub error: Option<String>,
}"""
new = """pub struct Transfer {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub name: String,
    pub bytes: usize,
    pub data_b64: String,
    pub error: Option<String>,
    /// 节点回报的原始字段（直传时要用 port / sha256 等）
    pub meta: Map<String, Value>,
}"""
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
