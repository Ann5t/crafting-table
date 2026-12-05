# -*- coding: utf-8 -*-
"""H-08 转 ✅（Windows 上已加密；Linux 仍是 0600 明文，如实标注）。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

rows = re.findall(r"^\| (H-08) \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|", src, re.M)
assert rows, "H-08 没找到"

new_row = (
    "| H-08 | 密钥保管 | ✅ | 可**轮换**（旧令牌立刻 401）、比较**常数时间**、`chmod 600`、"
    "支持 `NEXUS_TOKEN`/`NEXUS_TOKEN_FILE`；**Windows 上用 DPAPI 加密落盘**"
    "（文件里是 `dpapi:…` 密文，密钥绑定当前用户，拷走也解不开；换了用户解不开就重新生成）。"
    "实测：落盘为密文、启动日志给明文、重启后令牌不变。"
    "**Linux 上仍是 0600 明文**（没有 DPAPI，接 keyring 需要额外依赖） |"
)
src = re.sub(r"^\| H-08 \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|$", new_row, src, count=1, flags=re.M)

counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(counted), c["✅"], c["⚠️"], c["❌"])
