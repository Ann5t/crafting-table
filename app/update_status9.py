# -*- coding: utf-8 -*-
"""B-05 转 ✅：多 hub 对等同步。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

rows = re.findall(r"^\| (B-05) \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|", src, re.M)
assert rows, "B-05 没找到"

new_row = (
    "| B-05 | 云端真相源 | ✅ | **多 hub 对等同步**：`NEXUS_PEERS=\"http://对端:端口|token\"`，"
    "每 30 秒（`NEXUS_SYNC_SECS` 可调）拉一次 `/api/sync/snapshot`，"
    "记忆按 **更新时间较新者胜** 合并、设备台账做镜像；`POST /api/sync/now` 可手动触发。"
    "实测两台 hub：A 写 `project:sync` 记忆 → B 同步后可读且 scope 保留，镜像里能看到 A 的设备。"
    "**语义**：最终一致、LWW，不做冲突合并；任务记录不复制 |"
)
src = re.sub(r"^\| B-05 \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|$", new_row, src, count=1, flags=re.M)

counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(counted), c["✅"], c["⚠️"], c["❌"])
