# -*- coding: utf-8 -*-
"""D-05：任务日志 + 重启后接上跑着的任务。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) 日志/记账辅助函数，插在 exec 之前
anchor = "async fn exec(\n    tx: mpsc::UnboundedSender<String>,"
assert anchor in src

helpers = '''/// 每个任务的日志和记账放在 `jobs/` 下：进程被 agent 重启抛下后还能接上。
fn jobs_dir() -> std::path::PathBuf {
    let d = artifact_dir().join("jobs");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn journal_path(cid: &str) -> std::path::PathBuf {
    jobs_dir().join(format!("{cid}.json"))
}

fn log_path(cid: &str) -> std::path::PathBuf {
    jobs_dir().join(format!("{cid}.log"))
}

fn save_journal(cid: &str, pid: u32, cmd: &str, offset: u64) {
    let body = json!({
        "pid": pid,
        "cmd": cmd,
        "offset": offset,
        "log": log_path(cid).to_string_lossy(),
        "started": now_secs(),
    });
    let _ = std::fs::write(journal_path(cid), body.to_string());
}

fn load_journals() -> Vec<(String, serde_json::Value)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(jobs_dir()) else {
        return out;
    };
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|x| x.to_str()) else {
            continue;
        };
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
        {
            out.push((stem.to_string(), v));
        }
    }
    out
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 进程还活着吗？（Linux 看 /proc，Windows 用 tasklist）
fn pid_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()),
            Err(_) => false,
        }
    } else {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
}

/// 从日志尾部找退出码标记（`__NEXUS_EXIT:n`）。
fn read_exit_code(cid: &str) -> i32 {
    let text = std::fs::read_to_string(log_path(cid)).unwrap_or_default();
    for line in text.lines().rev() {
        if let Some(rest) = line.trim().strip_prefix("__NEXUS_EXIT:") {
            return rest.trim().parse().unwrap_or(-1);
        }
    }
    -1
}

/// agent 重启后被抛下的任务：接着把日志读出来、等它结束、补报结果。
async fn reattach(tx: mpsc::UnboundedSender<String>) {
    for (cid, j) in load_journals() {
        let pid = j.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let offset = j.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
        if pid == 0 {
            let _ = std::fs::remove_file(journal_path(&cid));
            continue;
        }
        if !pid_alive(pid) {
            // 进程已经不在了：清掉残留记账（结果无从得知，别让它一直挂着）
            let _ = std::fs::remove_file(journal_path(&cid));
            continue;
        }
        let tx2 = tx.clone();
        tokio::spawn(async move {
            let _ = tx2.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("（agent 重启过，已接上还在跑的进程 pid={pid}）") }),
            )));
            let mut consumed = offset;
            loop {
                if let Ok(data) = std::fs::read(log_path(&cid)) {
                    if (data.len() as u64) > consumed {
                        let from = consumed as usize;
                        let chunk = String::from_utf8_lossy(&data[from..]).to_string();
                        for l in chunk.lines() {
                            if l.trim().is_empty() || l.trim_start().starts_with("__NEXUS_EXIT:") {
                                continue;
                            }
                            let _ = tx2.send(line(&Envelope::new(
                                "step.stdout",
                                &cid,
                                json!({ "line": l }),
                            )));
                        }
                        consumed = data.len() as u64;
                        save_journal(&cid, pid, "", consumed);
                    }
                }
                if !pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            let code = read_exit_code(&cid);
            let _ = tx2.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": code, "duration_s": 0.0, "artifacts": [] }),
            )));
            let _ = std::fs::remove_file(journal_path(&cid));
        });
    }
}

async fn exec(
    tx: mpsc::UnboundedSender<String>,'''

src = src.replace(anchor, helpers, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
