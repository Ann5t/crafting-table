# -*- coding: utf-8 -*-
"""交付说明补一句：Windows 上 nexus.token 是密文。"""

path = "docs/交付说明.md"
src = open(path, encoding="utf-8").read()

old = "**那串 token 就是全部权限。** 存在 `nexus.token`（权限 0600），泄露等于把整台机器交出去。怀疑泄露就说「换令牌」——旧令牌立刻失效。"
new = (
    "**那串 token 就是全部权限。** 泄露等于把整台机器交出去；怀疑泄露就说「换令牌」，旧令牌立刻失效。\n\n"
    "注意：**Windows 上 `nexus.token` 里存的是 DPAPI 密文**（以 `dpapi:` 开头），不是明文——"
    "别的脚本直接读文件拿不到令牌。要用的话从启动日志里复制，或者用 `NEXUS_TOKEN` 自己指定。\n"
    "Linux 上没有 DPAPI，仍是 `0600` 明文。"
)
assert old in src, "交付说明那行没匹配"
src = src.replace(old, new, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
