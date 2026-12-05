# -*- coding: utf-8 -*-
"""把日志/记账接进 exec，并在每次连上时重连接上的任务。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) 命令尾部加退出码标记
old = """        let mut body = String::from("@echo off\\r\\n");
        body.push_str(&cmd);
        body.push_str("\\r\\n");"""
new = """        let mut body = String::from("@echo off\\r\\n");
        body.push_str(&cmd);
        // 退出码写进日志：agent 重启后接上时，子进程已经不是我们的了，
        // 只能靠这行标记还原结果。
        body.push_str("\\r\\necho __NEXUS_EXIT:%ERRORLEVEL%\\r\\n");"""
assert old in src, "windows 命令体没匹配"
src = src.replace(old, new, 1)

old = """        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(&cmd);
        c"""
new = """        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(format!("{cmd}; echo \\"__NEXUS_EXIT:$?\\""));
        c"""
assert old in src, "unix 命令没匹配"
src = src.replace(old, new, 1)

# 2) spawn 之后写记账
old = """    if let Some(pid) = child.id() {
        running.lock().expect("running").insert(cid.clone(), pid);
    }
"""
new = """    if let Some(pid) = child.id() {
        running.lock().expect("running").insert(cid.clone(), pid);
        save_journal(&cid, pid, &cmd, 0);
    }
"""
assert old in src
src = src.replace(old, new, 1)

# 3) 流式输出时同步写日志、更新 offset，并滤掉退出码标记
old = """    if let Some(out) = child.stdout.take() {
        let mut lines = BufReader::new(out).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
        }
    }
    if let Some(err) = child.stderr.take() {
        let mut lines = BufReader::new(err).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
        }
    }
"""
new = """    let mut written: u64 = 0;
    if let Some(out) = child.stdout.take() {
        let mut lines = BufReader::new(out).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            written = append_log(&cid, &l, written);
            if !l.trim_start().starts_with("__NEXUS_EXIT:") {
                let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
            }
        }
    }
    if let Some(err) = child.stderr.take() {
        let mut lines = BufReader::new(err).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            written = append_log(&cid, &l, written);
            if !l.trim_start().starts_with("__NEXUS_EXIT:") {
                let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
            }
        }
    }
"""
assert old in src
src = src.replace(old, new, 1)

# 4) 结束时清记账
old = """    let code = child.wait().await.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    running.lock().expect("running").remove(&cid);"""
new = """    let code = child.wait().await.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    running.lock().expect("running").remove(&cid);
    let _ = std::fs::remove_file(journal_path(&cid));"""
assert old in src
src = src.replace(old, new, 1)

# 5) 日志追加助手 + 每次连上都重连遗留任务
anchor = "async fn exec(\n    tx: mpsc::UnboundedSender<String>,"
assert anchor in src
helper = '''/// 往任务日志追加一行，返回新的字节数（用于更新 offset）。
fn append_log(cid: &str, line: &str, _prev: u64) -> u64 {
    use std::io::Write;
    let path = log_path(cid);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if let Some((_, j)) = load_journals().into_iter().find(|(c, _)| c == cid) {
        let pid = j.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        save_journal(cid, pid, "", size);
    }
    size
}

async fn exec(
    tx: mpsc::UnboundedSender<String>,'''
src = src.replace(anchor, helper, 1)

# 6) session 里调用 reattach
old = "        let _ = tx.send(line(&hello));"
new = "        let _ = tx.send(line(&hello));\n        // 上次进程被落下还在跑的，接上\n        reattach(tx.clone()).await;"
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
