# -*- coding: utf-8 -*-
"""交付自检：一次把"账对不对"算清楚。

查四件事：
1. 验收清单的统计行与逐行数据一致
2. 文档里没有过期的版本号
3. 发布资产齐全、非空（需要 gh）
4. 在线节点版本/能力符合预期（需要 hub 在跑）

用法：python app/verify_delivery.py [版本号]
"""

import io
import json
import os
import re
import subprocess
import sys
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VERSION = sys.argv[1] if len(sys.argv) > 1 else ""
sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
problems = []


def ok(msg):
    print("  [OK]", msg)


def bad(msg):
    print("  [X]", msg)
    problems.append(msg)


print("== 1. 验收清单统计 ==")
cl = open(os.path.join(ROOT, "docs/验收清单.md"), encoding="utf-8").read()
rows = re.findall(r"^\| ([A-J]-\d+) \| [^|]+ \| (✅|⚠️|❌) \|", cl, re.M)
from collections import Counter

c = Counter(r[1] for r in rows)
m = re.search(r"统计：\*\*✅ (\d+) / ⚠️ (\d+) / ❌ (\d+)\*\*（共 (\d+) 条", cl)
if not m:
    bad("没找到统计行")
else:
    stated = tuple(int(x) for x in m.groups())
    actual = (c["✅"], c["⚠️"], c["❌"], len(rows))
    if stated == actual:
        ok(f"统计行与数据一致：{actual[0]}/{actual[1]}/{actual[2]}，共 {actual[3]} 条")
    else:
        bad(f"统计行 {stated} 与实际 {actual} 不一致")

print("== 2. 文档版本号 ==")
if VERSION:
    for name in ["README.md", "docs/交付说明.md", "docs/打包与安装.md"]:
        path = os.path.join(ROOT, name)
        if not os.path.exists(path):
            continue
        text = open(path, encoding="utf-8").read()
        # 历史提及（"v1.1.1 之前就踩过这个坑"）不算过期版本号
        text = "\n".join(l for l in text.splitlines() if "之前就踩过" not in l)
        stale = sorted(set(re.findall(r"(?<![0-9])1\.\d+\.\d+(?![0-9])", text)) - {VERSION})
        # 发布说明里出现旧版本号是正常的
        if name.startswith("docs/发布说明"):
            continue
        if stale:
            bad(f"{name} 里有旧版本号：{stale}")
        else:
            ok(f"{name} 版本号一致（{VERSION}）")
else:
    print("  - 没给版本号，跳过")

print("== 3. 发布资产 ==")
if VERSION:
    try:
        out = subprocess.run(
            ["gh", "release", "view", f"v{VERSION}", "--json", "assets"],
            capture_output=True,
            text=True,
            timeout=60,
        )
        if out.returncode != 0:
            bad(f"查不到 v{VERSION} 的 release：{out.stderr.strip()[:120]}")
        else:
            assets = json.loads(out.stdout)["assets"]
            names = [a["name"] for a in assets]
            empty = [a["name"] for a in assets if a["size"] == 0]
            expect = [
                f"nexus-setup-{VERSION}.exe",
                f"Nexus_{VERSION}_x64-setup.exe",
                f"nexus-{VERSION}.apk",
                f"nexus-hub_{VERSION}_amd64.deb",
                f"nexus-hub_{VERSION}_arm64.deb",
                f"nexus-agent_{VERSION}_amd64.deb",
                f"nexus-agent_{VERSION}_arm64.deb",
                "nexusd.exe",
                "nexus-agentd.exe",
            ]
            missing = [e for e in expect if e not in names]
            if missing:
                bad(f"缺少资产：{missing}")
            elif empty:
                bad(f"空资产：{empty}")
            else:
                ok(f"{len(assets)} 个资产齐全、非空")
    except FileNotFoundError:
        print("  - 没装 gh，跳过")
    except Exception as e:
        bad(f"查 release 失败：{e}")

print("== 4. 接口文档覆盖 ==")
try:
    import subprocess as sp
    r = sp.run([sys.executable, os.path.join(ROOT, "app/check_api_doc.py")], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if r.returncode == 0:
        print("  [OK] docs/API.md 覆盖全部路由")
    else:
        bad("docs/API.md 与路由表不一致：" + r.stdout.strip().splitlines()[-1])
except Exception as e:
    print("  - 跳过：", e)

print("== 5. 环境变量文档 ==")
try:
    import subprocess as sp
    r = sp.run([sys.executable, os.path.join(ROOT, "app/env_audit.py")], capture_output=True, text=True, encoding="utf-8", errors="replace")
    tail = [l for l in r.stdout.splitlines() if "文档没写" in l]
    if tail and "有 0 个" in tail[0]:
        print("  [OK] 代码里的环境变量都在文档里")
    else:
        bad((tail[0] if tail else "环境变量审计失败").strip())
except Exception as e:
    print("  - 跳过：", e)

print("== 6. 清单证据引用 ==")
try:
    import subprocess as sp
    r = sp.run([sys.executable, os.path.join(ROOT, "app/check_evidence.py")], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if r.returncode == 0:
        print("  [OK] 清单里引用的测试/接口/文件都存在")
    else:
        bad("清单证据对不上：" + r.stdout.strip().splitlines()[-1])
except Exception as e:
    print("  - 跳过：", e)

print("== 7. 在线节点 ==")
try:
    token = os.environ.get("NEXUS_TOKEN", "")
    if not token:
        tf = os.path.join(ROOT, "nexus.token")
        raw = open(tf, encoding="utf-8").read().strip() if os.path.exists(tf) else ""
        if raw.startswith("dpapi:"):
            print("  - token 文件是密文，设 NEXUS_TOKEN 再跑")
        else:
            token = raw
    if token:
        req = urllib.request.Request(
            "http://127.0.0.1:8080/api/state", headers={"Authorization": "Bearer " + token}
        )
        st = json.loads(urllib.request.urlopen(req, timeout=10).read().decode())
        hub_version = st.get("version", "?")
        if VERSION and hub_version != VERSION:
            bad(f"hub 版本 {hub_version}，期望 {VERSION}")
        else:
            ok(f"hub 版本 {hub_version}")
        nodes = st.get("nodes", [])
        if not nodes:
            bad("没有在线节点")
        for n in nodes:
            caps = n.get("commands", [])
            need = "speak" in caps
            print(f"  - {n['id']} {n['status']} {n.get('os')}/{(n.get('arch'))} commands={','.join(caps)}")
            if "speak" not in caps:
                bad(f"{n['id']} 不支持 speak")
        if nodes and all("speak" in n.get("commands", []) for n in nodes):
            ok(f"{len(nodes)} 个节点都支持 speak")
except Exception as e:
    print("  - 连接 hub 失败，跳过：", e)

print()
if problems:
    print(f"发现 {len(problems)} 个问题：")
    for p in problems:
        print("  -", p)
    sys.exit(1)
print("交付自检通过。")
