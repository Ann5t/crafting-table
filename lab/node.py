# -*- coding: utf-8 -*-
"""Node：一个可脚本化的"设备"。同一份代码用不同 profile 跑，就变成不同平台。"""
import asyncio
import base64
import os
import time

from proto import decode, encode, envelope


class NodeAgent:
    def __init__(self, node_id, caps, hub_addr, log, real=False, commands=None):
        self.node_id = node_id
        self.caps = caps
        self.hub_addr = hub_addr
        self.log = log
        self.real = real
        self.commands = commands or ["shell"]
        self.reader = None
        self.writer = None
        self.alive = True

    async def run(self, stop_event=None):
        host, port = self.hub_addr
        self.reader, self.writer = await asyncio.open_connection(host, port)
        self.writer.write(encode(envelope("node.hello", {
            "node_id": self.node_id,
            "caps": {**self.caps, "commands": self.commands},
            "agent": "lab-0.1",
        })))
        await self.writer.drain()
        msg = decode(await self.reader.readline())
        hb = msg["payload"]["heartbeat_ms"] / 1000
        asyncio.create_task(self._heartbeat(hb))
        try:
            while self.alive:
                line = await self.reader.readline()
                if not line:
                    break
                m = decode(line)
                if m and m["type"] == "job.dispatch":
                    asyncio.create_task(self._handle(m))
                elif m and m["type"] in ("file.push", "file.pull"):
                    await self._handle_file(m)
        except (ConnectionResetError, asyncio.CancelledError):
            pass
        finally:
            self.writer.close()

    async def _heartbeat(self, interval):
        while self.alive:
            await asyncio.sleep(interval)
            try:
                self.writer.write(encode(envelope("node.heartbeat", {
                    "load": 0.15, "jobs": 0,
                })))
                await self.writer.drain()
            except Exception:
                break

    async def _handle_file(self, msg):
        cid = msg["corr_id"]
        p = msg["payload"]
        try:
            if msg["type"] == "file.push":
                data = base64.b64decode(p.get("data_b64", ""))
                path = p["path"]
                parent = os.path.dirname(path)
                if parent:
                    os.makedirs(parent, exist_ok=True)
                with open(path, "wb") as f:
                    f.write(data)
                reply = {"ok": True, "bytes": len(data), "name": path}
            else:
                path = p["path"]
                limit = int(p.get("max_bytes", 1 << 20))
                size = os.path.getsize(path)
                if size > limit:
                    raise ValueError(f"文件 {size}B 超过上限 {limit}B")
                with open(path, "rb") as f:
                    data = f.read()
                reply = {"ok": True, "bytes": len(data), "name": path,
                         "data_b64": base64.b64encode(data).decode()}
        except Exception as e:
            reply = {"ok": False, "error": str(e)}
        self.writer.write(encode(envelope("file.result", reply, corr_id=cid)))
        await self.writer.drain()

    # ------------------------------------------------------------ 执行
    async def _handle(self, msg):
        cid = msg["corr_id"]
        cmd = msg["payload"]["cmd"]
        t0 = time.time()

        if "shell" not in self.commands:
            self.writer.write(encode(envelope("step.reject", {
                "code": "E_POLICY_301",
                "reason": f"{self.node_id} 是 {self.caps['os']} 节点，没有 shell 能力",
            }, corr_id=cid)))
            await self.writer.drain()
            return

        if self.real:
            await self._run_real(cid, cmd, t0)
        else:
            await self._run_sim(cid, cmd, t0)

    async def _run_real(self, cid, cmd, t0):
        proc = await asyncio.create_subprocess_shell(
            cmd,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
        )
        async for raw in proc.stdout:
            line = raw.decode("utf-8", "replace").rstrip()
            if line:
                self.writer.write(encode(envelope("step.stdout", {"line": line}, corr_id=cid)))
                await self.writer.drain()
        code = await proc.wait()
        self.writer.write(encode(envelope("step.result", {
            "exit_code": code,
            "duration_s": round(time.time() - t0, 2),
            "artifacts": [],
        }, corr_id=cid)))
        await self.writer.drain()

    async def _run_sim(self, cid, cmd, t0):
        """模拟节点：不真跑，按剧本回放，用来测协议与调度。"""
        os_name = self.caps["os"]
        script = {
            "linux": [("make -j4", 12), ("[ 12%] Building CXX object", 34),
                      ("[ 58%] Linking CXX executable", 71), ("[100%] Built target firmware", 100)],
            "android": [("screencap", 40), ("window dump", 80), ("ok", 100)],
        }.get(os_name, [("run", 50), ("done", 100)])
        for line, pct in script:
            if not self.alive:
                return
            await asyncio.sleep(0.35)
            if pct < 100:
                self.writer.write(encode(envelope("step.stdout", {"line": f"$ {line}"}, corr_id=cid)))
                await self.writer.drain()
            self.writer.write(encode(envelope("step.progress", {"pct": pct, "note": line[:24]}, corr_id=cid)))
            await self.writer.drain()
        self.writer.write(encode(envelope("step.result", {
            "exit_code": 0,
            "duration_s": round(time.time() - t0, 2),
            "artifacts": [f"{self.node_id}/build.log"],
        }, corr_id=cid)))
        await self.writer.drain()

    def kill(self):
        """模拟设备断电/拔网线。"""
        self.alive = False
        try:
            self.writer.close()
        except Exception:
            pass

