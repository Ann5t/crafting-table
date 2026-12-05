# -*- coding: utf-8 -*-
"""Hub：注册表 + 调度 + 任务下发。演示用，单进程，真 TCP。"""
import asyncio
import itertools
import time

from proto import decode, encode, envelope, match

ONLINE = "online"
OFFLINE = "offline"


class Node:
    def __init__(self, node_id, caps, writer):
        self.node_id = node_id
        self.caps = caps
        self.writer = writer
        self.status = ONLINE
        self.last_seen = time.time()
        self.load = 0.0
        self.jobs = 0

    def __repr__(self):
        return f"<{self.node_id} {self.caps.get('os')}/{self.caps.get('arch')}>"


class Hub:
    def __init__(self, log, heartbeat_ms=1000, offline_after=2.5, on_event=None):
        self.log = log
        self.on_event = on_event
        self.nodes = {}
        self.waiters = {}
        self.heartbeat_ms = heartbeat_ms
        self.offline_after = offline_after
        self.job_seq = itertools.count(1)
        self.server = None
        self.port = None

    # ------------------------------------------------------------ 生命周期
    async def start(self, host="127.0.0.1"):
        self.server = await asyncio.start_server(self._on_conn, host, 0)
        self.port = self.server.sockets[0].getsockname()[1]
        asyncio.create_task(self._sweeper())
        self.log("hub", f"listening on {host}:{self.port}")
        return self.port

    async def stop(self):
        for n in self.nodes.values():
            try:
                n.writer.close()
            except Exception:
                pass
        if self.server:
            self.server.close()

    async def _sweeper(self):
        while True:
            await asyncio.sleep(0.5)
            for n in list(self.nodes.values()):
                if n.status == ONLINE and time.time() - n.last_seen > self.offline_after:
                    n.status = OFFLINE
                    self.log("hub", f"!! {n.node_id} 心跳超时，标记离线")

    # ------------------------------------------------------------ 连接
    async def _on_conn(self, reader, writer):
        peer = writer.get_extra_info("peername")
        try:
            line = await reader.readline()
            msg = decode(line)
            if not msg or msg["type"] != "node.hello":
                writer.close()
                return
            p = msg["payload"]
            node = Node(p["node_id"], p["caps"], writer)
            self.nodes[node.node_id] = node
            self.log("hub", f"节点接入 {node.node_id}  os={p['caps']['os']} arch={p['caps']['arch']}")
            writer.write(encode(envelope("node.welcome", {
                "heartbeat_ms": self.heartbeat_ms,
                "hub_ts": time.time(),
            })))
            await writer.drain()
            asyncio.create_task(self._read_loop(node, reader))
        except Exception as e:
            self.log("hub", f"接入失败 {peer}: {e}")
            writer.close()

    async def _read_loop(self, node, reader):
        while True:
            line = await reader.readline()
            if not line:
                break
            msg = decode(line)
            if not msg:
                continue
            t = msg["type"]
            node.last_seen = time.time()
            if t == "node.heartbeat":
                node.load = msg["payload"].get("load", 0.0)
                node.status = ONLINE
            elif t in ("step.stdout", "step.progress", "step.result", "step.reject"):
                self._on_step(node, msg)
            elif t == "node.bye":
                self.log("hub", f"节点主动下线 {node.node_id}")
                break
        if node.status == ONLINE:
            node.status = OFFLINE
            self.log("hub", f"连接断开 {node.node_id} → 离线")
        writer = node.writer
        try:
            writer.close()
        except Exception:
            pass

    # ------------------------------------------------------------ 任务
    def _on_step(self, node, msg):
        cid = msg["corr_id"]
        fut = self.waiters.get(cid)
        t = msg["type"]
        p = msg["payload"]
        if t == "step.stdout":
            self.log("exec", f"{node.node_id} ▸ {p['line'].rstrip()}")
            self._emit({"t": "line", "job": cid, "text": p.get("line", "")})
        elif t == "step.progress":
            self.log("exec", f"{node.node_id} ▸ {p['pct']:>3}% {p.get('note','')}".rstrip())
            self._emit({"t": "progress", "job": cid, "pct": p.get("pct", 0), "note": p.get("note", "")})
        elif t in ("step.result", "step.reject"):
            if fut and not fut.done():
                fut.set_result((t, p))

    def _emit(self, ev):
        if self.on_event:
            try:
                self.on_event(ev)
            except Exception:
                pass

    def pick(self, expr):
        cands = [n for n in self.nodes.values()
                 if n.status == ONLINE and match(expr, n.caps)]
        if not cands:
            return None, []
        cands.sort(key=lambda n: (n.load, n.jobs))
        return cands[0], cands

    async def dispatch(self, expr, cmd, timeout=20, job_id=None):
        job_id = job_id or f"job_{next(self.job_seq):03d}"
        node, cands = self.pick(expr)
        if node is None:
            return job_id, {"ok": False, "error": "E_NODE_102",
                            "detail": f"没有节点满足能力表达式：{expr}"}
        fut = asyncio.get_running_loop().create_future()
        self.waiters[job_id] = fut
        node.jobs += 1
        self.log("hub", f"调度 {job_id} → {node.node_id}  条件 [{expr}]  候选 {len(cands)} 台")
        node.writer.write(encode(envelope("job.dispatch", {
            "cmd": cmd,
            "workdir": ".",
            "timeout_s": timeout,
        }, corr_id=job_id)))
        try:
            await node.writer.drain()
            kind, payload = await asyncio.wait_for(fut, timeout=timeout)
        except asyncio.TimeoutError:
            return job_id, {"ok": False, "error": "E_JOB_201", "detail": "执行超时"}
        finally:
            node.jobs -= 1
            self.waiters.pop(job_id, None)
        if kind == "step.reject":
            return job_id, {"ok": False, "error": payload.get("code"), "detail": payload.get("reason")}
        return job_id, {"ok": payload.get("exit_code") == 0, **payload}

    def table(self):
        rows = [("节点", "系统", "架构", "标签", "状态", "负载")]
        for n in self.nodes.values():
            rows.append((n.node_id, n.caps.get("os", "?"), n.caps.get("arch", "?"),
                         ",".join(n.caps.get("tags", [])) or "-",
                         "在线" if n.status == ONLINE else "离线",
                         f"{n.load:.2f}"))
        return rows
