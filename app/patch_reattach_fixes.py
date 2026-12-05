# -*- coding: utf-8 -*-
"""修两个真 bug：
1) 每次重连都 reattach 同一个任务 → 重复通知、重复任务；
2) 孤儿进程变成僵尸时 /proc/<pid> 还在 → 以为任务还在跑。
"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) 僵尸感知
old = '''    } else {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
}'''
new = '''    } else {
        // 僵尸进程在 /proc 里还在，但已经没有意义了：读 stat 的第二列看状态
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        // 格式：pid (comm) state ...；comm 可能带空格，所以从右括号之后取
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            return true;
        };
        !rest.trim_start().starts_with('Z')
    }
}'''
assert old in src, "pid_alive 没匹配"
src = src.replace(old, new, 1)

# 2) 每个进程只接一次
old2 = '''async fn reattach(tx: mpsc::UnboundedSender<String>) {
    for (cid, j) in load_journals() {'''
new2 = '''async fn reattach(tx: mpsc::UnboundedSender<String>) {
    // 每次连上都会调用；同一个任务只接一次，否则重复通知、重复结果
    static DONE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    let seen = DONE.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));

    for (cid, j) in load_journals() {
        {
            let mut s = seen.lock().expect("seen");
            if !s.insert(cid.clone()) {
                continue;
            }
        }'''
assert old2 in src, "reattach 头没匹配"
src = src.replace(old2, new2, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
