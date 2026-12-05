# -*- coding: utf-8 -*-
"""验收/压测脚本共用的几件事：base、token、目标节点、目标路径。

坑都踩过了，集中在这里：
- token 可能是 DPAPI 密文（Windows 上），读文件读不出来 → 先看环境变量
- 路径要按**目标节点**的系统挑，不是按"网里有没有 Linux"
- 节点 id 要精确，不是"随便挑一台"
"""

import base64
import hashlib
import json
import os
import pathlib
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
ENC_PREFIX = "dpapi:"


class Client:
    def __init__(self, base=None, token=None, token_file=None):
        self.base = (base or os.environ.get("NEXUS_HUB") or "http://127.0.0.1:8080").rstrip("/")
        self.token = token or os.environ.get("NEXUS_TOKEN") or self._read_token(token_file)
        if not self.token:
            raise SystemExit(
                "拿不到 token：设 NEXUS_TOKEN，或确保 nexus.token 是明文（Windows 上是密文）"
            )
        self._nodes = None

    @staticmethod
    def _read_token(token_file=None):
        path = token_file or os.environ.get("NEXUS_TOKEN_FILE") or str(ROOT / "nexus.token")
        try:
            raw = open(path, encoding="utf-8").read().strip()
        except OSError:
            return ""
        if raw.startswith(ENC_PREFIX):
            # DPAPI 密文，Python 解不了：提示从启动日志里取
            print(f"[提示] {path} 是 DPAPI 密文，改用 NEXUS_TOKEN 环境变量")
            return ""
        return raw

    def call(self, path, payload=None, method=None, timeout=120):
        data = json.dumps(payload).encode() if payload is not None else None
        req = urllib.request.Request(
            self.base + path,
            data=data,
            method=method or ("POST" if payload is not None else "GET"),
            headers={"Authorization": "Bearer " + self.token, "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                body = r.read().decode()
        except urllib.error.HTTPError as e:
            raise SystemExit(f"{path} 返回 {e.code}：{e.read().decode()[:200]}")
        try:
            return json.loads(body)
        except json.JSONDecodeError:
            raise SystemExit(f"{path} 返回的不是 JSON：{body[:200]}")

    def say(self, text):
        return self.call("/api/message", {"text": text}).get("reply", "")

    def nodes(self):
        if self._nodes is None:
            self._nodes = self.call("/api/state").get("nodes", [])
        return self._nodes

    def node(self, node_id):
        for n in self.nodes():
            if n.get("id") == node_id:
                return n
        raise SystemExit(f"没有这个节点：{node_id}（在线：{[n.get('id') for n in self.nodes()]}）")

    def path_for(self, node_id, name):
        """给目标节点挑一个它自己系统写得进去的路径。"""
        os_name = self.node(node_id).get("os", "")
        if "linux" in os_name:
            return f"/tmp/{name}"
        if "windows" in os_name:
            d = ROOT / "artifacts"
            d.mkdir(exist_ok=True)
            return str(d / name)
        raise SystemExit(f"不认识的系统：{os_name}")


def sha256_b64(blob):
    return hashlib.sha256(blob).hexdigest(), base64.b64encode(blob).decode()
