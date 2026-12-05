# -*- coding: utf-8 -*-
"""验收清单第 58 轮核对：修掉过时的版本号与计数，补上验证证据。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

pairs = [
    (
        "| C-01 | 一键安装 | ✅ | `nexus-setup-0.5.1.exe` / `nexus-*.deb`(amd64+arm64) / APK，CI 自动产出 |",
        "| C-01 | 一键安装 | ✅ | `nexus-setup-1.1.1.exe` / `nexus-{hub,agent}_1.1.1_{amd64,arm64}.deb` / "
        "`nexus-1.1.1.apk`，GitHub Actions 自动产出（8 个资产，`e2e` 工作流同时在干净容器里验主路径） |",
    ),
    (
        "| B-04 | 记忆增删改查 | ✅ | API + 记忆面板（新建/保存/删除/搜索）；测试 `nexus-memory` 5 条 |",
        "| B-04 | 记忆增删改查 | ✅ | API + 记忆面板（新建/保存/删除/搜索）；`nexus-memory` 10 条测试；"
        "`app/audit_api.py` 的 `B-01/B-02`、`B-04` 两项实测通过 |",
    ),
    (
        "| B-08 | 记忆黑名单 | ✅ | `nexus-memory::scrub`：密码/私钥/AK 命中即脱敏，写入前过滤（测试 4 条） |",
        "| B-08 | 记忆黑名单 | ✅ | `nexus-memory::scrub`：密码/私钥/AK 命中即脱敏，写入前过滤（4 条测试）；"
        "**回复里也用抹除后的文本**（v1.1.1 修的：原来落盘脱敏了、聊天里却原样复述） |",
    ),
    (
        "| E-06 | 可复现脚本 | ✅ | `GET /api/jobs/{id}/script` 出 .ps1/.sh（含任务号、设备、时间、原始命令）；任务详情里有「下载脚本」 |",
        "| E-06 | 可复现脚本 | ✅ | `GET /api/jobs/{id}/script` 出 .ps1/.sh（含任务号、设备、时间、原始命令）；"
        "`nexus-script` 5 条测试（shebang、strict mode、命令原样保留）；任务详情里有「下载脚本」 |",
    ),
    (
        "| A-02 | 跨设备续聊 | ✅ | 会话存在 hub（`app.thread` + redb），手机与桌面看到同一段历史（真机截图 `app/phone-shot.png`） |",
        "| A-02 | 跨设备续聊 | ✅ | 会话存在 hub（`app.thread` + redb，每条带单调 `seq`），手机与桌面看到同一段历史；"
        "`app/audit_api.py` 的 `A-02` 项实测通过 |",
    ),
]

for old, new in pairs:
    assert old in src, "没匹配: " + old[:40]
    src = src.replace(old, new, 1)

rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in rows)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(rows)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(rows), c["✅"], c["⚠️"], c["❌"])
