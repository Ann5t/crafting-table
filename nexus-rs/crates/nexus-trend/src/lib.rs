//! 历史与趋势：按小时聚合，画成字符柱状图。
//!
//! 不引图表库：终端里能看懂的东西，不需要 200 KB 的 JS。
//! 这里只做纯计算，时区由调用方决定（传进来的都是 unix 秒）。

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bucket {
    /// 桶起点（unix 秒，整点）
    pub hour_start: f64,
    pub total: usize,
    pub ok: usize,
    pub failed: usize,
    pub duration_sum: f64,
}

/// 一条任务历史的精简形式。
#[derive(Debug, Clone)]
pub struct JobRow {
    pub started: f64,
    pub status: String,
    pub duration: f64,
}

const HOUR: f64 = 3600.0;

/// 按小时聚合，返回**从旧到新**的 `hours` 个桶（含最近这一小时）。
pub fn bucketize(rows: &[JobRow], now: f64, hours: usize) -> Vec<Bucket> {
    let hours = hours.max(1);
    let now_hour = (now / HOUR).floor() * HOUR;
    let oldest = now_hour - (hours as f64 - 1.0) * HOUR;

    let mut out: Vec<Bucket> = (0..hours)
        .map(|i| Bucket {
            hour_start: oldest + i as f64 * HOUR,
            ..Default::default()
        })
        .collect();

    for r in rows {
        let h = (r.started / HOUR).floor() * HOUR;
        if h < oldest - 0.5 || h > now_hour + 0.5 {
            continue;
        }
        let idx = ((h - oldest) / HOUR).round() as usize;
        if let Some(b) = out.get_mut(idx) {
            b.total += 1;
            b.duration_sum += r.duration;
            match r.status.as_str() {
                "ok" => b.ok += 1,
                "failed" => b.failed += 1,
                _ => {}
            }
        }
    }
    out
}

/// 一根柱子：按比例给 `width` 个方块，最少 1 个（有量就得看得见）。
pub fn bar(value: usize, max: usize, width: usize) -> String {
    if value == 0 || max == 0 {
        return String::new();
    }
    let w = ((value as f64 / max as f64) * width as f64).round() as usize;
    "█".repeat(w.clamp(1, width))
}

/// 画成多行文本：`标签 ████ n`。标签由调用方提供（时区/格式都在外面决定）。
pub fn render<F: Fn(f64) -> String>(buckets: &[Bucket], width: usize, label: F) -> String {
    let max = buckets.iter().map(|b| b.total).max().unwrap_or(0);
    let mut out = String::new();
    for b in buckets {
        let lbs = label(b.hour_start);
        let line = if b.total == 0 {
            format!("{lbs}  · 0")
        } else {
            format!(
                "{lbs}  {} {}{}",
                bar(b.total, max, width),
                b.total,
                if b.failed > 0 {
                    format!("（{} 失败）", b.failed)
                } else {
                    String::new()
                }
            )
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(t: f64, status: &str, dur: f64) -> JobRow {
        JobRow {
            started: t,
            status: status.to_string(),
            duration: dur,
        }
    }

    #[test]
    fn buckets_are_oldest_to_newest() {
        let now = 10_000.0 * HOUR + 100.0;
        let b = bucketize(&[], now, 3);
        assert_eq!(b.len(), 3);
        assert!(b[0].hour_start < b[1].hour_start);
        assert_eq!(b[2].hour_start, (now / HOUR).floor() * HOUR);
    }

    #[test]
    fn counts_land_in_the_right_hour() {
        let now_hour = 500.0 * HOUR;
        let rows = vec![
            row(now_hour + 10.0, "ok", 1.0),
            row(now_hour + 20.0, "failed", 2.0),
            row(now_hour - HOUR + 30.0, "ok", 3.0),
            row(now_hour - 10.0 * HOUR, "ok", 4.0), // 太旧，丢掉
        ];
        let b = bucketize(&rows, now_hour + 60.0, 3);
        assert_eq!(b[2].total, 2);
        assert_eq!(b[2].ok, 1);
        assert_eq!(b[2].failed, 1);
        assert!((b[2].duration_sum - 3.0).abs() < 1e-9);
        assert_eq!(b[1].total, 1);
        assert_eq!(b[0].total, 0);
    }

    #[test]
    fn bar_is_proportional_but_never_zero_for_nonzero() {
        assert_eq!(bar(0, 10, 10), "");
        assert_eq!(bar(10, 10, 10), "█".repeat(10));
        assert_eq!(bar(1, 100, 10), "█", "有量至少一根");
    }

    #[test]
    fn render_marks_failures() {
        let mk = |h: f64, total: usize, failed: usize| Bucket {
            hour_start: h,
            total,
            ok: total - failed,
            failed,
            duration_sum: 0.0,
        };
        let buckets = vec![mk(0.0, 0, 0), mk(HOUR, 4, 1)];
        let text = render(&buckets, 8, |h| format!("H{}", (h / HOUR) as i64));
        assert!(text.contains("H0  · 0"));
        assert!(text.contains("1 失败"));
        assert!(text.lines().count() == 2);
    }

    #[test]
    fn empty_history_renders_flat() {
        let b = bucketize(&[], 5.0 * HOUR, 2);
        let text = render(&b, 10, |_| "x".to_string());
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("· 0"));
    }
}
