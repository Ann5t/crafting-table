# -*- coding: utf-8 -*-
"""端到端验收：从零启动的 hub 上走一遍主路径，结果写进 e2e.txt（UTF-8）。"""
import json
import sys
import time
import urllib.request

BASE = "http://127.0.0.1:8091"


def main(token_path, out_path):
    with open(token_path, encoding="utf-8") as f:
        token = f.read().strip()
    headers = {"Content-Type": "application/json", "Authorization": f"Bearer {token}"}

    def post(path, body=None):
        data = json.dumps(body or {}).encode("utf-8")
        req = urllib.request.Request(BASE + path, data=data, headers=headers, method="POST")
        with urllib.request.urlopen(req) as r:
            return json.loads(r.read().decode("utf-8"))

    def say(text):
        return post("/api/message", {"text": text}).get("reply", "")

    lines = []

    def step(no, label, text):
        reply = say(text)
        lines.append(f"{no}. {label} → {reply.replace(chr(10), ' / ')}")
        time.sleep(0.4)

    step(1, "设备", "设备")
    step(2, "执行", "$ echo hello-e2e")
    step(3, "记忆（含秘密）", "记住：数据库 password = hunter2")
    time.sleep(0.5)
    step(4, "搜索", "搜 hello")
    step(5, "适配器", "跑适配器 demo.stress")
    time.sleep(1.0)
    step(6, "急停", "急停")
    step(7, "急停中派任务", "$ echo blocked")
    step(8, "恢复", "恢复")
    step(9, "审计", "审计")

    audit = post("/api/audit?limit=10") if False else None
    req = urllib.request.Request(BASE + "/api/audit?limit=10", headers=headers)
    with urllib.request.urlopen(req) as r:
        items = json.loads(r.read().decode("utf-8"))["items"]
    lines.append("")
    lines.append(f"审计条数：{len(items)}")
    for it in items:
        lines.append(f"  {it['action']:<18} {it['target']}  ok={it['ok']}  {it['detail']}")

    with open(out_path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
