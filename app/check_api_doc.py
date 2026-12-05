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

# 顺带核对 docs/协议.md 是否覆盖代码里出现的消息类型
import pathlib

types = set()
for f in pathlib.Path("nexus-rs/crates").rglob("*.rs"):
    if "target" in f.parts:
        continue
    text = f.read_text(encoding="utf-8", errors="replace")
    types |= set(re.findall(r'Envelope::new\(\s*"([a-z][a-z0-9._]+)"', text))
    types |= set(re.findall(r'"type"\s*:\s*"([a-z][a-z0-9._]+)"', text))

proto_text = pathlib.Path("docs/协议.md").read_text(encoding="utf-8")
missing_types = sorted(t for t in types if t not in proto_text)
print(f"消息类型：{len(types)} 种，协议文档缺 {len(missing_types)} 种")
if missing_types:
    print("  -", missing_types)
    sys.exit(1)
