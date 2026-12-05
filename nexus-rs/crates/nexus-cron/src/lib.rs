//! 五段 cron：`分 时 日 月 周`。
//!
//! 支持 `*`、`*/n`、`a-b`、`a,b`、`a-b/n`。
//! 刻意不碰时区：输入输出都是 `NaiveDateTime`，由调用方决定用本地时间还是 UTC，
//! 这样测试是确定的，不会因为机器时区不同而漂。

use chrono::{Datelike, Duration, NaiveDateTime, Timelike};

#[derive(Debug, Clone)]
pub struct Cron {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days: Vec<u32>,
    months: Vec<u32>,
    weekdays: Vec<u32>,
    dom_restricted: bool,
    dow_restricted: bool,
    raw: String,
}

fn parse_field(s: &str, min: u32, max: u32) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    for part in s.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err("空字段".to_string());
        }
        let (range_str, step) = match part.split_once('/') {
            Some((r, st)) => {
                let step: u32 = st.parse().map_err(|_| format!("步长不对：{st}"))?;
                if step == 0 {
                    return Err("步长不能是 0".to_string());
                }
                (r, step)
            }
            None => (part, 1),
        };
        let (lo, hi) = if range_str == "*" {
            (min, max)
        } else if let Some((a, b)) = range_str.split_once('-') {
            let a: u32 = a.parse().map_err(|_| format!("范围起点不对：{a}"))?;
            let b: u32 = b.parse().map_err(|_| format!("范围终点不对：{b}"))?;
            (a, b)
        } else {
            let v: u32 = range_str.parse().map_err(|_| format!("数值不对：{range_str}"))?;
            if part.contains('/') {
                (v, max)
            } else {
                (v, v)
            }
        };
        if lo < min || hi > max || lo > hi {
            return Err(format!("超出范围 {min}-{max}：{part}"));
        }
        let mut v = lo;
        while v <= hi {
            out.push(v);
            v += step;
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!("要 5 段（分 时 日 月 周），收到 {}", parts.len()));
        }
        let minutes = parse_field(parts[0], 0, 59)?;
        let hours = parse_field(parts[1], 0, 23)?;
        let days = parse_field(parts[2], 1, 31)?;
        let months = parse_field(parts[3], 1, 12)?;
        let weekdays = parse_field(parts[4], 0, 6)?;
        Ok(Self {
            dom_restricted: parts[2].trim() != "*",
            dow_restricted: parts[4].trim() != "*",
            minutes,
            hours,
            days,
            months,
            weekdays,
            raw: expr.trim().to_string(),
        })
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    fn day_matches(&self, dt: &NaiveDateTime) -> bool {
        let dom = self.days.contains(&dt.day());
        let dow = self.weekdays.contains(&dt.weekday().num_days_from_sunday());
        match (self.dom_restricted, self.dow_restricted) {
            (false, false) => true,
            (true, false) => dom,
            (false, true) => dow,
            // 两个都写了：按 cron 的老规矩，满足其一即可
            (true, true) => dom || dow,
        }
    }

    fn matches(&self, dt: &NaiveDateTime) -> bool {
        self.minutes.contains(&dt.minute())
            && self.hours.contains(&dt.hour())
            && self.months.contains(&dt.month())
            && self.day_matches(dt)
    }

    /// 严格在 `from` 之后的下一个触发点；最多往后找 4 年（覆盖 2 月 29 日这种）。
    pub fn next_after(&self, from: NaiveDateTime) -> Option<NaiveDateTime> {
        let mut t = from.with_second(0)?.with_nanosecond(0)? + Duration::minutes(1);
        for _ in 0..(4 * 366 * 24 * 60) {
            if self.matches(&t) {
                return Some(t);
            }
            t += Duration::minutes(1);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(hh, mm, 0).unwrap()
    }

    #[test]
    fn every_minute() {
        let c = Cron::parse("* * * * *").unwrap();
        let n = c.next_after(at(2026, 12, 5, 10, 30)).unwrap();
        assert_eq!(n, at(2026, 12, 5, 10, 31));
    }

    #[test]
    fn daily_at_8() {
        let c = Cron::parse("0 8 * * *").unwrap();
        assert_eq!(c.next_after(at(2026, 12, 5, 7, 0)).unwrap(), at(2026, 12, 5, 8, 0));
        // 已经过了今天 8 点，就推到明天
        assert_eq!(c.next_after(at(2026, 12, 5, 9, 0)).unwrap(), at(2026, 12, 6, 8, 0));
    }

    #[test]
    fn step_and_range() {
        let c = Cron::parse("*/15 9-11 * * *").unwrap();
        let n = c.next_after(at(2026, 12, 5, 9, 1)).unwrap();
        assert_eq!(n, at(2026, 12, 5, 9, 15));
        let n2 = c.next_after(at(2026, 12, 5, 11, 50)).unwrap();
        assert_eq!(n2, at(2026, 12, 6, 9, 0));
    }

    #[test]
    fn weekday_only() {
        // 2026-12-05 是周六；下一个周一 00:00
        let c = Cron::parse("0 0 * * 1").unwrap();
        let n = c.next_after(at(2026, 12, 5, 12, 0)).unwrap();
        assert_eq!(n, at(2026, 12, 7, 0, 0));
    }

    #[test]
    fn dom_and_dow_are_or() {
        // 每月 1 号或每周一
        let c = Cron::parse("0 0 1 * 1").unwrap();
        let n = c.next_after(at(2026, 12, 5, 12, 0)).unwrap();
        assert_eq!(n, at(2026, 12, 7, 0, 0)); // 周一
    }

    #[test]
    fn month_boundary() {
        let c = Cron::parse("30 23 31 12 *").unwrap();
        let n = c.next_after(at(2026, 12, 1, 0, 0)).unwrap();
        assert_eq!(n, at(2026, 12, 31, 23, 30));
    }

    #[test]
    fn rejects_garbage() {
        assert!(Cron::parse("* * * *").is_err());
        assert!(Cron::parse("60 * * * *").is_err());
        assert!(Cron::parse("* 24 * * *").is_err());
        assert!(Cron::parse("*/0 * * * *").is_err());
        assert!(Cron::parse("a b c d e").is_err());
    }

    #[test]
    fn leap_day_exists() {
        let c = Cron::parse("0 0 29 2 *").unwrap();
        let n = c.next_after(at(2026, 1, 1, 0, 0)).unwrap();
        assert_eq!(n, at(2028, 2, 29, 0, 0));
    }
}

