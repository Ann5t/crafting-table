//! 值班模式：把"昨天发生了什么"压成几句人话。
//!
//! 原则：**宁可少说，不要说废话**。简报最多 5 行，没有内容就明说没有。

use nexus_memory::Meta;
use nexus_store::JobRecord;

/// 简报窗口：24 小时。
pub const WINDOW: f64 = 86_400.0;
/// 简报最多几行。
pub const MAX_LINES: usize = 5;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stats {
    pub total: usize,
    pub ok: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub running: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Brief {
    pub title: String,
    pub lines: Vec<String>,
    pub stats: Stats,
}

fn fmt_dur(secs: f64) -> String {
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else if secs < 3600.0 {
        format!("{:.1}min", secs / 60.0)
    } else {
        format!("{:.1}h", secs / 3600.0)
    }
}

pub fn build(now: f64, jobs: &[JobRecord], memories: &[Meta]) -> Brief {
    let mut stats = Stats::default();
    let mut failures: Vec<&JobRecord> = Vec::new();
    let mut slowest: Option<&JobRecord> = None;

    for j in jobs.iter().filter(|j| j.started >= now - WINDOW) {
        stats.total += 1;
        match j.status.as_str() {
            "ok" => stats.ok += 1,
            "failed" => {
                stats.failed += 1;
                failures.push(j);
            }
            "cancelled" => stats.cancelled += 1,
            "running" => stats.running += 1,
            _ => {}
        }
        if let Some(d) = j.duration
            && slowest.map(|s| s.duration.unwrap_or(0.0) < d).unwrap_or(true)
        {
            slowest = Some(j);
        }
    }

    let mut lines: Vec<String> = Vec::new();

    if stats.total == 0 {
        lines.push("过去 24 小时没有任务。".to_string());
    } else {
        lines.push(format!(
            "过去 24 小时跑了 {} 个任务：{} 成功、{} 失败、{} 取消{}。",
            stats.total,
            stats.ok,
            stats.failed,
            stats.cancelled,
            if stats.running > 0 {
                format!("、{} 还在跑", stats.running)
            } else {
                String::new()
            }
        ));

        for f in failures.iter().take(3) {
            lines.push(format!(
                "失败：{} 在 {}（{}）",
                f.id,
                f.node,
                f.cmd.chars().take(28).collect::<String>()
            ));
        }
        if failures.len() > 3 {
            lines.push(format!("还有 {} 个失败没列。", failures.len() - 3));
        }

        // 太快的任务不值得说，少于 1 秒的直接跳过
        if let Some(s) = slowest
            && let Some(d) = s.duration
            && d >= 1.0
        {
            lines.push(format!("最慢的一个：{} 用了 {}。", s.id, fmt_dur(d)));
        }
    }

    if !memories.is_empty() {
        let latest = memories
            .iter()
            .max_by(|a, b| a.updated.partial_cmp(&b.updated).unwrap_or(std::cmp::Ordering::Equal));
        match latest {
            Some(m) => lines.push(format!(
                "记忆 {} 条，最近改的是「{}」。",
                memories.len(),
                m.title
            )),
            None => lines.push(format!("记忆 {} 条。", memories.len())),
        }
    }

    lines.truncate(MAX_LINES);
    Brief {
        title: "值班简报".to_string(),
        lines,
        stats,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str, status: &str, started: f64, dur: Option<f64>) -> JobRecord {
        JobRecord {
            id: id.into(),
            expr: "os=linux".into(),
            cmd: "make -j4".into(),
            node: "RPI-02".into(),
            status: status.into(),
            lines: vec![],
            artifacts: vec![],
            timeout: 600.0,
            duration: dur,
            started,
        }
    }

    fn mem(name: &str, title: &str, updated: f64) -> Meta {
        Meta {
            name: name.into(),
            title: title.into(),
            scope: "global".into(),
            updated,
            bytes: 10,
        }
    }

    #[test]
    fn empty_day_says_it_plainly() {
        let b = build(1000.0, &[], &[]);
        assert_eq!(b.lines, vec!["过去 24 小时没有任务。".to_string()]);
        assert_eq!(b.stats.total, 0);
    }

    #[test]
    fn counts_by_status() {
        let jobs = vec![
            job("J-1", "ok", 900.0, Some(0.1)),
            job("J-2", "ok", 910.0, Some(2.0)),
            job("J-3", "failed", 920.0, Some(30.0)),
            job("J-4", "cancelled", 930.0, None),
        ];
        let b = build(1000.0, &jobs, &[]);
        assert_eq!(b.stats.ok, 2);
        assert_eq!(b.stats.failed, 1);
        assert_eq!(b.stats.cancelled, 1);
        assert!(b.lines[0].contains("4 个任务"));
        assert!(b.lines.iter().any(|l| l.contains("J-3")));
    }

    #[test]
    fn old_jobs_are_ignored() {
        // now = 100000，窗口起点 = 13600；0 太老，99000 在窗口内
        let jobs = vec![
            job("J-old", "ok", 0.0, Some(1.0)),
            job("J-new", "ok", 99000.0, Some(1.0)),
        ];
        let b = build(100000.0, &jobs, &[]);
        assert_eq!(b.stats.total, 1);
        assert!(!b.lines.iter().any(|l| l.contains("J-old")));
    }

    #[test]
    fn failures_capped_at_three() {
        let jobs: Vec<JobRecord> = (0..5)
            .map(|i| job(&format!("J-{i}"), "failed", 900.0 + i as f64, Some(1.0)))
            .collect();
        let b = build(1000.0, &jobs, &[]);
        let shown = b.lines.iter().filter(|l| l.starts_with("失败：")).count();
        assert_eq!(shown, 3);
        assert!(b.lines.iter().any(|l| l.contains("还有 2 个失败")));
    }

    #[test]
    fn fast_jobs_do_not_mention_slowest() {
        let jobs = vec![job("J-1", "ok", 900.0, Some(0.02))];
        let b = build(1000.0, &jobs, &[]);
        assert!(!b.lines.iter().any(|l| l.contains("最慢")), "0.02 秒不值得说");
    }

    #[test]
    fn memory_line_mentions_latest() {
        let mems = vec![mem("global", "用户偏好", 10.0), mem("proj", "Nexus 项目", 99.0)];
        let b = build(1000.0, &[], &mems);
        assert!(b.lines.iter().any(|l| l.contains("记忆 2 条")));
        assert!(b.lines.iter().any(|l| l.contains("Nexus 项目")));
    }

    #[test]
    fn never_exceeds_five_lines() {
        let jobs: Vec<JobRecord> = (0..10)
            .map(|i| job(&format!("J-{i}"), "failed", 900.0 + i as f64, Some(1.0)))
            .collect();
        let mems = vec![mem("a", "A", 1.0)];
        let b = build(1000.0, &jobs, &mems);
        assert!(b.lines.len() <= MAX_LINES);
    }
}




