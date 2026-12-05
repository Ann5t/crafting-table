# -*- coding: utf-8 -*-
"""把版本号从 1.1.0 统一升到 1.1.1。"""

import re

edits = [
    ("nexus-rs/Cargo.toml", 'version = "1.1.0"', 'version = "1.1.1"'),
    ("app/installer.iss", '#define MyAppVersion "1.1.0"', '#define MyAppVersion "1.1.1"'),
    (".github/workflows/build.yml", "VER=1.1.0", "VER=1.1.1"),
    ("android/app/build.gradle.kts", 'versionName = "1.1.0"', 'versionName = "1.1.1"'),
    ("android/app/build.gradle.kts", "versionCode = 6", "versionCode = 7"),
    (".github/workflows/android.yml", "nexus-1.1.0.apk", "nexus-1.1.1.apk"),
    ("README.md", "nexus-setup-1.1.0.exe", "nexus-setup-1.1.1.exe"),
    ("README.md", "nexus-hub_1.1.0_amd64.deb", "nexus-hub_1.1.1_amd64.deb"),
    ("README.md", "nexus-agent_1.1.0_arm64.deb", "nexus-agent_1.1.1_arm64.deb"),
    ("README.md", "nexus-1.1.0.apk", "nexus-1.1.1.apk"),
]

for path, old, new in edits:
    s = open(path, encoding="utf-8").read()
    if old in s:
        open(path, "w", encoding="utf-8", newline="").write(s.replace(old, new))
        print("ok", path)
    else:
        print("skip", path, old)
