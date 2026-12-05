# -*- coding: utf-8 -*-
"""把一个进程变成一台「设备」。在 WSL / Linux / 树莓派 上直接跑这个脚本即可。

    python3 run_node.py --hub 127.0.0.1:51834 --id WSL-01 --os linux --arch x86_64 --tags wsl --real
"""
import argparse
import asyncio
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from node import NodeAgent  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--hub", required=True, help="host:port")
    ap.add_argument("--id", required=True)
    ap.add_argument("--os", default="linux")
    ap.add_argument("--arch", default="x86_64")
    ap.add_argument("--tags", default="")
    ap.add_argument("--software", default="", help="a=1,b=2")
    ap.add_argument("--commands", default="shell")
    ap.add_argument("--real", action="store_true")
    args = ap.parse_args()

    host, port = args.hub.rsplit(":", 1)
    caps = {
        "os": args.os,
        "arch": args.arch,
        "tags": [t for t in args.tags.split(",") if t],
        "software": dict(kv.split("=", 1) for kv in args.software.split(",") if "=" in kv),
        "cpu": os.cpu_count(),
    }
    agent = NodeAgent(args.id, caps, (host, int(port)),
                      lambda k, t: print(t, flush=True),
                      real=args.real,
                      commands=[c for c in args.commands.split(",") if c])
    try:
        asyncio.run(agent.run())
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
