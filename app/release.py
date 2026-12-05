# -*- coding: utf-8 -*-
"""改版本号：一处调用，全仓库同步。

用法：python app/release.py 1.1.6
"""

import re
import sys

FILES = {
    "nexus-rs/Cargo.toml": (r'version = "\d+\.\d+\.\d+"', 'version = "{v}"'),
    "app/installer.iss": (r'#define MyAppVersion "\d+\.\d+\.\d+"', '#define MyAppVersion "{v}"'),
    ".github/workflows/build.yml": (r"VER=\d+\.\d+\.\d+", "VER={v}"),
    "android/app/build.gradle.kts": (r'versionName = "\d+\.\d+\.\d+"', 'versionName = "{v}"'),
    "desktop/Cargo.toml": (r'version = "\d+\.\d+\.\d+"', 'version = "{v}"'),
    "desktop/tauri.conf.json": (r'"version": "\d+\.\d+\.\d+"', '"version": "{v}"'),
}

ANDROID_CODE = "android/app/build.gradle.kts"
README = "README.md"


def bump(v):
    for path, (pat, rep) in FILES.items():
        s = open(path, encoding="utf-8").read()
        new, n = re.subn(pat, rep.format(v=v), s, count=1)
        if n:
            open(path, "w", encoding="utf-8", newline="").write(new)
            print("ok", path)
        else:
            print("skip", path)

    # versionCode 递增
    s = open(ANDROID_CODE, encoding="utf-8").read()
    m = re.search(r"versionCode = (\d+)", s)
    if m:
        code = int(m.group(1)) + 1
        s = s.replace(m.group(0), f"versionCode = {code}")
        open(ANDROID_CODE, "w", encoding="utf-8", newline="").write(s)
        print("ok versionCode =", code)

    # CI 产物名
    wpath = ".github/workflows/android.yml"
    w = open(wpath, encoding="utf-8").read()
    new, n = re.subn(r"out/nexus-\d+\.\d+\.\d+\.apk", "out/nexus-%s.apk" % v, w)
    if n:
        open(wpath, "w", encoding="utf-8", newline="").write(new)
        print("ok android.yml")

    # 交付说明里的版本号（"之前就踩过"这类历史提及保留）
    dpath = "docs/交付说明.md"
    out = []
    for line in open(dpath, encoding="utf-8").read().splitlines():
        if "之前就踩过" in line:
            out.append(line)
        else:
            out.append(re.sub(r"(?<![0-9])1\\.\\d+\\.\\d+(?![0-9])", v, line))
    open(dpath, "w", encoding="utf-8", newline="").write("\n".join(out) + "\n")
    print("ok 交付说明")

    # README 里的文件名
    s = open(README, encoding="utf-8").read()
    # 只替换"版本上下文"里的三段数字：前面是 - _ v，后面是 - _ . 空白或反引号。
    # 用宽匹配会把 127.0.0.1 这种地址改成 1.1.8.1（真踩过）
    s = re.sub(r"(?<=[-_v])\d+\.\d+\.\d+(?=[-_.\s`])", v, s)
    open(README, "w", encoding="utf-8", newline="").write(s)
    print("ok README")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not re.fullmatch(r"\d+\.\d+\.\d+", sys.argv[1]):
        raise SystemExit("用法：python app/release.py <主.次.补丁>")
    bump(sys.argv[1])
