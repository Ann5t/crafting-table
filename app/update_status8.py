# -*- coding: utf-8 -*-
"""D-04 转 ✅：直传做完，数据不再经 hub 中转。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

rows = re.findall(r"^\| (D-04) \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|", src, re.M)
assert rows, "D-04 行没找到"

new_row = (
    "| D-04 | 文件传输 | ✅ | 推/拉 + SHA-256 校验 + 分片/断点续传；**点对点直传**"
    "（`POST /api/files/direct`：收方开临时端口，发方直连过去，**数据不经 hub 中转**）。"
    "真机验证：树莓派 → Windows 12 MB，直连 `100.110.180.57`，收方校验 "
    "`b2174948…` 与源文件一致；两个 TCP 往返测试盯着成功/坏哈希两条路径 |"
)
src = re.sub(r"^\| D-04 \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|$", new_row, src, count=1, flags=re.M)

counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(counted), c["✅"], c["⚠️"], c["❌"])
