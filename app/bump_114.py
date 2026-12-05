# -*- coding: utf-8 -*-
"""1.1.4：升版本号 + 更新交付说明（窗口枚举不再是限制）。"""

edits = [
    ("nexus-rs/Cargo.toml", 'version = "1.1.3"', 'version = "1.1.4"'),
    ("app/installer.iss", '#define MyAppVersion "1.1.3"', '#define MyAppVersion "1.1.4"'),
    (".github/workflows/build.yml", "VER=1.1.3", "VER=1.1.4"),
    ("android/app/build.gradle.kts", 'versionName = "1.1.3"', 'versionName = "1.1.4"'),
    ("android/app/build.gradle.kts", "versionCode = 9", "versionCode = 10"),
    (".github/workflows/android.yml", "nexus-1.1.3.apk", "nexus-1.1.4.apk"),
    ("desktop/Cargo.toml", 'version = "1.1.3"', 'version = "1.1.4"'),
    ("desktop/tauri.conf.json", '"version": "1.1.3"', '"version": "1.1.4"'),
    ("README.md", "nexus-setup-1.1.3.exe", "nexus-setup-1.1.4.exe"),
    ("README.md", "nexus-hub_1.1.3_amd64.deb", "nexus-hub_1.1.4_amd64.deb"),
    ("README.md", "nexus-agent_1.1.3_arm64.deb", "nexus-agent_1.1.4_arm64.deb"),
    ("README.md", "nexus-1.1.3.apk", "nexus-1.1.4.apk"),
    ("README.md", "Nexus_1.1.3_x64-setup.exe", "Nexus_1.1.4_x64-setup.exe"),
]

for path, old, new in edits:
    s = open(path, encoding="utf-8").read()
    if old in s:
        open(path, "w", encoding="utf-8", newline="").write(s.replace(old, new))
        print("ok", path)
    else:
        print("skip", path, old[:40])

# 交付说明：删掉窗口枚举这条限制
p = "docs/交付说明.md"
s = open(p, encoding="utf-8").read()
old = (
    "| 窗口枚举 | 受限令牌下只能看到 22 个进程、0 个窗口（`app/probe.ps1` 可自查）。"
    "枚举代码是裸 Win32 `EnumWindows`，正常安装的 daemon 不受影响 |"
)
new = (
    "| 窗口枚举 | **已可用**：agent 直接用 Win32 `EnumWindows` 枚举，实测能列出 17 个可见窗口"
    "（标题、类名、PID）。以前的「看不到窗口」是因为借用 PowerShell 的 `Add-Type`，"
    "受限令牌下编译失败——不是权限问题 |"
)
if old in s:
    s = s.replace(old, new)
    open(p, "w", encoding="utf-8", newline="").write(s)
    print("ok 交付说明窗口枚举")
else:
    print("skip 交付说明（未找到原文，可能已改）")
