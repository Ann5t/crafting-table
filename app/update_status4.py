# -*- coding: utf-8 -*-
"""D-04 状态更新：分片 + 续传语义。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

old = (
    "| D-04 | 文件传输 | ⚠️ | 推/拉可用；**带 SHA-256 校验**（推时节点校验、拉时 hub 校验，"
    "不一致直接判失败并丢弃数据）。真机验证：23B 文件往返，哈希 `b33aee6f…` 完全一致。"
    "**仍无断点续传**，单次 8 MB |"
)
new = (
    "| D-04 | 文件传输 | ⚠️ | 推/拉可用，**带 SHA-256 校验**；**大文件分片**（256 KiB/片，"
    "节点按 seq 追加到 `.part`，重复片自动跳过 = 断了重传能接着走，整文件校验通过才改名）。"
    "实测 600 KB：本地节点往返 614400 字节、哈希完全一致。**缺口：HTTP 请求体仍限 8 MB**，"
    "走 API 传更大的文件需要分块上传接口 |"
)
assert old in src, "D-04 行没匹配"
src = src.replace(old, new)

rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in rows)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(rows)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(rows), c["✅"], c["⚠️"], c["❌"])
