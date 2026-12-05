# -*- coding: utf-8 -*-
"""记住的回复要显示抹除后的内容：别在会话里把秘密复述一遍。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

old = """        return match app.mem.append("global", line) {
            Ok(_) => (format!("记住了：{line}"), None),
            Err(e) => (format!("记不进去：{e}"), None),
        };"""

new = """        // 回复里也要用抹除后的内容：记忆落盘时脱敏了，会话里却把原样复述一遍，
        // 等于把秘密从文件搬到了聊天记录里。
        let (safe, redacted) = nexus_memory::scrub(line);
        return match app.mem.append("global", line) {
            Ok(_) => (
                if redacted {
                    format!("记住了：{safe}\\n（里面像密钥的部分已经抹掉了）")
                } else {
                    format!("记住了：{safe}")
                },
                None,
            ),
            Err(e) => (format!("记不进去：{e}"), None),
        };"""

assert old in src, "记住分支没匹配"
src = src.replace(old, new, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
