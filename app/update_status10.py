# -*- coding: utf-8 -*-
"""D-05 转 ✅：agent 重启后能接上还在跑的任务。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

rows = re.findall(r"^\| (D-05) \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|", src, re.M)
assert rows, "D-05 没找到"

new_row = (
    "| D-05 | 后台长任务 | ✅ | 任务输出直接写 `artifacts/jobs/<id>.log`，命令尾部打 `__NEXUS_EXIT:<code>`；"
    "**agent 重启后会接着读日志、等进程结束、补报结果**（`reattach`，按 offset 续读不重复）。"
    "真机验证：12 秒任务跑到一半杀 agent → 重启 → 任务 `ok`，线程里能看到"
    "「（agent 重启过，已接上还在跑的进程 pid=…）」+ 剩余输出。"
    "**限制**：hub 重启时仍会把 `running` 标 `failed`（agent 还在跑，但结果没人接） |"
)
src = re.sub(r"^\| D-05 \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|$", new_row, src, count=1, flags=re.M)

counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(counted), c["✅"], c["⚠️"], c["❌"])
