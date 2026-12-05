# -*- coding: utf-8 -*-
"""D-05 备注补充：hub 重启 + 节点补报能把状态改回 ok。"""

import re

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

old = (
    "**限制**：hub 重启时仍会把 `running` 标 `failed`（agent 还在跑，但结果没人接） |"
)
new = (
    "**hub 重启**：会把 `running` 先标 `failed` 并注明原因；等节点补报结果后"
    "**状态改回 `ok`** 并追加一行说明（真机验过：树莓派 12 秒任务跑到一半杀 hub → 重启 → "
    "最终 `ok`，线程里依次出现「hub 重启时状态为 running…」「agent 重启过，已接上…」"
    "「done-late」「节点重启后补报了结果」） |"
)
assert old in src, "D-05 备注没匹配"
src = src.replace(old, new, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
