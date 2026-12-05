//! Nexus 协议 v1。
//!
//! 这个 crate 刻意**不依赖任何 IO**：信封、能力表达式、错误码都是纯函数，
//! 因为协议错一个字符，全网就不兼容。

use std::fmt;

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u8 = 1;

// ---------------------------------------------------------------- 哈希

/// 文件校验用：十六进制小写 SHA-256。
///
/// 放在协议层是因为**发送方和接收方必须用同一套算法**，
/// 两边各写一遍迟早会不一致。
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- 信封

/// 所有 WebSocket 消息的统一信封。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u8,
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub ack: u64,
    pub ts: f64,
    #[serde(default, rename = "corr_id")]
    pub corr_id: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

impl Envelope {
    pub fn new(kind: impl Into<String>, corr_id: impl Into<String>, payload: serde_json::Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            kind: kind.into(),
            id: format!("msg_{:x}", std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)),
            seq: 0,
            ack: 0,
            ts: {
                // 只精确到毫秒：f64 的完整精度过一遍 JSON 不保证还原，
                // 毫秒对心跳、调度、审计都绰绰有余。
                let s = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                (s * 1000.0).round() / 1000.0
            },
            corr_id: corr_id.into(),
            payload,
        }
    }
}

// ---------------------------------------------------------------- 能力

/// 节点声明的能力。调度器只认这里的东西。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Caps {
    pub os: String,
    pub arch: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub software: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub cpu: u32,
    /// 这个节点支持的内置命令（shell / screenshot / windows / speak / sw …）
    #[serde(default)]
    pub commands: Vec<String>,
}

impl Caps {
    pub fn has_tag(&self, t: &str) -> bool {
        self.tags.iter().any(|x| x.eq_ignore_ascii_case(t))
    }

    pub fn has_software(&self, s: &str) -> bool {
        self.software.keys().any(|x| x.eq_ignore_ascii_case(s))
    }

    fn get(&self, key: &str) -> Option<&str> {
        match key.to_ascii_lowercase().as_str() {
            "os" => Some(self.os.as_str()),
            "arch" => Some(self.arch.as_str()),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- 表达式

#[derive(Debug, PartialEq)]
enum Tok {
    And,
    Or,
    Not,
    LParen,
    RParen,
    Atom(String),
}

#[derive(Debug, PartialEq)]
pub enum ExprError {
    BadAtom(String),
    UnknownKey(String),
    UnclosedParen,
    UnexpectedEnd,
}

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExprError::BadAtom(a) => write!(f, "看不懂的条件：{a}"),
            ExprError::UnknownKey(k) => write!(f, "未知的能力键：{k}"),
            ExprError::UnclosedParen => write!(f, "括号没闭合"),
            ExprError::UnexpectedEnd => write!(f, "表达式不完整"),
        }
    }
}

impl std::error::Error for ExprError {}

fn tokenize(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<Tok>| {
        if cur.is_empty() {
            return;
        }
        let word = std::mem::take(cur);
        out.push(match word.to_ascii_uppercase().as_str() {
            "AND" => Tok::And,
            "OR" => Tok::Or,
            "NOT" => Tok::Not,
            _ => Tok::Atom(word),
        });
    };
    for ch in s.chars() {
        match ch {
            '(' => {
                flush(&mut cur, &mut out);
                out.push(Tok::LParen);
            }
            ')' => {
                flush(&mut cur, &mut out);
                out.push(Tok::RParen);
            }
            c if c.is_whitespace() => flush(&mut cur, &mut out),
            c => cur.push(c),
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn eval_atom(atom: &str, caps: &Caps) -> Result<bool, ExprError> {
    let lower = atom.to_ascii_lowercase();
    if let Some(tag) = lower.strip_prefix("tag:") {
        return Ok(caps.has_tag(tag));
    }
    if let Some(sw) = lower.strip_prefix("sw:") {
        return Ok(caps.has_software(sw));
    }
    if let Some((k, v)) = atom.split_once('=') {
        let actual = caps.get(k).ok_or_else(|| ExprError::UnknownKey(k.to_string()))?;
        return Ok(actual.eq_ignore_ascii_case(v));
    }
    Err(ExprError::BadAtom(atom.to_string()))
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn parse_or(&mut self, caps: &Caps) -> Result<bool, ExprError> {
        let mut v = self.parse_and(caps)?;
        while matches!(self.peek(), Some(Tok::Or)) {
            self.pos += 1;
            let r = self.parse_and(caps)?;
            v = v || r;
        }
        Ok(v)
    }

    fn parse_and(&mut self, caps: &Caps) -> Result<bool, ExprError> {
        let mut v = self.parse_not(caps)?;
        while matches!(self.peek(), Some(Tok::And)) {
            self.pos += 1;
            let r = self.parse_not(caps)?;
            v = v && r;
        }
        Ok(v)
    }

    fn parse_not(&mut self, caps: &Caps) -> Result<bool, ExprError> {
        if matches!(self.peek(), Some(Tok::Not)) {
            self.pos += 1;
            return Ok(!self.parse_not(caps)?);
        }
        self.parse_primary(caps)
    }

    fn parse_primary(&mut self, caps: &Caps) -> Result<bool, ExprError> {
        match self.peek() {
            Some(Tok::LParen) => {
                self.pos += 1;
                let v = self.parse_or(caps)?;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    return Err(ExprError::UnclosedParen);
                }
                self.pos += 1;
                Ok(v)
            }
            Some(Tok::Atom(a)) => {
                let v = eval_atom(a, caps)?;
                self.pos += 1;
                Ok(v)
            }
            _ => Err(ExprError::UnexpectedEnd),
        }
    }
}

/// 求值能力表达式，例如 `os=windows AND tag:ansys AND NOT tag:sim`。
///
/// 空表达式恒为真（等价于"任意节点"）。
pub fn matches(expr: &str, caps: &Caps) -> Result<bool, ExprError> {
    let expr = expr.trim();
    // "*" / "any"：不限，谁在线谁来
    if expr.is_empty() || expr == "*" || expr.eq_ignore_ascii_case("any") {
        return Ok(true);
    }
    let toks = tokenize(expr);
    if toks.is_empty() {
        return Ok(true);
    }
    let mut p = Parser { toks: &toks, pos: 0 };
    let v = p.parse_or(caps)?;
    if p.pos != toks.len() {
        return Err(ExprError::UnexpectedEnd);
    }
    Ok(v)
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;

    fn win() -> Caps {
        Caps {
            os: "windows".into(),
            arch: "x64".into(),
            tags: vec!["dev".into(), "desk".into()],
            software: [("ansys".to_string(), "2024R2".to_string())].into_iter().collect(),
            cpu: 8,
            commands: vec!["shell".to_string()],
        }
    }

    fn pi() -> Caps {
        Caps {
            os: "linux".into(),
            arch: "aarch64".into(),
            tags: vec!["rpi".into(), "arm".into()],
            software: Default::default(),
            cpu: 4,
            commands: vec!["shell".to_string()],
        }
    }

    #[test]
    fn empty_expr_matches_everything() {
        assert!(matches("", &win()).unwrap());
        assert!(matches("   ", &pi()).unwrap());
    }

    #[test]
    fn star_matches_everything() {
        assert!(matches("*", &win()).unwrap());
        assert!(matches("*", &pi()).unwrap());
        assert!(matches("ANY", &pi()).unwrap());
    }

    #[test]
    fn simple_and() {
        assert!(matches("os=windows AND tag:dev", &win()).unwrap());
        assert!(!matches("os=windows AND tag:rpi", &win()).unwrap());
    }

    #[test]
    fn case_insensitive() {
        assert!(matches("OS=Windows and TAG:Dev", &win()).unwrap());
    }

    #[test]
    fn not_and_or() {
        assert!(matches("NOT tag:sim", &win()).unwrap());
        assert!(matches("os=linux AND (tag:rpi OR tag:jetson)", &pi()).unwrap());
        assert!(!matches("os=linux AND (tag:jetson OR tag:rpi) AND NOT tag:arm", &pi()).unwrap());
    }

    #[test]
    fn software() {
        assert!(matches("sw:ansys", &win()).unwrap());
        assert!(!matches("sw:ansys", &pi()).unwrap());
    }

    #[test]
    fn errors_are_loud() {
        assert_eq!(matches("foo", &win()), Err(ExprError::BadAtom("foo".into())));
        assert_eq!(matches("cpu=8", &win()), Err(ExprError::UnknownKey("cpu".into())));
        assert_eq!(matches("os=windows AND", &win()), Err(ExprError::UnexpectedEnd));
        assert_eq!(matches("(os=windows", &win()), Err(ExprError::UnclosedParen));
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha256_hex(b"abc").len(), 64);
    }

    #[test]
    fn ts_is_millisecond_precise() {
        // 时间戳只保留毫秒：f64 的 17 位小数过 JSON 后不保证位级一致，
        // 而毫秒已经远超我们需要的精度。
        let e = Envelope::new("t", "", serde_json::json!({}));
        let ms = (e.ts * 1000.0).round();
        assert!((e.ts * 1000.0 - ms).abs() < 1e-6, "ts 不是毫秒的整数倍：{}", e.ts);
    }

    #[test]
    fn envelope_roundtrip() {
        let e = Envelope::new("job.dispatch", "J-001", serde_json::json!({ "cmd": "make -j4" }));
        let s = serde_json::to_string(&e).unwrap();
        let back: Envelope = serde_json::from_str(&s).unwrap();
        assert_eq!(e, back);
        assert!(s.contains("\"type\":\"job.dispatch\""));
        assert!(s.contains("\"corr_id\":\"J-001\""));
    }
}






