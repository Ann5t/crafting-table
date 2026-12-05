//! 把运行时状态摊平成 Prometheus 文本格式。
//!
//! 刻意不做指标注册表：每次抓取都从当前状态现算。
//! 省掉"注册了但忘了更新"这类问题——**日志会骗人，状态不会**。

#[derive(Debug, Clone, Default)]
pub struct JobStat {
    pub status: String,
    pub count: usize,
    pub duration_sum: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub uptime_sec: f64,
    pub nodes_online: usize,
    pub nodes_total: usize,
    pub nodes_quarantined: usize,
    pub jobs: Vec<JobStat>,
    pub files: usize,
    pub notices_unread: usize,
    pub schedules: usize,
    pub adapters: usize,
}

fn header(out: &mut String, name: &str, kind: &str, help: &str) {
    out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} {kind}\n"));
}

fn line(out: &mut String, name: &str, labels: &str, value: String) {
    if labels.is_empty() {
        out.push_str(&format!("{name} {value}\n"));
    } else {
        out.push_str(&format!("{name}{{{labels}}} {value}\n"));
    }
}

/// 标签值里可能带引号/反斜杠，按 Prometheus 的规矩转义。
fn esc(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

pub fn render(s: &Snapshot) -> String {
    let mut out = String::new();

    header(&mut out, "nexus_uptime_seconds", "gauge", "守护进程运行时长");
    line(&mut out, "nexus_uptime_seconds", "", format!("{:.0}", s.uptime_sec));

    header(&mut out, "nexus_nodes_online", "gauge", "在线节点数");
    line(&mut out, "nexus_nodes_online", "", s.nodes_online.to_string());

    header(&mut out, "nexus_nodes_total", "gauge", "已知节点数");
    line(&mut out, "nexus_nodes_total", "", s.nodes_total.to_string());

    header(
        &mut out,
        "nexus_nodes_quarantined",
        "gauge",
        "被隔离的节点数",
    );
    line(
        &mut out,
        "nexus_nodes_quarantined",
        "",
        s.nodes_quarantined.to_string(),
    );

    header(&mut out, "nexus_jobs_total", "counter", "按状态统计的任务数");
    let mut jobs = s.jobs.clone();
    jobs.sort_by(|a, b| a.status.cmp(&b.status));
    if jobs.is_empty() {
        // 空集合也要给出 0，否则 Prometheus 那边会以为指标消失了
        for st in ["ok", "failed", "cancelled", "running", "pending"] {
            line(&mut out, "nexus_jobs_total", &format!("status=\"{st}\""), "0".to_string());
        }
    } else {
        for j in &jobs {
            line(
                &mut out,
                "nexus_jobs_total",
                &format!("status=\"{}\"", esc(&j.status)),
                j.count.to_string(),
            );
        }
    }

    header(
        &mut out,
        "nexus_job_duration_seconds_sum",
        "counter",
        "任务耗时总和（秒）",
    );
    for j in &jobs {
        line(
            &mut out,
            "nexus_job_duration_seconds_sum",
            &format!("status=\"{}\"", esc(&j.status)),
            format!("{:.3}", j.duration_sum),
        );
    }
    header(
        &mut out,
        "nexus_job_duration_seconds_count",
        "counter",
        "有耗时的任务数",
    );
    for j in &jobs {
        let n = if j.duration_sum > 0.0 { j.count } else { 0 };
        line(
            &mut out,
            "nexus_job_duration_seconds_count",
            &format!("status=\"{}\"", esc(&j.status)),
            n.to_string(),
        );
    }

    header(&mut out, "nexus_files_total", "counter", "文件传输次数");
    line(&mut out, "nexus_files_total", "", s.files.to_string());

    header(&mut out, "nexus_notices_unread", "gauge", "未读提醒数");
    line(&mut out, "nexus_notices_unread", "", s.notices_unread.to_string());

    header(&mut out, "nexus_schedules", "gauge", "定时任务数");
    line(&mut out, "nexus_schedules", "", s.schedules.to_string());

    header(&mut out, "nexus_adapters", "gauge", "已装载适配器数");
    line(&mut out, "nexus_adapters", "", s.adapters.to_string());

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> Snapshot {
        Snapshot {
            uptime_sec: 3725.4,
            nodes_online: 2,
            nodes_total: 3,
            nodes_quarantined: 1,
            jobs: vec![
                JobStat { status: "ok".into(), count: 5, duration_sum: 1.25 },
                JobStat { status: "failed".into(), count: 1, duration_sum: 0.5 },
            ],
            files: 4,
            notices_unread: 2,
            schedules: 1,
            adapters: 2,
        }
    }

    #[test]
    fn has_help_and_type_for_each_metric() {
        let t = render(&snap());
        for m in [
            "nexus_uptime_seconds",
            "nexus_nodes_online",
            "nexus_jobs_total",
            "nexus_job_duration_seconds_sum",
            "nexus_files_total",
        ] {
            assert!(t.contains(&format!("# HELP {m} ")), "缺 HELP {m}");
            assert!(t.contains(&format!("# TYPE {m} ")), "缺 TYPE {m}");
        }
    }

    #[test]
    fn values_are_right() {
        let t = render(&snap());
        assert!(t.contains("nexus_uptime_seconds 3725\n"));
        assert!(t.contains("nexus_nodes_online 2\n"));
        assert!(t.contains("nexus_jobs_total{status=\"ok\"} 5\n"));
        assert!(t.contains("nexus_job_duration_seconds_sum{status=\"ok\"} 1.250\n"));
    }

    #[test]
    fn empty_jobs_still_reports_zero() {
        let mut s = snap();
        s.jobs.clear();
        let t = render(&s);
        assert!(t.contains("nexus_jobs_total{status=\"ok\"} 0\n"));
        assert!(t.contains("nexus_jobs_total{status=\"failed\"} 0\n"));
    }

    #[test]
    fn escaping_and_ordering() {
        let mut s = snap();
        s.jobs = vec![
            JobStat { status: "zz\"x".into(), count: 1, duration_sum: 0.0 },
            JobStat { status: "ok".into(), count: 2, duration_sum: 0.0 },
        ];
        let t = render(&s);
        let ok = t.find("status=\"ok\"").unwrap();
        let zz = t.find("status=\"zz\\\"x\"").unwrap();
        assert!(ok < zz, "按状态名排序");
    }
}
