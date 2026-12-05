# -*- coding: utf-8 -*-
"""把 list_windows 的 Linux 分支整体裹进 cfg(not(windows))，避免 Windows 下引用未定义的 command。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

start_marker = '    #[cfg(not(windows))]\n    let mut command = {'
start = src.index(start_marker)
body_start = src.index("    command.stdout(std::process::Stdio::piped());", start)

# 函数结尾：从 body_start 找到对应的 "\n}\n" 之后
tail = src.index("\n}\n", body_start)
end = tail + 3  # 包含 "\n}\n"

segment = src[start:end]
# 去掉原来的 cfg 属性，整体包一层块
inner = segment.replace(start_marker, "", 1)
# 缩进不需要改；只要包进块里
wrapped = '    #[cfg(not(windows))]\n    {\n' + inner + "    }\n"

src = src[:start] + wrapped + src[end:]
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
