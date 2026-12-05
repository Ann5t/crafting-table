# -*- coding: utf-8 -*-
"""把验收清单里所有非 ✅ 的行打印出来，供逐条核对。"""

import re

src = open("docs/验收清单.md", encoding="utf-8").read()
rows = re.findall(r"^\| ([A-J]-\d+) \| ([^|]+) \| (⚠️|❌) \| ([^|]*) \|", src, re.M)
out = []
for rid, name, status, note in rows:
    out.append(f"{rid}\t{name.strip()}\t{status}\t{note.strip()[:150]}")
open("app/non_ok.txt", "w", encoding="utf-8").write("\n".join(out) + "\n")
print(len(rows))
