//! 通知的策略层：什么时候该发、发什么、怎么去重。
//!
//! 真正发 HTTP 的事不在这里——这里只产出"该不该发"和"发什么"，
//! 这样规则可以单独测，不会因为网络抖动而测试失败。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    pub kind: String,
    pub title: String,
    pub body: String,
    pub ts: f64,
}

impl Notice {
    pub fn alert(title: &str, body: &str, ts: f64) -> Self {
        Self {
            kind: "alert".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            ts,
        }
    }

    pub fn brief(body: &str, ts: f64) -> Self {
        Self {
            kind: "brief".to_string(),
            title: "值班简报".to_string(),
            body: body.to_string(),
            ts,
        }
    }

    /// 通用 webhook 载荷：不改，飞书/钉钉的自定义机器人也能直接吃。
    pub fn to_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "kind": self.kind,
            "title": self.title,
            "body": self.body,
            "ts": self.ts,
        })
    }
}

/// 同一条提醒 5 分钟内不重复发。
pub const DEDUPE_WINDOW: f64 = 300.0;

#[derive(Default)]
pub struct Deduper {
    last: HashMap<String, f64>,
}

impl Deduper {
    pub fn should_send(&mut self, key: &str, now: f64) -> bool {
        match self.last.get(key) {
            Some(t) if now - *t < DEDUPE_WINDOW => false,
            _ => {
                self.last.insert(key.to_string(), now);
                true
            }
        }
    }
}

/// 打扰预算：一天最多推多少条。超了就攒着，明天再说。
#[derive(Debug, Default)]
pub struct Budget {
    day: u64,
    used: u32,
    max: u32,
}

impl Budget {
    pub fn new(max: u32) -> Self {
        Self { day: 0, used: 0, max }
    }

    fn roll(&mut self, now: f64) {
        let today = (now / 86_400.0) as u64;
        if today != self.day {
            self.day = today;
            self.used = 0;
        }
    }

    /// 今天还有没有额度。不改变计数。
    pub fn can_send(&mut self, now: f64) -> bool {
        self.roll(now);
        self.used < self.max
    }

    /// 记一次发送（关键通知即使超额也会记，用来观察真实推送量）。
    pub fn record(&mut self, now: f64) {
        self.roll(now);
        self.used += 1;
    }

    pub fn used_today(&self) -> u32 {
        self.used
    }
}

/// 攒下来的通知：超预算的先存着，下次简报一起说，而不是直接丢掉。
#[derive(Debug, Default)]
pub struct Backlog {
    items: Vec<String>,
    cap: usize,
}

impl Backlog {
    pub fn new(cap: usize) -> Self {
        Self { items: Vec::new(), cap: cap.max(1) }
    }

    pub fn push(&mut self, title: &str) {
        if self.items.len() == self.cap {
            self.items.remove(0);
        }
        self.items.push(title.to_string());
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 取走全部（通常是在生成简报时）。
    pub fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.items)
    }
}

/// 用户说过"别推了"的标题：命中就不发。
///
/// 用前缀匹配，这样"任务失败"能把"任务失败：J-1 在 RPI"一起挡住。
pub fn is_muted(title: &str, muted: &[String]) -> bool {
    let t = title.to_lowercase();
    muted.iter().any(|m| {
        let m = m.to_lowercase();
        !m.is_empty() && (t == m || t.starts_with(&m))
    })
}

/// 免打扰：22:00–07:00 之间，非失败类通知先压着。
pub fn in_quiet_hours(hour: u32) -> bool {
    !(7..22).contains(&hour)
}

/// 免打扰时段里只放行"失败"和"离线"这种真要紧的。
pub fn allowed_in_quiet(title: &str) -> bool {
    title.contains("失败") || title.contains("离线")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_has_the_basics() {
        let n = Notice::alert("任务失败", "J-1 在 RPI 失败", 100.0);
        let p = n.to_payload();
        assert_eq!(p["kind"], "alert");
        assert_eq!(p["title"], "任务失败");
        assert_eq!(p["ts"], 100.0);
        assert!(p["body"].as_str().unwrap().contains("J-1"));
    }

    #[test]
    fn dedupe_within_window() {
        let mut d = Deduper::default();
        assert!(d.should_send("job:J-1", 0.0));
        assert!(!d.should_send("job:J-1", 10.0));
        assert!(d.should_send("job:J-2", 10.0));
        assert!(d.should_send("job:J-1", DEDUPE_WINDOW + 1.0));
    }

    #[test]
    fn quiet_hours_are_late_night() {
        assert!(in_quiet_hours(23));
        assert!(in_quiet_hours(3));
        assert!(!in_quiet_hours(8));
        assert!(!in_quiet_hours(21));
    }

    #[test]
    fn daily_budget_stops_after_max() {
        let mut b = Budget::new(3);
        for i in 0..3 {
            assert!(b.can_send(i as f64));
            b.record(i as f64);
        }
        assert!(!b.can_send(3.0), "第 4 条应当被预算挡住");
        assert_eq!(b.used_today(), 3);
    }

    #[test]
    fn budget_resets_next_day() {
        let mut b = Budget::new(1);
        assert!(b.can_send(86_400.0 * 100.0 + 5.0));
        b.record(86_400.0 * 100.0 + 5.0);
        assert!(!b.can_send(86_400.0 * 100.0 + 6.0));
        assert!(b.can_send(86_400.0 * 101.0 + 1.0), "换一天应当重置");
    }

    #[test]
    fn backlog_keeps_the_newest_and_can_be_flushed() {
        let mut b = Backlog::new(3);
        for i in 0..5 {
            b.push(&format!("n{i}"));
        }
        assert_eq!(b.len(), 3);
        let all = b.take();
        assert_eq!(all, vec!["n2", "n3", "n4"], "留下的应该是最新的三条");
        assert!(b.is_empty(), "取走后要清空");
    }

    #[test]
    fn muted_titles_are_suppressed_by_prefix() {
        let muted = vec!["任务失败".to_string(), "节点离线".to_string()];
        assert!(is_muted("任务失败", &muted));
        assert!(is_muted("任务失败：J-1 在 RPI", &muted));
        assert!(is_muted("节点离线", &muted));
        assert!(!is_muted("值班简报", &muted));
        assert!(!is_muted("任何东西", &[]));
    }

    #[test]
    fn quiet_hours_only_let_failures_through() {
        assert!(allowed_in_quiet("任务失败"));
        assert!(allowed_in_quiet("节点离线"));
        assert!(!allowed_in_quiet("值班简报"));
    }
}




