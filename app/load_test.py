# -*- coding: utf-8 -*-
"""并发压测：一次派 N 个任务，确认全部落地、没有串台。

用法：python load_test.py <hub> <token文件> [N] [node_id]
"""

import json
import sys
import time
import urllib.request

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8080"
TOKEN = open(sys.argv[2] if len(sys.argv) > 2 else "nexus.token", encoding="utf-8").read().strip()
N = int(sys.argv[3]) if len(sys.argv) > 3 else 30
NODE = sys.argv[4] if len(sys.argv) > 4 else None


def call(path, payload=None, method=None):
    m = method or ("POST" if payload is not None else "GET")
    data = json.dumps(payload).encode() if payload is not None else None
    req = urllib.request.Request(
        BASE + path,
        data=data,
        method=m,
        headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=120) as r:
        return json.loads(r.read().decode())


def say(text):
    return call("/api/message", {"text": text}).get("reply", "")


prefix = f"在 {NODE} 上跑 " if NODE else "$ "
target = f"在 {NODE} 上跑 " if NODE else ""

print(f"派 {N} 个任务…")
t0 = time.time()
for i in range(N):
    say(f"{prefix}echo load-{i}")
print(f"派发耗时 {time.time() - t0:.2f}s")

# 等全部结束
deadline = time.time() + 120
while time.time() < deadline:
    s = call("/api/state")
    jobs = s.get("jobs", [])
    running = [j for j in jobs if j.get("status") in ("running", "pending")]
    if not running:
        break
    time.sleep(0.5)

s = call("/api/state")
jobs = s.get("jobs", [])[-N:]
ok = [j for j in jobs if j.get("status") == "ok"]
failed = [j for j in jobs if j.get("status") != "ok"]
outputs = set()
for j in jobs:
    for line in j.get("lines", []):
        if line.startswith("load-"):
            outputs.add(line)

print(f"任务数 {len(jobs)}，ok {len(ok)}，非 ok {len(failed)}")
print(f"不同输出 {len(outputs)} 条（应为 {N}）")
dupes = {}
for j in jobs:
    outs = [l for l in j.get("lines", []) if l.startswith("load-")]
    for o in outs:
        dupes[o] = dupes.get(o, 0) + 1
crossed = {k: v for k, v in dupes.items() if v > 1}
missing = {f"load-{i}" for i in range(N)} - outputs

good = len(ok) == N and not crossed and not missing
print("串台:", crossed or "无")
print("缺失:", missing or "无")
print("结果:", "PASS" if good else "FAIL")
sys.exit(0 if good else 1)
