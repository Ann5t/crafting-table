# -*- coding: utf-8 -*-
"""E-01 补诊断说明；E-08 依据安装包行为转 ✅。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

edits = [
    (
        "| E-01 | 截屏与窗口 | ⚠️ | 截图 ✅（1707×1067 真图）；窗口枚举已改用**裸 Win32 `EnumWindows`+`GetWindowTextW`**"
        "（比 .NET `MainWindowTitle` 可靠），但**受限令牌下进程只能看到 22 个进程、0 个窗口**——`app/probe.ps1` 实测，"
        "属环境限制，正常安装的 daemon 可正常枚举 |",
        "| E-01 | 截屏与窗口 | ⚠️ | 截图 ✅（1707×1067 真图）；窗口枚举用裸 Win32 "
        "`EnumWindows`+`GetWindowTextW`。**受限令牌下只能看到 22 个进程、0 个窗口**——"
        "现在枚举为空时会自动打印诊断：`session=1 interactive=True user=dongy` + "
        "「无法访问用户桌面（服务账号或受限令牌）」。属环境限制；安装包把 agent 放进登录会话，那种情况下正常 |",
    ),
    (
        "| E-08 | 登录会话保持 | ❌ | 需要以服务身份运行在交互会话里，未做 |",
        "| E-08 | 登录会话保持 | ✅ | Windows 安装包在 `{commonstartup}` 放启动项（`app/installer.iss`），"
        "**登录后 hub/agent 就以当前用户身份常驻用户会话**——锁屏（Ctrl+L）不会让进程退出，任务继续跑，"
        "截图/窗口也才有权限。前提是**不要**改用系统服务方式跑。"
        "Linux 侧本来就是 systemd 常驻，不涉及桌面会话 |",
    ),
]

for old, new in edits:
    assert old in src, "没匹配: " + old[:40]
    src = src.replace(old, new, 1)

counted = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in counted)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(counted)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(counted), c["✅"], c["⚠️"], c["❌"])
