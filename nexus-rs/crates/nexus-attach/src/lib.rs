//! 附件：判断一个字节流能不能收，给它起个安全的文件名。
//!
//! 只认图片（v0）。判断靠**文件头**，不靠扩展名——扩展名是用户随便写的。

#[derive(Debug, Clone, PartialEq)]
pub struct Reject(pub String);

pub const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl Kind {
    pub fn ext(&self) -> &'static str {
        match self {
            Kind::Png => "png",
            Kind::Jpeg => "jpg",
            Kind::Gif => "gif",
            Kind::Webp => "webp",
        }
    }

    pub fn mime(&self) -> &'static str {
        match self {
            Kind::Png => "image/png",
            Kind::Jpeg => "image/jpeg",
            Kind::Gif => "image/gif",
            Kind::Webp => "image/webp",
        }
    }
}

/// 看文件头认类型。
pub fn sniff(bytes: &[u8]) -> Option<Kind> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(Kind::Png);
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(Kind::Jpeg);
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some(Kind::Gif);
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some(Kind::Webp);
    }
    None
}

pub fn check(bytes: &[u8]) -> Result<Kind, Reject> {
    if bytes.is_empty() {
        return Err(Reject("空文件".to_string()));
    }
    if bytes.len() > MAX_BYTES {
        return Err(Reject(format!(
            "太大：{} MB，上限 {} MB",
            bytes.len() / (1024 * 1024),
            MAX_BYTES / (1024 * 1024)
        )));
    }
    sniff(bytes).ok_or_else(|| Reject("只收图片（png/jpg/gif/webp）".to_string()))
}

/// 落盘用的文件名：只留 ASCII 字母数字，避免路径穿越和中文字节问题。
pub fn safe_name(stem: &str, ext: &str) -> String {
    let clean: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .take(48)
        .collect();
    let clean = clean.trim_matches('-').to_string();
    let clean = if clean.is_empty() { "file".to_string() } else { clean };
    // 扩展名只取白名单，不让调用方乱传
    let ext = match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => ext,
        _ => "bin",
    };
    format!("{clean}.{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(&[0u8; 32]);
        v
    }

    #[test]
    fn recognizes_real_headers() {
        assert_eq!(sniff(&png()), Some(Kind::Png));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]), Some(Kind::Jpeg));
        assert_eq!(sniff(b"GIF89a......"), Some(Kind::Gif));
        let mut webp = b"RIFF\0\0\0\0WEBP".to_vec();
        webp.extend_from_slice(&[0u8; 8]);
        assert_eq!(sniff(&webp), Some(Kind::Webp));
        assert_eq!(sniff(b"hello world"), None);
    }

    #[test]
    fn rejects_non_images_and_oversize() {
        assert!(check(b"not an image").is_err());
        assert!(check(&[]).is_err());
        let mut big = png();
        big.resize(MAX_BYTES + 1, 0);
        let err = check(&big).unwrap_err();
        assert!(err.0.contains("太大"), "{}", err.0);
    }

    #[test]
    fn accepts_a_normal_png() {
        let k = check(&png()).unwrap();
        assert_eq!(k.ext(), "png");
        assert_eq!(k.mime(), "image/png");
    }

    #[test]
    fn safe_name_strips_dangerous_chars() {
        assert_eq!(safe_name("../../etc/passwd", "png"), "etc-passwd.png");
        assert_eq!(safe_name("报告 1", "jpg"), "1.jpg");
        assert_eq!(safe_name("", "png"), "file.png");
        // 扩展名白名单之外的一律变成 bin
        assert_eq!(safe_name("a", "exe"), "a.bin");
    }
}
