# -*- coding: utf-8 -*-
"""分块上传回归 + 断点续传验证。

用法：python e2e_chunks.py <hub> <node> <路径> <大小MB> [首个上限块数]
先把文件写到本地临时文件，保证多次运行内容一致，才能验证"续传"。
"""

import base64
import hashlib
import json
import os
import sys
import urllib.request

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8080"
NODE = sys.argv[2] if len(sys.argv) > 2 else "ANNST-GRAM"
PATH = sys.argv[3]
SIZE_MB = int(sys.argv[4]) if len(sys.argv) > 4 else 12
STOP_AT = int(sys.argv[5]) if len(sys.argv) > 5 else 0
TOKEN = open("nexus.token", encoding="utf-8").read().strip()
CHUNK = 256 * 1024
SRC = "app/chunk-src.bin"


def call(path, payload):
    req = urllib.request.Request(
        BASE + path,
        data=json.dumps(payload).encode(),
        method="POST",
        headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=180) as r:
        return json.loads(r.read().decode())


if os.path.exists(SRC) and os.path.getsize(SRC) == SIZE_MB * 1024 * 1024:
    body = open(SRC, "rb").read()
else:
    body = os.urandom(SIZE_MB * 1024 * 1024)
    open(SRC, "wb").write(body)

sha = hashlib.sha256(body).hexdigest()
total = (len(body) + CHUNK - 1) // CHUNK
print(f"source {len(body)} bytes sha={sha[:16]}... chunks={total} stop_at={STOP_AT or total}")

last = total if not STOP_AT else min(STOP_AT, total)
for seq in range(last):
    piece = body[seq * CHUNK : (seq + 1) * CHUNK]
    r = call(
        "/api/files/chunk",
        {
            "expr": f"node:{NODE}",
            "path": PATH,
            "seq": seq,
            "total": total,
            "sha256": sha,
            "whole_bytes": len(body),
            "data_b64": base64.b64encode(piece).decode(),
        },
    )
    if not r.get("ok"):
        print(f"chunk {seq} failed: {r.get('error')}")
        sys.exit(1)
    if seq % 10 == 0 or r.get("done"):
        print(f"  chunk {seq}: received={r.get('received')} done={r.get('done')} dup={r.get('duplicate')}")

if STOP_AT and STOP_AT < total:
    print("(停在中间，模拟连接断开)")
    sys.exit(0)

g = call("/api/files/pull", {"expr": f"node:{NODE}", "path": PATH, "max_bytes": 32 * 1024 * 1024})
back = base64.b64decode(g["data_b64"]) if g.get("data_b64") else b""
print("pull:", {"ok": g.get("ok"), "bytes": g.get("bytes"), "error": g.get("error")})
print("checksum match:", g.get("sha256") == sha)
print("content match:", hashlib.sha256(back).hexdigest() == sha, "size:", len(back))
sys.exit(0 if (g.get("sha256") == sha and len(back) == len(body)) else 1)
