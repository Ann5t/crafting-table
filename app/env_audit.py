# -*- coding: utf-8 -*-
"""环境变量清单：代码里有哪些、默认值是什么、文档里有没有写。

用来防"文档说默认 20，代码里其实是 10"这类漂移。
"""

import pathlib
import re

ROOT = pathlib.Path(".")
code_files = [
    p for p in (ROOT / "nexus-rs" / "crates").rglob("*.rs") if "target" not in p.parts
]
env_re = re.compile(r'env::var(?:_os)?\(\s*"(NEXUS_[A-Z0-9_]+)"\s*\)')

vars = {}
for p in code_files:
    text = p.read_text(encoding="utf-8", errors="replace")
    for m in env_re.finditer(text):
        name = m.group(1)
        tail = text[m.end() : m.end() + 160]
        default = "?"
        dm = re.search(r"unwrap_or_else\(\s*\|?\|?\s*([^)]{3,40})\)", tail)
        if dm:
            default = dm.group(1).strip().replace('"', "")
        else:
            dm2 = re.search(r'unwrap_or\(\s*([^)]{1,40})\)', tail)
            if dm2:
                default = dm2.group(1).strip().replace('"', "")
        vars.setdefault(name, set()).add(default)

doc_text = ""
for p in list(ROOT.glob("*.md")) + list((ROOT / "docs").glob("*.md")):
    doc_text += p.read_text(encoding="utf-8", errors="replace")

print(f"{'变量':34} {'代码默认值':22} 文档")
print("-" * 78)
missing = []
for name in sorted(vars):
    defaults = "/".join(sorted(vars[name]))
    documented = "有" if name in doc_text else "**缺**"
    if name not in doc_text:
        missing.append(name)
    print(f"{name:34} {defaults[:20]:22} {documented}")

print()
print(f"代码里共 {len(vars)} 个环境变量，文档没写的有 {len(missing)} 个：")
for m in missing:
    print("  -", m)
