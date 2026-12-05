# -*- coding: utf-8 -*-
"""文档：语音播报已做（输出），语音识别与 IM 仍未做。"""

import re
from collections import Counter

# 1) 验收清单 A-01
path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()
rows = re.findall(r"^\| (A-01) \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|", src, re.M)
assert rows, "A-01 没找到"
new_row = (
    "| A-01 | 多端入口 | ⚠️ | 网页 / APK / Windows 安装包 / **Tauri 桌面壳**；"
    "**语音播报已做**：说「说 你好」让节点念出来（Windows 用系统自带 SAPI，"
    "`NEXUS_SPEAK_ON_FAIL=1` 还能在任务失败时自动念）。"
    "**还没做**：语音识别（要模型或云 API）、IM 入口（要账号与回调） |"
)
src = re.sub(r"^\| A-01 \| [^|]+ \| (✅|⚠️|❌) \| [^|]* \|$", new_row, src, count=1, flags=re.M)
counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print("清单:", len(counted), c["✅"], c["⚠️"], c["❌"])

# 2) 交付说明
p2 = "docs/交付说明.md"
s2 = open(p2, encoding="utf-8").read()
old = "### 运维"
new = """### 语音播报
```
你：说 任务做完了
nexus：念了（J-245）。          ← 那台机器会用系统语音念出来
```
`NEXUS_SPEAK_ON_FAIL=1` 时，任务失败也会自动念一句。
Windows 用系统自带 SAPI（不用装东西）；Linux 需要 `espeak-ng`。

### 运维"""
if old in s2 and "语音播报" not in s2:
    s2 = s2.replace(old, new, 1)
    open(p2, "w", encoding="utf-8", newline="").write(s2)
    print("ok 交付说明")
else:
    print("skip 交付说明")
