# -*- coding: utf-8 -*-
"""G-05 反馈调权：把「别推了」的标题存下来，push_notice 里过滤掉。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

# 1) App 字段
old = "    backlog: Mutex<Backlog>,"
new = "    backlog: Mutex<Backlog>,\n    /// 用户说过「别推了」的标题（持久化到 muted.txt）\n    muted: Mutex<Vec<String>>,"
assert old in src
src = src.replace(old, new)

# 2) 初始化：从文件读
old = "        backlog: Mutex::new(Backlog::new(50)),"
new = """        backlog: Mutex::new(Backlog::new(50)),
        muted: Mutex::new(load_muted()),"""
assert old in src
src = src.replace(old, new)

# 3) push_notice 里过滤
old = """    fn push_notice(&self, n: Notice, key: &str) {
        let send = {"""
new = """    fn push_notice(&self, n: Notice, key: &str) {
        // 用户说过别推的，直接不发
        if let Ok(m) = self.muted.lock()
            && nexus_notify::is_muted(&n.title, &m)
        {
            return;
        }
        let send = {"""
assert old in src
src = src.replace(old, new)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
