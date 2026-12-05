# -*- coding: utf-8 -*-
"""补齐 peer / meta 的初始化，并加直传用的发送助手。"""

path = r"crates\nexus-hub\src\lib.rs"
src = open(path, encoding="utf-8").read()

# Node 初始化：拿连接的对端地址
old = """                conn_id,
                quarantined: false,
                shutdown: shutdown.clone(),
            },"""
new = """                conn_id,
                quarantined: false,
                shutdown: shutdown.clone(),
                peer: peer_ip.clone(),
            },"""
assert old in src, "Node 初始化没匹配"
src = src.replace(old, new, 1)

# 三处 Transfer 初始化补 meta
src = src.replace(
    """            data_b64: String::new(),
            error: None,
        },""",
    """            data_b64: String::new(),
            error: None,
            meta: Map::new(),
        },""",
)
src = src.replace(
    """            data_b64: String::new(),
            error: None,
        },""",
    """            data_b64: String::new(),
            error: None,
            meta: Map::new(),
        },""",
)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
