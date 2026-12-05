# -*- coding: utf-8 -*-
"""D-04 直传验收：源节点直接把文件推给目标节点，hub 只传话。

用法：python e2e_direct.py <hub> <from_node> <to_node> <源路径> <目标路径> [目标地址覆盖]
"""

import base64
import hashlib
import json
import sys
import urllib.request

BASE = sys.argv[1]
FROM = sys.argv[2]
TO = sys.argv[3]
PATH_FROM = sys.argv[4]
PATH_TO = sys.argv[5]
HOST = sys.argv[6] if len(sys.argv) > 6 else None
TOKEN = open("nexus.token", encoding="utf-8").read().strip()


def call(path, payload):
    req = urllib.request.Request(
        BASE + path,
        data=json.dumps(payload).encode(),
        method="POST",
        headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=300) as r:
        return json.loads(r.read().decode())


body = {"from": f"node:{FROM}", "to": f"node:{TO}", "path_from": PATH_FROM, "path_to": PATH_TO}
if HOST:
    body["host"] = HOST

print("直传:", body)
r = call("/api/files/direct", body)
print("结果:", json.dumps(r, ensure_ascii=False)[:400])

# 拉回来比对，确认目标机器上真的是那份文件
g = call("/api/files/pull", {"expr": f"node:{TO}", "path": PATH_TO, "max_bytes": 32 * 1024 * 1024})
print("回读:", {"ok": g.get("ok"), "bytes": g.get("bytes"), "sha256": str(g.get("sha256"))[:16]})
print("哈希一致:", r.get("sha256") == g.get("sha256"))
sys.exit(0 if (r.get("ok") and g.get("sha256") == r.get("sha256")) else 1)
