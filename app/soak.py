# -*- coding: utf-8 -*-
"""浸泡测试：每 15 秒派一个任务，同时采样 hub 的内存和任务成功率。

用法：python soak.py <hub> <token文件> [分钟]
结果写 soak.txt，同时打印。
"""

import json
import os
import subprocess
import sys
import time
import urllib.request

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8080"
TOKEN = open(sys.argv[2] if len(sys.argv) > 2 else "nexus.token", encoding="utf-8").read().strip()
MINUTES = float(sys.argv[3]) if len(sys.argv) > 3 else 25
INTERVAL = 15
OUT = "soak.txt"


def call(path, payload=None):
    m = "POST" if payload is not None else "GET"
    data = json.dumps(payload).encode() if payload is not None else None
    req = urllib.request.Request(
        BASE + path,
        data=data,
        method=m,
        headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.loads(r.read().decode())


def rss_mb():
    try:
        out = subprocess.run(
            ["powershell", "-NoProfile", "-Command",
             "(Get-Process nexusd).WorkingSet64"],
            capture_output=True, text=True, timeout=20,
        ).stdout.strip().splitlines()
        if out:
            return round(int(out[0]) / 1048576, 1)
    except Exception:
        pass
    return -1.0


lines = [f"开始浸泡：每 {INTERVAL}s 一个任务，共 {MINUTES} 分钟"]
deadline = time.time() + MINUTES * 60
sent = 0
ok = 0
fails = []
rss = []

while time.time() < deadline:
    try:
        call("/api/message", {"text": f"$ echo soak-{sent}"})
    except Exception as e:
        fails.append(f"派发异常：{e}")
        time.sleep(INTERVAL)
        continue
    sent += 1
    time.sleep(2)
    try:
        s = call("/api/state")
        last = s.get("jobs", [])[-1]
        if last.get("status") == "ok":
            ok += 1
        else:
            fails.append(f"{last.get('id')} {last.get('status')}")
    except Exception as e:
        fails.append(f"查询异常：{e}")
    r = rss_mb()
    if r > 0:
        rss.append(r)
    if sent % 10 == 0:
        lines.append(f"{sent} 个任务后：ok={ok} rss={r if r>0 else '?'}MB")
        print(lines[-1], flush=True)
    time.sleep(max(0, INTERVAL - 2))

lines.append("")
lines.append(f"派发 {sent} 个，成功 {ok} 个，失败 {len(fails)} 个")
if rss:
    lines.append(f"内存 RSS：最小 {min(rss)}MB，最大 {max(rss)}MB，末值 {rss[-1]}MB")
if fails:
    lines.append("失败明细：" + "; ".join(fails[:10]))
lines.append("结果: " + ("PASS" if ok == sent else "FAIL"))

with open(OUT, "w", encoding="utf-8") as f:
    f.write("\n".join(lines) + "\n")
print("\n".join(lines[-4:]))
sys.exit(0 if ok == sent else 1)
