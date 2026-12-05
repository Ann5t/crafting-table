# -*- coding: utf-8 -*-
"""核对 docs/API.md 是否覆盖了路由表里的每个接口（用脚本来比对，不靠眼看）。"""

import re
import sys

src = open("nexus-rs/crates/nexusd/src/main.rs", encoding="utf-8").read()
start = src.index("let router = Router::new()")
end = src.index(".with_state(app.clone())")
router = src[start:end]

routes = set(re.findall(r'\.route\(\s*"([^"]+)"', router))
api_routes = sorted(r for r in routes if r.startswith("/api"))

doc = open("docs/API.md", encoding="utf-8").read()
doc_routes = {r.split("?")[0] for r in re.findall(r"`(/[^`]+)`", doc)}

missing = [r for r in api_routes if r not in doc_routes]
extra = [r for r in sorted(doc_routes) if r.startswith("/api") and r not in routes]

print(f"代码里 /api 路由：{len(api_routes)} 条")
print(f"文档里出现并匹配：{len(api_routes) - len(missing)} 条")
if missing:
    print("文档漏掉：")
    for r in missing:
        print("  -", r)
if extra:
    print("文档写了但代码里没有：")
    for r in extra:
        print("  -", r)

if missing or extra:
    sys.exit(1)
print("一致。")
