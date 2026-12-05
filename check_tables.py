# -*- coding: utf-8 -*-
"""检查 md 中是否有未写题注的表格（表格前一行应为 **表 ...**）。"""
import glob
import os
import re

for f in sorted(glob.glob(os.path.join(os.path.dirname(__file__), "md", "*.md"))):
    lines = open(f, encoding="utf-8").read().split("\n")
    for i, ln in enumerate(lines):
        if ln.strip().startswith("|") and (i == 0 or not lines[i - 1].strip()):
            prev = ""
            j = i - 1
            while j >= 0 and not lines[j].strip():
                j -= 1
            prev = lines[j].strip() if j >= 0 else ""
            if not (prev.startswith("**表") and prev.endswith("**")):
                print(f"{os.path.basename(f)}:{i+1}  header={ln.strip()[:60]}  prev={prev[:40]!r}")
