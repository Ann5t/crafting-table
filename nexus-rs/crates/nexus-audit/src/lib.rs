//! 审计日志。
//!
//! 记什么：派任务、确认/拒绝、取消、急停/恢复、设备改名打标隔离、文件传输、配对。
//! 不记什么：任务输出内容（那是日志，不是审计）。审计只回答"谁动了什么"。

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub ts: f64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub ok: bool,
    #[serde(default)]
    pub detail: String,
    /// 上一条的哈希：串成链，改任何一条都会断
    #[serde(default)]
    pub prev: String,
}

impl Entry {
    pub fn new(ts: f64, action: &str, target: &str, ok: bool) -> Self {
        Self {
            ts,
            actor: "owner".to_string(),
            action: action.to_string(),
            target: target.to_string(),
            ok,
            detail: String::new(),
            prev: String::new(),
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn line(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}

fn hash_of(e: &Entry) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(e).unwrap_or_default());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Log {
    cap: usize,
    entries: VecDeque<Entry>,
    last_hash: String,
}

impl Log {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            entries: VecDeque::new(),
            last_hash: String::new(),
        }
    }

    pub fn push(&mut self, mut e: Entry) {
        e.prev = self.last_hash.clone();
        self.last_hash = hash_of(&e);
        if self.entries.len() == self.cap {
            self.entries.pop_front();
        }
        self.entries.push_back(e);
    }

    /// 校验链是否完整（能发现被改过的条目）。
    pub fn verify(&self) -> bool {
        let mut prev = String::new();
        for e in &self.entries {
            if e.prev != prev {
                return false;
            }
            prev = hash_of(e);
        }
        prev == self.last_hash || self.last_hash.is_empty()
    }

    /// 最近的 n 条，新的在后。
    pub fn recent(&self, n: usize) -> Vec<Entry> {
        let take = n.min(self.entries.len());
        self.entries
            .iter()
            .skip(self.entries.len() - take)
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(t: f64, action: &str) -> Entry {
        Entry::new(t, action, "T1", true)
    }

    #[test]
    fn keeps_order_and_trims_oldest() {
        let mut log = Log::new(3);
        for i in 0..5 {
            log.push(e(i as f64, &format!("a{i}")));
        }
        assert_eq!(log.len(), 3);
        let recent = log.recent(3);
        assert_eq!(recent[0].action, "a2");
        assert_eq!(recent[2].action, "a4");
    }

    #[test]
    fn recent_returns_tail() {
        let mut log = Log::new(10);
        for i in 0..6 {
            log.push(e(i as f64, &format!("a{i}")));
        }
        let r = log.recent(2);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].action, "a4");
        assert_eq!(r[1].action, "a5");
    }

    #[test]
    fn chain_is_valid_and_detects_tampering() {
        let mut log = Log::new(10);
        log.push(e(1.0, "dispatch").with_detail("J-1"));
        log.push(e(2.0, "confirm").with_detail("J-1"));
        log.push(e(3.0, "stop").with_detail("hub"));
        assert!(log.verify(), "刚写进去的链必须是对的");

        // 篡改中间一条 → 链断
        {
            let mut entries: Vec<Entry> = log.recent(10);
            entries[1].detail = "J-999".to_string();
            let mut broken = Log::new(10);
            for item in entries {
                broken.entries.push_back(item);
            }
            broken.last_hash = log.last_hash.clone();
            assert!(!broken.verify(), "改过的条目必须被验出来");
        }
    }

    #[test]
    fn line_is_valid_json() {
        let line = e(1.5, "dispatch").with_detail("J-1").line();
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["action"], "dispatch");
        assert_eq!(v["detail"], "J-1");
        assert_eq!(v["ok"], true);
        assert_eq!(v["actor"], "owner");
    }

    #[test]
    fn cap_of_zero_still_keeps_one() {
        let mut log = Log::new(0);
        log.push(e(1.0, "x"));
        log.push(e(2.0, "y"));
        assert_eq!(log.len(), 1);
        assert_eq!(log.recent(1)[0].action, "y");
    }
}


