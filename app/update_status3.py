# -*- coding: utf-8 -*-
"""H-08 状态更新 + 重算统计。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

old = "| H-08 | 密钥保管 | ❌ | token 明文在 `nexus.token` |"
new = (
    "| H-08 | 密钥保管 | ⚠️ | token 可**轮换**（`POST /api/token/rotate` 或说「换令牌」，"
    "旧令牌立刻 401，实测通过）、比较用**常数时间**、写盘后 `chmod 600`、"
    "支持 `NEXUS_TOKEN` / `NEXUS_TOKEN_FILE` 覆盖；**缺口：磁盘上仍是明文**（未加密） |"
)
assert old in src, "H-08 行没匹配"
src = src.replace(old, new)

rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in rows)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(rows)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(rows), c["✅"], c["⚠️"], c["❌"])
