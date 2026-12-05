# -*- coding: utf-8 -*-
"""更新验收清单：树莓派 12 MB 分片 + Tailscale 直连已验证。"""

import re
from collections import Counter

path = "docs/验收清单.md"
src = open(path, encoding="utf-8").read()

old_rows = [
    (
        "| D-02 | 跨设备委派 | ✅ | 能力表达式选节点；**也支持直接点名** `node:<id>`（`在 annst-pi 上跑 ...`）。真机回归 v1.1.0：树莓派 `uname -m` → `aarch64`、推 19B 文件后 `cat` 读回、拉回设备树 31B |",
        "| D-02 | 跨设备委派 | ✅ | 能力表达式选节点；**也支持直接点名** `node:<id>`（`在 annst-pi 上跑 ...`）。"
        "跨网络：Windows hub 绑 tailnet，树莓派直连 `100.110.180.57:9500`（8~9ms），"
        "`tags=rpi,arm` 注册成功；`uname -m` → `aarch64` |",
    ),
    (
        "| D-04 | 文件传输 | ⚠️ | 推/拉、SHA-256 校验、**分片上传接口 `/api/files/chunk`**（256 KiB/片，不受 8 MB 请求体限制）、**断点续传已验证**（传 10 片断开，重跑时前 10 片返回 `duplicate` 跳过，续到 48 片完成，12 MB 文件哈希一致）；续传状态绑定整文件哈希，换文件会自动重来。**缺口：数据仍经 hub 中转**，没做端到端直传 |",
        "| D-04 | 文件传输 | ⚠️ | 推/拉、SHA-256 校验、分片接口（256 KiB/片）、断点续传（重复片跳过）。"
        "**树莓派真机 12 MB 验证**：48 片经 tailnet 传到树莓派，拉回 12582912 字节，哈希与本地一致。"
        "续传状态绑整文件哈希，换文件自动重来。**缺口：数据仍经 hub 中转**，没做端到端直传 |",
    ),
]

for old, new in old_rows:
    assert old in src, "没匹配: " + old[:40]
    src = src.replace(old, new, 1)

rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", src, re.M)
c = Counter(r[1] for r in rows)
line = f"统计：**✅ {c['✅']} / ⚠️ {c['⚠️']} / ❌ {c['❌']}**（共 {len(rows)} 条 P0）"
src = re.sub(r"统计：\*\*.*?\*\*（共 \d+ 条 P0）", line, src)
open(path, "w", encoding="utf-8", newline="").write(src)
print(len(rows), c["✅"], c["⚠️"], c["❌"])
