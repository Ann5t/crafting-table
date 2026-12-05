# -*- coding: utf-8 -*-
"""1.1.5：升版本号。"""

edits = [
    ("nexus-rs/Cargo.toml", 'version = "1.1.4"', 'version = "1.1.5"'),
    ("app/installer.iss", '#define MyAppVersion "1.1.4"', '#define MyAppVersion "1.1.5"'),
    (".github/workflows/build.yml", "VER=1.1.4", "VER=1.1.5"),
    ("android/app/build.gradle.kts", 'versionName = "1.1.4"', 'versionName = "1.1.5"'),
    ("android/app/build.gradle.kts", "versionCode = 10", "versionCode = 11"),
    (".github/workflows/android.yml", "nexus-1.1.4.apk", "nexus-1.1.5.apk"),
    ("desktop/Cargo.toml", 'version = "1.1.4"', 'version = "1.1.5"'),
    ("desktop/tauri.conf.json", '"version": "1.1.4"', '"version": "1.1.5"'),
    ("README.md", "nexus-setup-1.1.4.exe", "nexus-setup-1.1.5.exe"),
    ("README.md", "nexus-hub_1.1.4_amd64.deb", "nexus-hub_1.1.5_amd64.deb"),
    ("README.md", "nexus-agent_1.1.4_arm64.deb", "nexus-agent_1.1.5_arm64.deb"),
    ("README.md", "nexus-1.1.4.apk", "nexus-1.1.5.apk"),
    ("README.md", "Nexus_1.1.4_x64-setup.exe", "Nexus_1.1.5_x64-setup.exe"),
]

for path, old, new in edits:
    s = open(path, encoding="utf-8").read()
    if old in s:
        open(path, "w", encoding="utf-8", newline="").write(s.replace(old, new))
        print("ok", path)
    else:
        print("skip", path, old[:40])
