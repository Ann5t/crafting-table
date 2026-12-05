# -*- coding: utf-8 -*-
"""Nexus v0.1 —— 单进程：Hub + 若干节点 + 一个网页控制台。

启动：python -X utf8 app/server.py
打开：http://127.0.0.1:8080
"""
import asyncio
import json
import mimetypes
import os
import re
import subprocess
import sys
import time

BASE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(BASE)
sys.path.insert(0, os.path.join(ROOT, "lab"))

from hub import Hub                  # noqa: E402
from node import NodeAgent           # noqa: E402
from proto import encode, envelope   # noqa: E402

WEB = os.path.join(BASE, "web")
ART = os.path.join(BASE, "artifacts")
PORT = int(os.environ.get("NEXUS_PORT", "8080"))
WSL_DISTRO = os.environ.get("NEXUS_WSL", "Ubuntu-26.04-LTS")
PI_HOST = os.environ.get("NEXUS_PI_HOST", "192.168.31.116")
PI_USER = os.environ.get("NEXUS_PI_USER", "pi")
SSH_KEY = os.path.join(BASE, ".ssh", "id_ed25519")


class AdbNode(NodeAgent):
    """安卓节点：逻辑在服务器，手机上只执行。通过 adb 桥接，不要求手机装任何东西。"""

    def __init__(self, node_id, caps, hub_addr, log, serial):
        super().__init__(node_id, caps, hub_addr, log, real=True,
                         commands=["shell", "screenshot"])
        self.serial = serial

    async def _run_real(self, cid, cmd, t0):
        if cmd.strip().lower() in ("screenshot", "screencap", "截图"):
            proc = await asyncio.create_subprocess_exec(
                "adb", "-s", self.serial, "exec-out", "screencap", "-p",
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL)
            data = await proc.stdout.read()
            await proc.wait()
            os.makedirs(ART, exist_ok=True)
            name = f"phone-{int(time.time())}.png"
            with open(os.path.join(ART, name), "wb") as fh:
                fh.write(data)
            self.writer.write(encode(envelope("step.stdout", {
                "line": f"截图 {len(data) // 1024} KB → /artifacts/{name}"}, corr_id=cid)))
            await self.writer.drain()
            self.writer.write(encode(envelope("step.result", {
                "exit_code": 0, "duration_s": round(time.time() - t0, 2),
                "artifacts": [f"/artifacts/{name}"]}, corr_id=cid)))
            await self.writer.drain()
            return

        proc = await asyncio.create_subprocess_exec(
            "adb", "-s", self.serial, "shell", cmd,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
        async for raw in proc.stdout:
            line = raw.decode("utf-8", "replace").rstrip()
            if line:
                self.writer.write(encode(envelope("step.stdout", {"line": line}, corr_id=cid)))
                await self.writer.drain()
        code = await proc.wait()
        self.writer.write(encode(envelope("step.result", {
            "exit_code": code, "duration_s": round(time.time() - t0, 2), "artifacts": []}, corr_id=cid)))
        await self.writer.drain()


class App:
    def __init__(self):
        self.subs = set()
        self.jobs = {}
        self.order = []
        self.thread = []
        self.seq = 0
        self.hub = None
        self.proxy = None
        self.last_job = None
        self.hub_port = 0
        self.wsl_proc = None

    # ------------------------------------------------------------ 广播
    def broadcast(self, ev):
        data = json.dumps(ev, ensure_ascii=False)
        for q in list(self.subs):
            try:
                q.put_nowait(data)
            except asyncio.QueueFull:
                pass

    def on_hub_event(self, ev):
        if ev.get("t") in ("line", "progress"):
            job = self.jobs.get(ev["job"])
            if job is not None:
                if ev["t"] == "line":
                    job["lines"].append(ev["text"])
                else:
                    job["pct"] = ev["pct"]
        self.broadcast(ev)

    # ------------------------------------------------------------ 状态
    def state(self):
        nodes = []
        for n in self.hub.nodes.values():
            nodes.append({
                "id": n.node_id, "os": n.caps.get("os"), "arch": n.caps.get("arch"),
                "tags": n.caps.get("tags", []), "status": n.status, "load": round(n.load, 2),
                "commands": n.caps.get("commands", []),
            })
        nodes.sort(key=lambda x: x["id"])
        return {"nodes": nodes,
                "jobs": [self.jobs[i] for i in self.order[-20:]],
                "thread": self.thread[-120:]}

    # ------------------------------------------------------------ 任务
    def new_job(self, expr, cmd):
        node, cands = self.hub.pick(expr)
        self.seq += 1
        job = {
            "id": f"J-{self.seq:03d}", "expr": expr, "cmd": cmd,
            "node": node.node_id if node else None,
            "candidates": [c.node_id for c in cands],
            "status": "queued" if node else "failed",
            "started": round(time.time(), 3), "ended": None,
            "lines": [], "pct": 0, "error": None if node else "E_NODE_102",
            "detail": None if node else f"没有节点满足：{expr}",
        }
        self.jobs[job["id"]] = job
        self.order.append(job["id"])
        return job

    async def run_job(self, job):
        job["status"] = "running"
        self.broadcast({"t": "job", "job": job})
        try:
            _, res = await self.hub.dispatch(job["expr"], job["cmd"], job_id=job["id"])
        except Exception as e:  # pragma: no cover
            res = {"ok": False, "error": "E_INTERNAL", "detail": str(e)}
        job["ended"] = round(time.time(), 3)
        job["status"] = "ok" if res.get("ok") else "failed"
        job["error"] = res.get("error")
        job["detail"] = res.get("detail")
        job["duration"] = res.get("duration_s", round(job["ended"] - job["started"], 2))
        job["artifacts"] = res.get("artifacts", [])
        self.broadcast({"t": "done", "job": {
            "id": job["id"], "status": job["status"], "duration": job["duration"],
            "error": job.get("error"), "detail": job.get("detail"),
        }})

    # ------------------------------------------------------------ 对话（规则版）
    def reply(self, text):
        t = text.strip()
        self.last_job = None

        if re.search(r"(设备|节点|devices|清单)", t, re.I):
            rows = [f'{n["id"]:<9} {n["os"]}/{n["arch"]:<6} {"在线" if n["status"]=="online" else "离线"}'
                    for n in self.state()["nodes"]]
            return "现在接入的节点：\n" + "\n".join(rows) + "\n\n可以直接说：在 jetson 上编译"

        if re.search(r"(帮助|help|能干什么|怎么用)", t, re.I):
            return ("我目前会这几件事（规则版，接模型是下一步）：\n"
                    "· 在 windows 上跑 echo hi\n"
                    "· 在 jetson 上编译\n"
                    "· 看看有哪些设备\n"
                    "· 断网 8 秒   （模拟链路故障，看它怎么判离线）")

        if re.search(r"(断网|黑洞|拔网线)", t):
            asyncio.create_task(self._cut_pi())
            return "把树莓派的 SSH 隧道掐掉 8 秒——看它掉线，再自己回来。"

        m = re.search(r"(?:在|用)\s*([^\s，。]+?)\s*(?:上|里|机)?\s*(?:跑|执行|运行|编译|build|拉取|截图|截屏)\s*[:：]?\s*(.*)", t)
        if m:
            target, cmd = m.group(1), m.group(2).strip()
            expr, cmd = self._resolve(target, cmd)
            if expr is None:
                return f"没认出「{target}」是哪台。可以试试：windows / jetson / 手机。"
            job = self.new_job(expr, cmd)
            if job["status"] != "queued":
                return f"没有节点满足 {expr}。可能那台掉线了。"
            self.last_job = job
            asyncio.create_task(self.run_job(job))
            return f"好，派给 {job['node']} 了（候选 {len(job['candidates'])} 台）。"

        return ("没听懂。试试：「在 windows 上跑 echo hi」或者「看看有哪些设备」。")

    def _resolve(self, target, cmd):
        tl = target.lower().strip()
        if tl in ("pi", "rpi", "树莓派", "树莓", "raspberry", "raspberrypi"):
            return "tag:rpi", cmd or "uname -m && cat /proc/device-tree/model"
        if any(k in tl for k in ("jetson", "cuda")):
            return "tag:jetson", cmd or "make -j4"
        if any(k in tl for k in ("wsl", "ubuntu")):
            return "tag:wsl", cmd or "uname -a && python3 --version"
        if any(k in tl for k in ("windows", "win", "本机", "pc")):
            return "os=windows", cmd or "echo hello-from-windows"
        if any(k in tl for k in ("手机", "android", "平板")):
            expr = "os=android AND NOT tag:sim" if "PHONE-01" in self.hub.nodes else "os=android"
            return expr, cmd or "screenshot"
        for n in self.hub.nodes.values():
            if n.node_id.lower() == tl:
                return f"os={n.caps['os']}", cmd or "echo hi"
        return None, cmd

    async def _cut_pi(self):
        """真的把树莓派隧道掐断 8 秒：验离线判定和自动恢复。"""
        pidfile = os.path.join(BASE, ".pi.pid")
        try:
            pid = int(open(pidfile).read().strip())
            subprocess.run(["taskkill", "/F", "/PID", str(pid)],
                           capture_output=True, timeout=5)
            print("[pi] 隧道已切断", flush=True)
        except Exception as e:
            print(f"[pi] 切断失败：{e}", flush=True)
            return
        await asyncio.sleep(8)
        self._spawn_pi_node(self.hub_port)

    # ------------------------------------------------------------ HTTP
    async def handle(self, reader, writer):
        try:
            head = await reader.readuntil(b"\r\n\r\n")
        except Exception:
            writer.close()
            return
        lines = head.decode("latin1").split("\r\n")
        try:
            method, path, _ = lines[0].split(" ")
        except ValueError:
            writer.close()
            return
        headers = {}
        for ln in lines[1:]:
            if ":" in ln:
                k, v = ln.split(":", 1)
                headers[k.strip().lower()] = v.strip()
        body = b""
        n = int(headers.get("content-length", 0) or 0)
        if n:
            body = await reader.readexactly(n)

        path = path.split("?")[0]
        try:
            if path == "/api/state":
                await self.send_json(writer, self.state())
            elif path == "/api/events":
                await self.sse(reader, writer)
            elif path == "/api/message" and method == "POST":
                payload = json.loads(body.decode("utf-8") or "{}")
                text = (payload.get("text") or "").strip()
                if not text:
                    await self.send_json(writer, {"ok": False})
                    return
                self.thread.append({"kind": "msg", "role": "user", "text": text, "ts": time.time()})
                answer = self.reply(text)
                self.thread.append({"kind": "msg", "role": "bot", "text": answer, "ts": time.time()})
                if self.last_job:
                    self.thread.append({"kind": "job", "id": self.last_job["id"]})
                await self.send_json(writer, {"reply": answer, "job": self.last_job})
            elif path.startswith("/artifacts/"):
                await self.serve_file(writer, path.lstrip("/"), ART)
            else:
                await self.serve_static(writer, path)
        except (ConnectionResetError, BrokenPipeError):
            pass
        finally:
            try:
                writer.close()
            except Exception:
                pass

    async def send_json(self, writer, obj):
        data = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\n"
                     b"Content-Length: " + str(len(data)).encode() + b"\r\n"
                     b"Cache-Control: no-store\r\n\r\n" + data)
        await writer.drain()

    async def serve_static(self, writer, path):
        rel = "index.html" if path in ("/", "") else path.lstrip("/")
        await self.serve_file(writer, rel, WEB)

    async def serve_file(self, writer, rel, root):
        full = os.path.normpath(os.path.join(root, rel))
        if not full.startswith(root) or not os.path.isfile(full):
            writer.write(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            await writer.drain()
            return
        ctype = mimetypes.guess_type(full)[0] or "application/octet-stream"
        with open(full, "rb") as fh:
            data = fh.read()
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Type: " + ctype.encode() +
                     b"; charset=utf-8\r\nContent-Length: " + str(len(data)).encode() +
                     b"\r\nCache-Control: no-store\r\n\r\n" + data)
        await writer.drain()

    async def sse(self, reader, writer):
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\n"
                     b"Cache-Control: no-cache\r\nConnection: keep-alive\r\n"
                     b"X-Accel-Buffering: no\r\n\r\n")
        await writer.drain()
        q = asyncio.Queue(maxsize=512)
        self.subs.add(q)
        try:
            writer.write(b"retry: 2000\n\n")
            await writer.drain()
            while True:
                data = await q.get()
                writer.write(b"data: " + data.encode("utf-8") + b"\n\n")
                await writer.drain()
        except (ConnectionResetError, BrokenPipeError, asyncio.CancelledError):
            pass
        finally:
            self.subs.discard(q)

    # ------------------------------------------------------------ 真机接入
    def _spawn_wsl_node(self, hub_port):
        """在 WSL 里起一台真 Linux 节点。失败不影响主流程。"""
        try:
            lab = os.path.join(ROOT, "lab").replace("\\", "/")
            if len(lab) > 2 and lab[1] == ":":
                lab = "/mnt/" + lab[0].lower() + lab[2:]
            cmd = (f"cd '{lab}' && python3 run_node.py --hub 127.0.0.1:{hub_port} "
                   f"--id WSL-01 --os linux --arch x86_64 --tags wsl,dev --real")
            proc = subprocess.Popen(
                ["wsl", "-d", WSL_DISTRO, "--", "bash", "-lc", cmd],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            self.wsl_proc = proc
            print(f"[wsl] 已拉起 WSL 节点（{WSL_DISTRO}）", flush=True)
        except Exception as e:
            print(f"[wsl] 拉起失败：{e}", flush=True)

    def _spawn_pi_node(self, hub_port):
        """树莓派在另一台机器上，用 SSH 反向隧道把 hub 端口送过去，不用开防火墙。"""
        if not os.path.isfile(SSH_KEY):
            print("[pi] 没有 SSH key，跳过", flush=True)
            return
        pidfile = os.path.join(BASE, ".pi.pid")
        if os.path.isfile(pidfile):
            try:
                old = int(open(pidfile).read().strip())
                subprocess.run(["taskkill", "/F", "/PID", str(old)],
                               capture_output=True, timeout=5)
            except Exception:
                pass
        remote = ("cd ~/nexus && exec python3 run_node.py --hub 127.0.0.1:9000 "
                  "--id RPI-01 --os linux --arch aarch64 --tags rpi,arm --real")
        args = ["ssh", "-i", SSH_KEY,
                "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL",
                "-o", "ServerAliveInterval=15", "-o", "ExitOnForwardFailure=yes",
                "-R", f"9000:127.0.0.1:{hub_port}",
                f"{PI_USER}@{PI_HOST}", remote]
        try:
            p = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                 creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            with open(pidfile, "w") as fh:
                fh.write(str(p.pid))
            print(f"[pi] 已拉起树莓派节点 {PI_USER}@{PI_HOST}", flush=True)
        except Exception as e:
            print(f"[pi] 拉起失败：{e}", flush=True)

    @staticmethod
    def _adb_serial():
        try:
            out = subprocess.run(["adb", "devices"], capture_output=True, text=True, timeout=5).stdout
        except Exception:
            return None
        for line in out.splitlines()[1:]:
            parts = line.split()
            if len(parts) >= 2 and parts[1] == "device":
                return parts[0]
        return None

    async def _watch_phone(self):
        """手机插上并授权后自动接入，作为真安卓节点。"""
        await asyncio.sleep(1.0)
        while True:
            if "PHONE-01" not in self.hub.nodes:
                serial = await asyncio.get_running_loop().run_in_executor(None, self._adb_serial)
                if serial:
                    node = AdbNode("PHONE-01", {
                        "os": "android", "arch": "arm64", "tags": ["mobile", "real"],
                        "software": {}, "cpu": 8,
                    }, ("127.0.0.1", self.hub_port), lambda k, t: None, serial)
                    asyncio.create_task(node.run())
                    print(f"[adb] 手机接入 {serial}", flush=True)
            await asyncio.sleep(8)

    # ------------------------------------------------------------ 启动
    async def start(self):
        loop = asyncio.get_running_loop()
        self.hub = Hub(lambda k, t: print(f"[hub] {t}", flush=True),
                       heartbeat_ms=1000, offline_after=3.0,
                       on_event=self.on_hub_event)
        hub_port = await self.hub.start()

        nodes = {
            "WIN-01": NodeAgent("WIN-01", {
                "os": "windows", "arch": "x64", "tags": ["dev", "desk"],
                "software": {"vscode": "1.9"}, "cpu": 8,
            }, ("127.0.0.1", hub_port), lambda k, t: None, real=True),
        }
        for n in nodes.values():
            loop.create_task(n.run())
        await asyncio.sleep(0.6)

        self.hub_port = hub_port
        self._spawn_wsl_node(hub_port)
        self._spawn_pi_node(hub_port)
        loop.create_task(self._watch_phone())

        server = await asyncio.start_server(self.handle, "127.0.0.1", PORT)
        print(f"\n  Nexus 控制台  →  http://127.0.0.1:{PORT}\n", flush=True)
        self.broadcast({"t": "nodes"})
        async with server:
            await server.serve_forever()


if __name__ == "__main__":
    try:
        asyncio.run(App().start())
    except KeyboardInterrupt:
        pass


