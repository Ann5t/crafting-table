# -*- coding: utf-8 -*-
"""Chaos Proxy：夹在节点和 Hub 之间的"坏网络"。测延迟、丢包、黑洞、断链。"""
import asyncio
import random


class ChaosProxy:
    def __init__(self, upstream, log):
        self.upstream = upstream
        self.log = log
        self.delay = 0.0
        self.drop = 0.0
        self.blackhole = False
        self.server = None
        self.port = None
        self.writers = []

    async def start(self):
        self.server = await asyncio.start_server(self._on_client, "127.0.0.1", 0)
        self.port = self.server.sockets[0].getsockname()[1]
        return self.port

    async def _on_client(self, cr, cw):
        ur, uw = await asyncio.open_connection(*self.upstream)
        self.writers.append((cw, uw))
        await asyncio.gather(
            self._pump(cr, uw, "→"),
            self._pump(ur, cw, "←"),
            return_exceptions=True,
        )

    async def _pump(self, src, dst, arrow):
        try:
            while True:
                line = await src.readline()
                if not line:
                    break
                if self.blackhole:
                    continue
                if self.drop and random.random() < self.drop:
                    continue
                if self.delay:
                    await asyncio.sleep(self.delay)
                dst.write(line)
                await dst.drain()
        except (ConnectionResetError, BrokenPipeError, asyncio.CancelledError):
            pass
        finally:
            try:
                dst.close()
            except Exception:
                pass

    def cut(self):
        """物理断链：直接关掉所有连接，节点会感知到 EOF。"""
        for cw, uw in list(self.writers):
            try:
                cw.close()
                uw.close()
            except Exception:
                pass
        self.writers.clear()
        self.log("net", "✂ 链路被切断（TCP close）")
