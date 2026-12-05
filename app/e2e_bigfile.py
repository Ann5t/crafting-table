# -*- coding: utf-8 -*-
"""D-04 真机回归：600 KB 文件经 hub 分片推给节点，再拉回来比对哈希。

用法：python e2e_bigfile.py <hub_url> <node_id> [远程路径]
用 Python 直接发 HTTP，避免 PowerShell 处理大 base64 时截断。
"""

import base64
import hashlib
import json
import os
import sys
import urllib.request

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8080"
NODE = sys.argv[2] if len(sys.argv) > 2 else "annst-pi"
PATH = sys.argv[3] if len(sys.argv) > 3 else "/tmp/big.bin"
TOKEN = open("nexus.token", encoding="utf-8").read().strip()


def call(path, payload):
    req = urllib.request.Request(
        BASE + path,
        data=json.dumps(payload).encode(),
        method="POST",
        headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=120) as r:
        return json.loads(r.read().decode())


body = os.urandom(600 * 1024)
sha = hashlib.sha256(body).hexdigest()
print(f"source {len(body)} bytes sha={sha[:16]}...")
print("target path:", PATH)

r = call(
    "/api/files/push",
    {"expr": f"node:{NODE}", "path": PATH, "data_b64": base64.b64encode(body).decode()},
)
print("push:", {k: r.get(k) for k in ("ok", "bytes", "status", "error")})

g = call(
    "/api/files/pull",
    {"expr": f"node:{NODE}", "path": PATH, "max_bytes": 4 * 1024 * 1024},
)
print("pull:", {k: g.get(k) for k in ("ok", "bytes", "sha256", "error")})
back = base64.b64decode(g["data_b64"]) if g.get("data_b64") else b""
print("returned bytes:", len(back))
print("checksum match:", g.get("sha256") == sha)
print("content match:", hashlib.sha256(back).hexdigest() == sha)
sys.exit(0 if (g.get("sha256") == sha and len(back) == len(body)) else 1)
