# -*- coding: utf-8 -*-
"""E-01 转 ✅：窗口枚举改成 Rust 直调 Win32，绕开 Add-Type。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

old_row = (
    "| E-01 | 截屏与窗口 | ⚠️ | 截图 ✅（1707×1067 真图）；窗口枚举用裸 Win32 "
    "`EnumWindows`+`GetWindowTextW`。**受限令牌下只能看到 22 个进程、0 个窗口**——"
    "现在枚举为空时会自动打印诊断：`session=1 interactive=True user=dongy` + "
    "「无法访问用户桌面（服务账号或受限令牌）」。属环境限制；安装包把 agent 放进登录会话，那种情况下正常 |"
)
new_row = (
    "| E-01 | 截屏与窗口 | ✅ | 截图（1707×1067 真图）；**窗口枚举改为 Rust 直接调 Win32**"
    "（`EnumWindows`+`GetWindowTextW`+`GetClassNameW`+`GetWindowThreadProcessId`）。"
    "早先的「看不到窗口」是**误判**：真正的根因是 PowerShell 的 `Add-Type` 在受限令牌下编译 C# 失败，"
    "脚本根本没跑到枚举那步。去掉这层依赖后，agent 实测列出 **17 个可见窗口**（含标题与 PID） |"
)
assert old_row in src, "E-01 行没匹配"
src = src.replace(old_row, new_row, 1)

counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(counted), c["✅"], c["⚠️"], c["❌"])
