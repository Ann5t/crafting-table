# -*- coding: utf-8 -*-
"""任务日志会越积越多：启动时清掉 7 天前的。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

anchor = "/// 进程还活着吗？（Linux 看 /proc，Windows 用 tasklist）"
assert anchor in src

prune = '''/// 清理老日志：任务日志和记账文件不该无限增长。
fn prune_jobs(max_age_secs: f64) -> usize {
    let mut removed = 0;
    let Ok(rd) = std::fs::read_dir(jobs_dir()) else {
        return 0;
    };
    let now = now_secs();
    for e in rd.flatten() {
        let path = e.path();
        let Ok(meta) = e.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = now
            - modified
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(now);
        // 只动 .log / .part 一类，绝不碰还在跑的任务的 .json 记账
        let is_json = path.extension().and_then(|x| x.to_str()) == Some("json");
        if !is_json && age > max_age_secs {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// 进程还活着吗？（Linux 看 /proc，Windows 用 tasklist）'''
src = src.replace(anchor, prune, 1)

# 启动时清一次
old = """        // 上次进程被落下还在跑的，接上
        reattach(tx.clone()).await;"""
new = """        // 上次进程被落下还在跑的，接上
        reattach(tx.clone()).await;
        // 顺手清掉 7 天前的日志（记账文件不动）
        let n = prune_jobs(7.0 * 86400.0);
        if n > 0 {
            eprintln!("[agent] 清理了 {n} 个过期任务日志");
        }"""
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
