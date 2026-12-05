# -*- coding: utf-8 -*-
"""演示：在一台 Windows 上，用进程模拟多平台设备，跑通"调度 → 执行 → 回传"。

运行：python -X utf8 demo.py
"""
import asyncio
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from chaos import ChaosProxy
from hub import Hub
from node import NodeAgent

T0 = time.time()
PAD = 0


def log(kind, text):
    global PAD
    if kind == "hub":
        tag = "HUB "
    elif kind == "net":
        tag = "NET "
    elif kind == "exec":
        tag = "EXEC"
    elif kind == "demo":
        tag = "DEMO"
    else:
        tag = kind[:4].upper()
    print(f"[{time.time() - T0:6.2f}s] {tag} {text}", flush=True)


def sep(title=""):
    print("\n" + "─" * 78)
    if title:
        print(f" {title}")
        print("─" * 78)


def table(rows):
    widths = [max(len(str(r[i])) for r in rows) for i in range(len(rows[0]))]
    for ri, row in enumerate(rows):
        line = "  ".join(str(c).ljust(w) for c, w in zip(row, widths))
        print("  " + line)
        if ri == 0:
            print("  " + "  ".join("─" * w for w in widths))


async def spawn(nodes, name, timeout=None):
    agent = nodes[name]
    task = asyncio.create_task(agent.run())
    return task


async def main():
    sep("① 起 Hub（模拟云端那台 Ubuntu）")
    hub = Hub(log, heartbeat_ms=800, offline_after=2.0)
    port = await hub.start()
    log("demo", f"Hub 端口 {port}；下面三个节点都连它")

    sep("② 起三个「设备」：一个真 Windows，一个假 Linux/ARM，一个假 Android")
    proxy = ChaosProxy(("127.0.0.1", port), log)
    pport = await proxy.start()

    nodes = {
        "WIN-01": NodeAgent("WIN-01", {
            "os": "windows", "arch": "x64", "tags": ["dev", "desk"],
            "software": {"vscode": "1.9"}, "cpu": 8,
        }, ("127.0.0.1", port), log, real=True),

        # 走 proxy，模拟"在公司内网"的那台 ARM 板子
        "ARM-01": NodeAgent("ARM-01", {
            "os": "linux", "arch": "arm64", "tags": ["jetson", "cuda"],
            "software": {"tensorrt": "10.0"}, "cpu": 6,
        }, ("127.0.0.1", pport), log, real=False),

        "PHONE-01": NodeAgent("PHONE-01", {
            "os": "android", "arch": "arm64", "tags": ["mobile"],
            "software": {}, "cpu": 8,
        }, ("127.0.0.1", pport), log, real=False, commands=["screenshot"]),
    }
    tasks = {k: asyncio.create_task(v.run()) for k, v in nodes.items()}
    await asyncio.sleep(1.0)

    sep("③ 注册表（Hub 看到的世界）")
    table(hub.table())

    sep("④ 任务一：能力匹配 os=windows → 真在这台 Windows 上执行")
    t = time.time()
    jid, res = await hub.dispatch("os=windows AND tag:dev",
                                  "echo hello-from-windows && echo build-ok")
    print(f"  → 结果 {res}  耗时 {time.time() - t:.2f}s")

    sep("⑤ 任务二：能力匹配 tag:jetson（模拟节点，看进度流）")
    t = time.time()
    jid, res = await hub.dispatch("tag:jetson", "make -j4")
    print(f"  → 结果 {res}  耗时 {time.time() - t:.2f}s")

    sep("⑥ 任务三：把 shell 任务发给 Android 节点 → 应被能力校验拒绝")
    jid, res = await hub.dispatch("os=android", "ls /")
    print(f"  → 结果 {res}")

    sep("⑦ 加 600ms 网络延迟，再跑一次同一个任务，看代价")
    proxy.delay = 0.6
    t = time.time()
    jid, res = await hub.dispatch("tag:jetson", "make -j4")
    print(f"  → 结果 ok={res.get('ok')}  耗时 {time.time() - t:.2f}s  （同一任务，只改了网络）")
    proxy.delay = 0.0

    sep("⑧ 黑洞：链路还在，但数据全丢 → 心跳超时 → 判离线")
    proxy.blackhole = True
    await asyncio.sleep(3.4)
    table([("节点", "状态"), *[(n.node_id, "在线" if n.status == "online" else "离线") for n in hub.nodes.values()]])
    jid, res = await hub.dispatch("tag:jetson", "make -j4")
    print(f"  → 离线时调度：{res['error']}  {res['detail']}")
    proxy.blackhole = False
    await asyncio.sleep(1.2)
    jid, res = await hub.dispatch("tag:jetson", "make -j4")
    print(f"  → 恢复后调度：ok={res.get('ok')}")

    sep("⑨ 物理断链 → 节点感知 EOF → 重连")
    proxy.cut()
    await asyncio.sleep(0.5)
    print("  当前状态：", {n.node_id: ("在线" if n.status == "online" else "离线") for n in hub.nodes.values()})
    tasks["ARM-01"] = asyncio.create_task(nodes["ARM-01"].run())
    await asyncio.sleep(1.0)
    jid, res = await hub.dispatch("tag:jetson", "make -j4")
    print(f"  → 重连后调度：ok={res.get('ok')}")

    sep("⑩ 结算")
    print(f"  这次演示一共用了 {len(nodes)} 个进程、1 台物理机、0 台真机。")
    print("  Windows 节点是真执行；ARM/Android 是模拟执行——协议、调度、能力匹配、"
          "流式回传、离线判定都是真的。")

    for t in tasks.values():
        t.cancel()
    await asyncio.sleep(0.1)
    await hub.stop()


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        pass


