# -*- coding: utf-8 -*-
"""从零安装演练：下载发布资产 → 起 hub → 起节点 → 跑命令/传文件 → 清理。

用法：python app/cleanroom.py 1.1.8

它会新建一个空目录（默认在系统临时目录），确认里面没有任何配置文件，
然后只用 GitHub Release 上的二进制跑通最小闭环。跑完自动杀进程。
"""

import base64
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

VERSION = sys.argv[1] if len(sys.argv) > 1 else "1.1.8"
IS_WIN = os.name == "nt"
HUB_PORT = 8099
HUB_TCP = 9899

problems = []


def ok(m):
    print("  [OK]", m)


def bad(m):
    print("  [X]", m)
    problems.append(m)


def api(base, token, path, payload=None):
    data = json.dumps(payload).encode() if payload is not None else None
    req = urllib.request.Request(
        base + path,
        data=data,
        method="POST" if payload is not None else "GET",
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read().decode())


def main():
    work = tempfile.mkdtemp(prefix="nexus-cleanroom-")
    print(f"空目录：{work}")
    files = ["nexusd.exe" if IS_WIN else "nexusd", "nexus-agentd.exe" if IS_WIN else "nexus-agentd"]
    for f in files:
        subprocess.run(
            ["gh", "release", "download", f"v{VERSION}", "--pattern", f, "--dir", work, "--clobber"],
            check=True,
            cwd=os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
        )
    ok(f"下载了 {len(files)} 个发布资产")

    before = set(os.listdir(work))
    env = dict(os.environ)
    env.pop("NEXUS_TOKEN", None)
    env["NEXUS_HTTP_BIND"] = "127.0.0.1"
    env["NEXUS_HUB_BIND"] = f"127.0.0.1:{HUB_TCP}"

    hub = subprocess.Popen(
        [os.path.join(work, files[0]), str(HUB_PORT)],
        cwd=work,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    token = ""
    deadline = time.time() + 20
    while time.time() < deadline:
        line = hub.stdout.readline()
        if not line:
            break
        if "token=" in line:
            token = line.split("token=")[1].strip()
            break
    if not token:
        bad("hub 没打印出令牌")
        hub.kill()
        return
    ok("hub 起来了，自己生成了令牌")

    agent = subprocess.Popen(
        [os.path.join(work, files[1]), "--hub", f"127.0.0.1:{HUB_TCP}", "--id", "clean-node",
         "--os", "windows" if IS_WIN else "linux", "--tags", "sim"],
        cwd=work,
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    base = f"http://127.0.0.1:{HUB_PORT}"
    try:
        online = False
        for _ in range(30):
            time.sleep(0.5)
            st = api(base, token, "/api/state")
            if any(n["id"] == "clean-node" and n["status"] == "online" for n in st["nodes"]):
                online = True
                break
        if online:
            ok(f"节点上线（版本 {st['version']}）")
        else:
            bad("节点没上线")

        new_files = set(os.listdir(work)) - before
        ok(f"运行后自己创建了：{sorted(new_files)}")

        # 无令牌要 401
        try:
            urllib.request.urlopen(base + "/api/state", timeout=5)
            bad("不带令牌也能访问接口")
        except urllib.error.HTTPError as e:
            if e.code == 401:
                ok("不带令牌访问接口 → 401")
            else:
                bad(f"不带令牌返回 {e.code}，期望 401")

        reply = api(base, token, "/api/message", {"text": "在 clean-node 上跑 echo cleanroom"})
        time.sleep(3)
        st = api(base, token, "/api/state")
        job = st["jobs"][-1]
        if job["status"] == "ok" and "cleanroom" in " ".join(job["lines"]):
            ok(f"命令跑通：{job['id']} → cleanroom")
        else:
            bad(f"命令没跑通：{job['status']} {job['lines']}")

        body = b"cleanroom payload"
        target = os.path.join(work, "artifacts", "clean.bin")
        r = api(base, token, "/api/files/push",
                {"expr": "node:clean-node", "path": target,
                 "data_b64": base64.b64encode(body).decode()})
        r2 = api(base, token, "/api/files/pull", {"expr": "node:clean-node", "path": target})
        if r.get("ok") and base64.b64decode(r2["data_b64"]) == body:
            ok("文件推/拉往返一致")
        else:
            bad("文件往返失败")

        page = urllib.request.urlopen(base + "/", timeout=10).read().decode()
        if "NEXUS" in page and token not in page:
            ok("首页可访问且不含令牌")
        else:
            bad("首页异常（可能泄露令牌）")
    finally:
        for p in (agent, hub):
            try:
                p.terminate()
                p.wait(timeout=5)
            except Exception:
                try:
                    p.kill()
                except Exception:
                    pass
        shutil.rmtree(work, ignore_errors=True)

    print()
    if problems:
        print(f"演练失败 {len(problems)} 项")
        sys.exit(1)
    print("从零安装演练通过。")


if __name__ == "__main__":
    main()
