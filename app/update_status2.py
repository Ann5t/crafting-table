# -*- coding: utf-8 -*-
"""更新 H-06 / G-05 的状态，并重算统计行。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

edits = [
    (
        "| H-06 | 审计日志 | ⚠️ | JSONL 追加 + `/api/audit` + 界面列表 + **`?format=jsonl` 直接下载**；缺口是**没有哈希链防篡改** |",
        "| H-06 | 审计日志 | ✅ | JSONL 追加 + `/api/audit` + 界面列表 + `?format=jsonl` 下载；**每条带 `prev` 哈希串成链**（`Log::verify()`，篡改中间一条立刻验出来）。实测导出里能看到链：`prev:\"704b39bd…\"` |",
    ),
    (
        "| G-05 | 反馈调权 | ❌ | 没有「有用/没用」反馈 |",
        "| G-05 | 反馈调权 | ✅ | 提醒上「有用 / 别推了」两个按钮；说「别推了」的标题（前缀匹配）以后不再推，落盘 `muted.txt`，动作进审计。实测：静音「任务失败」后再失败一次，提醒数保持 1 |",
    ),
]

for old, new in edits:
    assert old in src, old[:40]
    src = src.replace(old, new)

rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in rows)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(rows)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(rows), c["✅"], c["⚠️"], c["❌"])
