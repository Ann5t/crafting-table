# -*- coding: utf-8 -*-
"""按用户决定：单人自用，不做账号体系；把这几条标注清楚。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

edits = [
    (
        "| H-01 | 账号与双因素 | ❌ | 单 token，无账号体系、无 TOTP |",
        "| H-01 | 账号与双因素 | ❌ | 单 token，无账号体系、无 TOTP。"
        "**用户已明确：就一个人用，不做**（需要时再说） |",
    ),
    (
        "| H-02 | 设备证书 | ❌ | 配对码入网，但无证书签发/吊销 |",
        "| H-02 | 设备证书 | ❌ | 配对码入网，但无证书签发/吊销。"
        "**同样按单人自用决定不做**；设备准入靠一次性配对码 + 下线封禁 |",
    ),
]

for old, new in edits:
    assert old in src, "没匹配: " + old[:30]
    src = src.replace(old, new, 1)

rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in rows)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(rows)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(rows), c["✅"], c["⚠️"], c["❌"])
