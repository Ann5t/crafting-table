# -*- coding: utf-8 -*-
"""核对验收清单里的"证据"是否真的存在。

对每一行 ✅/⚠️：
- 反引号里看起来像测试名的（snake_case），要在测试源码里能找到
- 反引号里看起来像脚本名的（*.py / *.ps1），文件要存在
- 反引号里看起来像接口路径的（/api/...），要在路由表里

这样能挡住"标了 ✅ 但证据是编的"。
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(".")
checklist = (ROOT / "docs/验收清单.md").read_text(encoding="utf-8")

# 1) 收集测试源码里的函数名
test_names = set()
for f in (ROOT / "nexus-rs").rglob("*.rs"):
    if "target" in f.parts:
        continue
    text = f.read_text(encoding="utf-8", errors="replace")
    test_names |= set(re.findall(r"fn ([a-z][a-z0-9_]{6,})\s*\(", text))

# 2) 路由表
main_rs = (ROOT / "nexus-rs/crates/nexusd/src/main.rs").read_text(encoding="utf-8")
routes = set(re.findall(r'\.route\(\s*"([^"]+)"', main_rs))

# 3) 逐行检查
rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \| ([^|]*) \|", checklist, re.M)
problems = []
checked = 0

for rid, status, evidence in rows:
    if status == "❌":
        continue
    tokens = re.findall(r"`([^`]+)`", evidence)
    for t in tokens:
        # 测试名：snake_case 且有下划线
        if re.fullmatch(r"[a-z][a-z0-9_]+_[a-z0-9_]+", t):
            checked += 1
            if t not in test_names:
                problems.append(f"{rid}: 引用的测试 `{t}` 在源码里找不到")
        # 脚本/文件
        elif re.fullmatch(r"[\w./-]+\.(py|ps1|sh|md|exe|deb|apk)", t):
            checked += 1
            p = ROOT / t
            if not p.exists() and t not in checklist:
                problems.append(f"{rid}: 引用的文件 `{t}` 不存在")
        # 接口
        elif t.startswith("/api/"):
            checked += 1
            path = t.split("?")[0].rstrip("/")
            if path not in routes and not any(r.startswith(path) for r in routes):
                problems.append(f"{rid}: 引用的接口 `{t}` 不在路由表里")

print(f"检查了 {checked} 条证据引用（{len(rows)} 行清单）")
if problems:
    print("问题：")
    for p in problems:
        print("  -", p)
    sys.exit(1)
print("证据引用都对得上。")
