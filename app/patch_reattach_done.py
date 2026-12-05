# -*- coding: utf-8 -*-
"""修：agent 重启时任务已经跑完了——要补报结果，而不是把记账一删了之。

之前 `reattach` 看到 pid 已经不在就直接删 journal，导致任务在 hub 上永远停在 running。
"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

old = '''        if !pid_alive(pid) {
            // 进程已经不在了：清掉残留记账（结果无从得知，别让它一直挂着）
            let _ = std::fs::remove_file(journal_path(&cid));
            continue;
        }'''

new = '''        if !pid_alive(pid) {
            // 进程在 agent 不在的时候就跑完了：日志和退出码都还在，补报一次
            let tx2 = tx.clone();
            tokio::spawn(async move {
                let _ = tx2.send(line(&Envelope::new(
                    "step.stdout",
                    &cid,
                    json!({ "line": "（agent 重启时这个任务已经跑完，补报结果）" }),
                )));
                // 先把剩下的日志补出来
                let end = drain_log(&cid, &tx2, offset);
                let _ = end;
                let code = read_exit_code(&cid);
                let _ = tx2.send(line(&Envelope::new(
                    "step.result",
                    &cid,
                    json!({ "exit_code": code, "duration_s": 0.0, "artifacts": [] }),
                )));
                let _ = std::fs::remove_file(journal_path(&cid));
            });
            continue;
        }'''

assert old in src, "reattach 的冷却分支没匹配"
src = src.replace(old, new, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
