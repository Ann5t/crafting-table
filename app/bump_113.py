# -*- coding: utf-8 -*-
"""版本号统一升到 1.1.3。"""

import re

edits = [
    ("nexus-rs/Cargo.toml", 'version = "1.1.2"', 'version = "1.1.3"'),
    ("app/installer.iss", '#define MyAppVersion "1.1.2"', '#define MyAppVersion "1.1.3"'),
    (".github/workflows/build.yml", "VER=1.1.2", "VER=1.1.3"),
    ("android/app/build.gradle.kts", 'versionName = "1.1.2"', 'versionName = "1.1.3"'),
    ("android/app/build.gradle.kts", "versionCode = 8", "versionCode = 9"),
    (".github/workflows/android.yml", "nexus-1.1.2.apk", "nexus-1.1.3.apk"),
    ("desktop/Cargo.toml", 'version = "1.1.3"', 'version = "1.1.3"'),
    ("desktop/tauri.conf.json", '"version": "1.1.3"', '"version": "1.1.3"'),
    ("README.md", "nexus-setup-1.1.2.exe", "nexus-setup-1.1.3.exe"),
    ("README.md", "nexus-hub_1.1.2_amd64.deb", "nexus-hub_1.1.3_amd64.deb"),
    ("README.md", "nexus-agent_1.1.2_arm64.deb", "nexus-agent_1.1.3_arm64.deb"),
    ("README.md", "nexus-1.1.2.apk", "nexus-1.1.3.apk"),
]

for path, old, new in edits:
    s = open(path, encoding="utf-8").read()
    if old in s and old != new:
        open(path, "w", encoding="utf-8", newline="").write(s.replace(old, new))
        print("ok", path)
    else:
        print("skip", path, old[:40])

# README 里补一句桌面壳
s = open("README.md", encoding="utf-8").read()
if "Nexus_1.1.3_x64-setup.exe" not in s:
    s = s.replace(
        "| `nexus-1.1.3.apk` |",
        "| `Nexus_1.1.3_x64-setup.exe` | Windows 桌面壳（Tauri，窗口里就是 hub 的界面） | 双击安装 |\n| `nexus-1.1.3.apk` |",
    )
    open("README.md", "w", encoding="utf-8", newline="").write(s)
    print("ok README desktop row")
