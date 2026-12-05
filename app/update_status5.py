# -*- coding: utf-8 -*-
"""D-04：分块上传接口 + 续传已验证。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

rows = re.findall(r"^\| (D-04) \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|", src, re.M)
assert rows, "D-04 行没找到"

new_row = (
    "| D-04 | 文件传输 | ⚠️ | 推/拉、SHA-256 校验、**分片上传接口 `/api/files/chunk`**（256 KiB/片，"
    "不受 8 MB 请求体限制）、**断点续传已验证**（传 10 片断开，重跑时前 10 片返回 `duplicate` 跳过，"
    "续到 48 片完成，12 MB 文件哈希一致）；续传状态绑定整文件哈希，换文件会自动重来。"
    "**缺口：数据仍经 hub 中转**，没做端到端直传 |"
)

src = re.sub(r"^\| D-04 \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|$", new_row, src, count=1, flags=re.M)

counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(counted), c["✅"], c["⚠️"], c["❌"])
