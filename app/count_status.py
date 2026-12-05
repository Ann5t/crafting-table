# -*- coding: utf-8 -*-
"""数验收清单的 ✅/⚠️/❌ 并回写统计行。"""

import io
import re
import sys

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in rows)
total = len(rows)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {total} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(total, c["✅"], c["⚠️"], c["❌"])
print(line)
