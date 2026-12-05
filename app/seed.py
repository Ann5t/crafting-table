# -*- coding: utf-8 -*-
"""给控制台灌一段演示对话（用于截图/演示）。"""
import json
import sys
import time
import urllib.request

BASE = "http://127.0.0.1:8080"


def post(text):
    req = urllib.request.Request(
        BASE + "/api/message",
        data=json.dumps({"text": text}, ensure_ascii=False).encode("utf-8"),
        headers={"Content-Type": "application/json; charset=utf-8"},
    )
    return json.loads(urllib.request.urlopen(req, timeout=10).read())


def main():
    texts = sys.argv[1:] or [
        "看看有哪些设备",
        "在 jetson 上编译",
        "在 windows 上跑 dir /b",
    ]
    for t in texts:
        r = post(t)
        print("·", t, "→", (r.get("reply") or "")[:32].replace("\n", " "))
        time.sleep(1.5)


if __name__ == "__main__":
    main()
