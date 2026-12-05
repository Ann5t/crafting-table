# -*- coding: utf-8 -*-
"""把 scope 接进记忆编辑器的剩余两处（用脚本改，避免 PowerShell 转义地狱）。"""

path = r"web\app.js"
src = open(path, encoding="utf-8").read()

old_new = [
    (
        "  memCurrent = null;\n  $('#mem-title').value = '';\n  $('#mem-body').value = '';",
        "  memCurrent = null;\n  $('#mem-title').value = '';\n  $('#mem-scope').value = 'global';\n  $('#mem-body').value = '';",
    ),
    (
        "    body: JSON.stringify({ title, scope: 'global', body }),",
        "    body: JSON.stringify({ title, scope: ($('#mem-scope').value || 'global').trim(), body }),",
    ),
]

changed = 0
for old, new in old_new:
    if old in src:
        src = src.replace(old, new)
        changed += 1
    else:
        print("未匹配:", old.splitlines()[0])

open(path, "w", encoding="utf-8", newline="").write(src)
print("替换了", changed, "处")
