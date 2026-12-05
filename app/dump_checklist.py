# -*- coding: utf-8 -*-
"""导出验收清单全表，逐条核对用。"""

import re

src = open("docs/验收清单.md", encoding="utf-8").read()
rows = re.findall(r"^\| ([A-J]-\d+) \| ([^|]+) \| (✅|⚠️|❌) \| ([^|]*) \|", src, re.M)
out = []
for rid, name, status, note in rows:
    out.append(f"{rid}\t{status}\t{name.strip()}\t{note.strip()}")
open("app/checklist_dump.txt", "w", encoding="utf-8").write("\n".join(out) + "\n")
print(len(rows))
