//! 秘密脱敏：写进记忆之前，把不该落盘的东西抹掉。
//!
//! 原则：**宁可多抹，不可漏抹**。误伤一段正常文字只是不好看，
//! 漏掉一个密钥就是真事故。

use std::sync::OnceLock;

use regex::Regex;

pub struct Redacted {
    pub text: String,
    pub hits: usize,
}

fn rules() -> &'static Vec<Regex> {
    static RULES: OnceLock<Vec<Regex>> = OnceLock::new();
    RULES.get_or_init(|| {
        [
            // 私钥整块
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
            // key=value 形式的常见机密
            r"(?i)(password|passwd|pwd)\s*[:=]\s*\S+",
            r"(?i)(api[_-]?key|apikey)\s*[:=]\s*\S+",
            r"(?i)(secret|client[_-]?secret)\s*[:=]\s*\S+",
            r"(?i)(access[_-]?token|auth[_-]?token|bearer)\s*[:=]?\s*[A-Za-z0-9._\-]{12,}",
            // 已知格式的凭据
            r"AKIA[0-9A-Z]{16}",
            r"sk-[A-Za-z0-9]{20,}",
            r"ghp_[A-Za-z0-9]{20,}",
            r"xox[baprs]-[A-Za-z0-9-]{10,}",
        ]
        .iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect()
    })
}

/// 把命中的机密替换成 `[已抹除]`，返回替换后的文本和命中次数。
pub fn scrub(text: &str) -> Redacted {
    let mut out = text.to_string();
    let mut hits = 0;
    for re in rules() {
        if re.is_match(&out) {
            hits += re.find_iter(&out).count();
            out = re.replace_all(&out, "[已抹除]").to_string();
        }
    }
    Redacted { text: out, hits }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_password_lines() {
        let r = scrub("数据库配置\npassword = hunter2\n其它内容");
        assert!(!r.text.contains("hunter2"), "{}", r.text);
        assert!(r.text.contains("[已抹除]"));
        assert!(r.text.contains("其它内容"), "不该误伤别的行");
        assert_eq!(r.hits, 1);
    }

    #[test]
    fn redacts_private_key_block() {
        let text = "证书如下\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow...\n-----END RSA PRIVATE KEY-----\n完";
        let r = scrub(text);
        assert!(!r.text.contains("MIIEow"));
        assert!(r.text.contains("完"));
    }

    #[test]
    fn redacts_common_tokens() {
        for s in [
            "AKIAIOSFODNN7EXAMPLE",
            "sk-abcdefghijklmnopqrstuvwxyz1234",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        ] {
            let r = scrub(&format!("key: {s}"));
            assert!(!r.text.contains(s), "没抹掉 {s}");
        }
    }

    #[test]
    fn leaves_normal_text_alone() {
        let text = "- 喜欢直接给结论\n- 项目在 D:\\work\\nexus\n- 常用端口 8080";
        let r = scrub(text);
        assert_eq!(r.text, text);
        assert_eq!(r.hits, 0);
    }
}
