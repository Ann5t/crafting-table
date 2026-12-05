# -*- coding: utf-8 -*-
"""B-05 两台 hub 对等同步验收：A 写记忆 → B 拉过来。"""

import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request

ROOT = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(ROOT)  # app/.. = repo
EXE = os.path.join(ROOT, "nexus-rs", "target", "debug", "nexusd.exe")
BASE = os.path.join(ROOT, "..", "nexus-sync")
PY = sys.executable


def http(url, token, payload=None, method=None):
    m = method or ("POST" if payload is not None else "GET")
    data = json.dumps(payload).encode() if payload is not None else None
    req = urllib.request.Request(
        url,
        data=data,
        method=m,
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read().decode())


def start(name, port, env_extra):
    d = os.path.join(BASE, name)
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d, exist_ok=True)
    exe_copy = os.path.join(d, "nexusd.exe")
    shutil.copy(EXE, exe_copy)
    env = dict(os.environ)
    env.update(env_extra)
    p = subprocess.Popen(
        [exe_copy, str(port)],
        cwd=d,
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    token = ""
    for _ in range(50):
        time.sleep(0.2)
        tf = os.path.join(d, "nexus.token")
        if os.path.exists(tf):
            token = open(tf, encoding="utf-8").read().strip()
            if token:
                try:
                    http(f"http://127.0.0.1:{port}/api/state", token)
                    break
                except Exception:
                    pass
    return p, d, token


def main():
    os.makedirs(BASE, exist_ok=True)
    a, da, ta = start("hub-a", 8099, {"NEXUS_HUB_BIND": "127.0.0.1:0"})
    b, db, tb = start(
        "hub-b",
        8100,
        {
            "NEXUS_HUB_BIND": "127.0.0.1:0",
            "NEXUS_PEERS": f"http://127.0.0.1:8099|{ta}",
        },
    )
    try:
        # A 写一条记忆
        name = "sync-check"
        http(
            f"http://127.0.0.1:8099/api/memory/{name}",
            ta,
            {"title": "多 hub 同步", "scope": "project:sync", "body": "- 从 A 同步过来的"},
            method="PUT",
        )
        # B 主动同步
        r = http("http://127.0.0.1:8100/api/sync/now", tb, {})
        print("B 的同步结果:", json.dumps(r, ensure_ascii=False)[:200])
        # B 上应该能读到这条记忆
        got = http(f"http://127.0.0.1:8100/api/memory/{name}", tb)
        ok = bool(got.get("ok")) and "从 A 同步过来" in got.get("body", "")
        print("B 上读到:", {"ok": got.get("ok"), "scope": got.get("meta", {}).get("scope")})
        # 反向：B 写，A 拉（A 没配 peers，所以这里只验证单向）
        print("同步结果:", "PASS" if ok else "FAIL")
        return 0 if ok else 1
    finally:
        for p in (a, b):
            p.terminate()
        time.sleep(0.5)


if __name__ == "__main__":
    sys.exit(main())
