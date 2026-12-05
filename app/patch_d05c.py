# -*- coding: utf-8 -*-
"""D-05 收尾：子进程输出直接写日志文件，实时显示靠"追日志"。

原来用管道把输出读出来再搬进日志——agent 一死，管子断了，子进程的输出就丢了。
改成子进程直接写文件、agent 追着文件读：活着的会话能实时看，agent 重启后也能接着读。
"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) 追日志的两个助手
anchor = "/// 往任务日志追加一行，返回新的字节数（用于更新 offset）。"
assert anchor in src
pump = '''/// 把日志文件里**完整的行**从 `from` 开始发出去，返回新的字节位置。
///
/// 只消费到最后一个换行符：半行留着下次读，免得把一行拆成两半。
fn drain_log(cid: &str, tx: &mpsc::UnboundedSender<String>, from: u64) -> u64 {
    let Ok(data) = std::fs::read(log_path(cid)) else {
        return from;
    };
    if (data.len() as u64) <= from {
        return from;
    }
    let start = from as usize;
    let chunk = &data[start..];
    let Some(last_nl) = chunk.iter().rposition(|b| *b == b'\\n') else {
        return from;
    };
    let text = String::from_utf8_lossy(&chunk[..=last_nl]).to_string();
    for line in text.lines() {
        let line = line.trim_end_matches('\\r');
        if line.trim().is_empty() || line.trim_start().starts_with("__NEXUS_EXIT:") {
            continue;
        }
        let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": line }))));
    }
    (start + last_nl + 1) as u64
}

/// 追日志直到 `stop` 被置位；返回最终位置。
async fn pump_log(
    cid: &str,
    tx: &mpsc::UnboundedSender<String>,
    start: u64,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> u64 {
    let mut from = start;
    loop {
        from = drain_log(cid, tx, from);
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return drain_log(cid, tx, from);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// 往任务日志追加一行，返回新的字节数（用于更新 offset）。'''
src = src.replace(anchor, pump, 1)

# 2) exec：stdout/stderr 直接写日志文件，另起追读任务
old = """    // 派发时带的环境变量
    for (k, v) in &envs {
        command.env(k, v);
    }
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
"""
new = """    // 派发时带的环境变量
    for (k, v) in &envs {
        command.env(k, v);
    }
    // 输出直接写日志文件：管道一断（agent 被重启）子进程的输出就丢了，
    // 写文件则不管 agent 在不在，内容都在。
    let log_file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(&cid))
    {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("建日志失败：{e}") }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
            return;
        }
    };
    let log_err = log_file.try_clone().ok();
    command.stdout(std::process::Stdio::from(log_file));
    if let Some(le) = log_err {
        command.stderr(std::process::Stdio::from(le));
    } else {
        command.stderr(std::process::Stdio::null());
    }
"""
assert old in src
src = src.replace(old, new, 1)

# 3) 替换掉原来的两段管道读取
old = """    let mut written: u64 = 0;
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
new = """    // 实时显示：追着日志文件读
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pump_tx = tx.clone();
    let pump_cid = cid.clone();
    let pump_stop = stop.clone();
    let pump = tokio::spawn(async move { pump_log(&pump_cid, &pump_tx, 0, pump_stop).await });
"""
assert old in src
src = src.replace(old, new, 1)

# 4) 等子进程结束后关追读、清记账
old = """    let code = child.wait().await.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    running.lock().expect("running").remove(&cid);
    let _ = std::fs::remove_file(journal_path(&cid));"""
new = """    let code = child.wait().await.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = pump.await;
    running.lock().expect("running").remove(&cid);
    let _ = std::fs::remove_file(journal_path(&cid));"""
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
