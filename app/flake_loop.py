# -*- coding: utf-8 -*-
"""反复跑测试，抓偶发失败。

用法：python app/flake_loop.py [轮数] [额外 cargo test 参数...]

命中失败时会把「哪个测试、哪一行 panic」打出来，并保留完整输出到 app/flake-fail.txt。
"""

import subprocess
import sys

rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 10
extra = sys.argv[2:]
workspace = "nexus-rs"

hits = 0
for i in range(1, rounds + 1):
    r = subprocess.run(
        ["cargo", "test", "--no-fail-fast"] + extra,
        cwd=workspace,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if "test result: FAILED" in r.stdout:
        hits += 1
        print(f"第 {i} 轮失败：")
        for line in r.stdout.splitlines():
            s = line.strip()
            if s.startswith("test ") and s.endswith("FAILED"):
                print("  ", s)
            elif "panicked at" in s:
                print("  ", s)
        with open("app/flake-fail.txt", "w", encoding="utf-8") as f:
            f.write(r.stdout[-20000:])
        break
    print(f"第 {i} 轮 ok")

print(f"\n共跑 {i} 轮，失败 {hits} 次")
sys.exit(1 if hits else 0)
