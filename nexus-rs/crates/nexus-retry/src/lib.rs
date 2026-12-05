//! 重试与幂等。
//!
//! 两条独立的规则，放在一起是因为它们回答同一个问题的两面：
//! **这条失败的任务，到底该再来一次，还是本来就只是重复提交？**

/// 该不该再试一次。
///
/// 只对"可能自己好起来"的失败重试：
/// - 超时（对方卡住，重来一次常常能过）
/// - 退出码非 0（业务失败，按策略重试）
///
/// 用户主动取消的**绝不重试**——那是人的意志，不是故障。
pub fn should_retry(attempts_made: u32, max_retries: u32, failed: bool, cancelled: bool) -> bool {
    if cancelled {
        return false;
    }
    if !failed {
        return false;
    }
    attempts_made < max_retries
}

/// 幂等键规范化：空白去掉、转小写、限制长度。
/// 返回 `None` 表示"这个键不算数"，调用方应当正常派发。
pub fn normalize_key(raw: &str) -> Option<String> {
    let k = raw.trim().to_lowercase();
    if k.is_empty() || k.len() > 128 {
        return None;
    }
    // 只留可打印 ASCII，避免不可见字符造成"看起来一样但键不同"
    let clean: String = k.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').collect();
    if clean.is_empty() { None } else { Some(clean) }
}

/// 幂等窗口：同一条键在这个时间内重复提交，都算同一次请求。
pub const IDEM_WINDOW: f64 = 600.0;

/// 同一条 idem 键，什么状态下算"已经在跑了"。
pub fn already_running(status: &str) -> bool {
    matches!(status, "running" | "pending" | "queued")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_until_budget_is_spent() {
        assert!(should_retry(0, 2, true, false));
        assert!(should_retry(1, 2, true, false));
        assert!(!should_retry(2, 2, true, false));
        assert!(!should_retry(0, 0, true, false), "没配重试就不重试");
    }

    #[test]
    fn never_retries_success_or_cancel() {
        assert!(!should_retry(0, 3, false, false), "成功不重试");
        assert!(!should_retry(0, 3, true, true), "用户取消不重试");
    }

    #[test]
    fn keys_are_normalized() {
        assert_eq!(normalize_key("  Order-123 "), Some("order-123".to_string()));
        assert_eq!(normalize_key("   "), None);
        assert_eq!(normalize_key(""), None);
        assert_eq!(normalize_key(&"x".repeat(200)), None, "超长直接作废");
    }

    #[test]
    fn running_states_are_recognized() {
        assert!(already_running("running"));
        assert!(already_running("pending"));
        assert!(!already_running("ok"));
        assert!(!already_running("failed"));
        assert!(!already_running("cancelled"));
    }
}

