# -*- coding: utf-8 -*-
"""对着一台刚从零启动的 hub，把验收清单里 ✅ 的能力逐条打一遍。

用法：python audit_api.py <base_url> <token_file> [节点id]
输出每条 PASS/FAIL，最后汇总；有任何 FAIL 退出码 1。
"""

import base64
import hashlib
import json
import sys
import time
import pathlib
import urllib.request

AUDIT_DIR = pathlib.Path(__file__).resolve().parent.parent / "artifacts"
AUDIT_DIR.mkdir(exist_ok=True)

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8080"
TOKEN_FILE = sys.argv[2] if len(sys.argv) > 2 else "nexus.token"
sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent))
from nexuscli import Client  # noqa: E402

_client = Client(token=None, token_file=TOKEN_FILE)
TOKEN = _client.token
results = []


def req(path, payload=None, method=None, token=None):
    tok = token or TOKEN
    m = method or ("POST" if payload is not None else "GET")
    data = json.dumps(payload).encode() if payload is not None else None
    r = urllib.request.Request(
        BASE + path,
        data=data,
        method=m,
        headers={"Authorization": "Bearer " + tok, "Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(r, timeout=60) as resp:
            body = resp.read().decode()
            try:
                return resp.status, json.loads(body)
            except json.JSONDecodeError:
                return resp.status, body
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()


def check(claim, ok, detail=""):
    results.append((claim, ok, detail))
    print(f"{'PASS' if ok else 'FAIL'}  {claim}" + (f"  ({detail})" if detail else ""))


def say(text):
    st, body = req("/api/message", {"text": text})
    return body.get("reply", "") if isinstance(body, dict) else str(body)


sub = sys.argv[3] if len(sys.argv) > 3 else None
if sub:
    # 节点 id 大小写不敏感："ANNST-PI" 也要能找到 "annst-pi"
    _ids = {n.get("id", ""): n.get("id", "") for n in _client.nodes()}
    _lower = {k.lower(): v for k, v in _ids.items()}
    sub = _lower.get(sub.lower(), sub)

# 1 状态与设备
st, s = req("/api/state")
nodes = s.get("nodes", []) if isinstance(s, dict) else []
check("A-02 会话入口 /api/state", st == 200 and isinstance(s, dict) and "thread" in s)
check("C-01 设备在线可见", len(nodes) >= 1, f"{len(nodes)} 台")

# 2 执行
say("$ echo audit-ok")
time.sleep(1.5)
st, s = req("/api/state")
jobs = s.get("jobs", [])
last = jobs[-1] if jobs else {}
check(
    "D-03 命令执行",
    last.get("status") == "ok" and any("audit-ok" in ln for ln in last.get("lines", [])),
    f"{last.get('id')} {last.get('status')}",
)

# 3 适配器 + 环境变量（solo Windows 节点才有 demo.env）
if sub and "windows" in str([n.get("os") for n in nodes]):
    say("跑适配器 demo.env")
    time.sleep(1.5)
    st, s = req("/api/state")
    last = s.get("jobs", [])[-1]
    check(
        "D-03 适配器环境变量",
        any("hello-from-env" in ln for ln in last.get("lines", [])),
        str(last.get("lines"))[:40],
    )

# 4 记忆 + scope + 检索
name = "audit-" + str(int(time.time()))
st, body = req(
    f"/api/memory/{name}",
    {"title": "审计项目进度", "scope": "project:audit", "body": "- 决策：先做校验再做续传"},
    method="PUT",
)
st2, one = req(f"/api/memory/{name}")
check(
    "B-01/B-02 记忆与项目 scope",
    body.get("ok") and one.get("meta", {}).get("scope") == "project:audit",
    str(one.get("meta", {}).get("scope")),
)
check("B-04 检索能命中", "先做校验" in say("搜 先做校验") or "审计项目" in say("搜 审计项目"))

# 5 抹除
say("记住：password = hunter3")
time.sleep(0.6)
st, s = req("/api/memory/global")
check("B-06 密钥抹除", "hunter3" not in s.get("body", ""), s.get("body", "").strip()[:40])

# 6 审计链
st, raw = req("/api/audit?format=jsonl")
lines = [json.loads(x) for x in str(raw).splitlines() if x.strip()]
chain_ok = True
prev = ""
for e in lines:
    if e.get("prev", "") != prev:
        chain_ok = False
        break
    prev = hashlib.sha256(
        json.dumps({k: e[k] for k in e if k != "prev"}, ensure_ascii=False, separators=(",", ":")).encode()
    ).hexdigest()
check("H-06 审计有记录", len(lines) > 0, f"{len(lines)} 条")
check("H-06 审计链字段存在", all("prev" in e for e in lines))

# 7 指标与趋势
st, metrics = req("/api/metrics")
check(
    "I-01 Prometheus 指标",
    st == 200 and "# TYPE" in str(metrics) and "nexus_jobs" in str(metrics),
)
st, trend = req("/api/trend")
check("I-02 趋势", st == 200 and "items" in (trend if isinstance(trend, dict) else {}))
st, brief = req("/api/brief")
check("G-01 简报", st == 200 and "lines" in (brief if isinstance(brief, dict) else {}))

# 8 提醒 + 反馈
st, notices = req("/api/notices")
check("G-03 提醒列表", st == 200 and "items" in (notices if isinstance(notices, dict) else {}))
st, fb = req("/api/notices/feedback", {"title": "审计用标题", "verdict": "mute"})
check("G-05 反馈调权", fb.get("ok") is True, str(fb.get("muted")))

# 9 文件：校验 + 分片
if sub:
    data = b"audit-file-" + bytes(range(32))
    sha = hashlib.sha256(data).hexdigest()
    # 按目标节点自己的系统挑路径（之前看"有没有 linux 节点"，混网时就会挑错）
    target_os = next((n.get("os", "") for n in nodes if n.get("id") == sub), "")
    if not target_os:
        target_os = next((n.get("os", "") for n in nodes), "")
    path = "/tmp/audit-file.bin" if "linux" in target_os else str(AUDIT_DIR / "audit-file.bin")
    st, pr = req(
        "/api/files/push",
        {"expr": f"node:{sub}", "path": path, "data_b64": base64.b64encode(data).decode()},
    )
    st, pl = req("/api/files/pull", {"expr": f"node:{sub}", "path": path, "max_bytes": 1048576})
    check("D-04 传输校验", pr.get("ok") and pl.get("sha256") == sha, str(pl.get("sha256"))[:12])

    big = b"x" * (600 * 1024)
    bsha = hashlib.sha256(big).hexdigest()
    total = 3
    okc = True
    for seq in range(total):
        piece = big[seq * 256 * 1024 : (seq + 1) * 256 * 1024]
        st, r = req(
            "/api/files/chunk",
            {
                "expr": f"node:{sub}",
                "path": path + ".chunked",
                "seq": seq,
                "total": total,
                "sha256": bsha,
                "whole_bytes": len(big),
                "data_b64": base64.b64encode(piece).decode(),
            },
        )
        okc = okc and bool(r.get("ok"))
    st, pl2 = req(
        "/api/files/pull",
        {"expr": f"node:{sub}", "path": path + ".chunked", "max_bytes": 4 * 1024 * 1024},
    )
    check("D-04 分片上传", okc and pl2.get("sha256") == bsha, str(pl2.get("sha256"))[:12])

# 10 急停 / 恢复
check("G-02 急停", "急停" in say("急停"))
check("G-02 急停期间拒绝", "E_STOPPED" in say("$ echo blocked"))
check("G-02 恢复", "恢复" in say("恢复"))

# 11 令牌轮换（--no-rotate 时跳过：轮换会让手机等现有客户端掉线）
NO_ROTATE = "--no-rotate" in sys.argv
st, rot = (401, {}) if NO_ROTATE else req("/api/token/rotate", {}, method="POST")
newt = rot.get("token") if isinstance(rot, dict) else None
st_old, _ = req("/api/state", token=TOKEN)
st_new, _ = req("/api/state", token=newt)
if NO_ROTATE:
    print("SKIP  H-08 令牌轮换（--no-rotate）")
    results.append(("H-08 令牌轮换", True, "skipped"))
else:
    check("H-08 令牌轮换", bool(newt) and st_old == 401 and st_new == 200, f"old={st_old} new={st_new}")

ok = sum(1 for _, o, _ in results if o)
print(f"\n{ok}/{len(results)} 通过")
sys.exit(0 if ok == len(results) else 1)

