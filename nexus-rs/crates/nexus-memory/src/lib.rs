//! 记忆：就是一堆 markdown 文件。
//!
//! 为什么不用数据库：记忆是要被**看**、被**改**、被 **git 同步**的东西。
//! 一个 `global.md` 能直接打开读，比任何 schema 都可靠。
//!
//! 文件格式：
//! ```text
//! ---
//! title: 用户偏好
//! scope: global
//! ---
//!
//! - 喜欢直接给结论
//! ```

mod scrub;
pub use scrub::{Redacted, scrub};

/// 这句话值不值得记住？
///
/// 只看"有没有长期有效的信号词"。宁可漏，不可错——问一句"要不要记"
/// 比自作主张写进记忆要安全得多。
pub fn should_distill(text: &str) -> bool {
    let t = text.trim();
    if t.len() < 4 || t.len() > 200 {
        return false;
    }
    // 命令和提问不沉淀
    if t.starts_with(char::is_whitespace) || t.starts_with('$') || t.ends_with('?') || t.ends_with('？') {
        return false;
    }
    const MARKERS: [&str; 12] = [
        "以后", "永远", "总是", "统一用", "别再", "不要再", "都要", "我喜欢", "我不喜欢",
        "记得", "约定", "默认用",
    ];
    MARKERS.iter().any(|m| t.contains(m))
}

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, PartialEq)]
pub struct Meta {
    pub name: String,
    pub title: String,
    pub scope: String,
    pub updated: f64,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    pub meta: Meta,
    pub body: String,
}

pub struct Memory {
    root: PathBuf,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn mtime(path: &Path) -> f64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 解析 front-matter。没有就当成纯正文。
fn parse(name: &str, text: &str, updated: f64, bytes: u64) -> Doc {
    let mut title = name.to_string();
    let mut scope = "global".to_string();
    let mut body = text.to_string();

    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        let head = &rest[..end];
        for line in head.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let v = v.trim();
                match k.trim() {
                    "title" => title = v.to_string(),
                    "scope" => scope = v.to_string(),
                    _ => {}
                }
            }
        }
        body = rest[end + 4..].trim_start_matches('\n').to_string();
    }

    Doc {
        meta: Meta {
            name: name.to_string(),
            title,
            scope,
            updated,
            bytes,
        },
        body,
    }
}

fn render(title: &str, scope: &str, body: &str) -> String {
    format!("---\ntitle: {title}\nscope: {scope}\n---\n\n{}\n", body.trim_end())
}

impl Memory {
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, name: &str) -> Result<PathBuf, String> {
        if !valid_name(name) {
            return Err(format!("非法记忆名：{name}"));
        }
        Ok(self.root.join(format!("{name}.md")))
    }

    pub fn list(&self) -> Vec<Meta> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(&self.root) else {
            return out;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let bytes = text.len() as u64;
            out.push(parse(name, &text, mtime(&path), bytes).meta);
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn get(&self, name: &str) -> Result<Doc, String> {
        let path = self.path(name)?;
        let text = fs::read_to_string(&path).map_err(|e| format!("读不到 {name}：{e}"))?;
        Ok(parse(name, &text, mtime(&path), text.len() as u64))
    }

    pub fn put(&self, name: &str, title: &str, scope: &str, body: &str) -> Result<Meta, String> {
        // 写入前先脱敏：密钥不该进记忆
        let clean = scrub(body);
        let path = self.path(name)?;
        let tmp = self.root.join(format!("{name}.md.tmp"));
        fs::write(&tmp, render(title, scope, &clean.text)).map_err(|e| e.to_string())?;
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        self.get(name).map(|d| d.meta)
    }

    pub fn delete(&self, name: &str) -> Result<bool, String> {
        let path = self.path(name)?;
        if !path.exists() {
            return Ok(false);
        }
        fs::remove_file(&path).map_err(|e| e.to_string())?;
        Ok(true)
    }

    pub fn search(&self, q: &str) -> Vec<Meta> {
        let q = q.to_lowercase();
        self.list()
            .into_iter()
            .filter(|m| {
                m.title.to_lowercase().contains(&q)
                    || m.name.to_lowercase().contains(&q)
                    || self
                        .get(&m.name)
                        .map(|d| d.body.to_lowercase().contains(&q))
                        .unwrap_or(false)
            })
            .collect()
    }

    /// "记住 xxx" 的落点：往指定记忆里补一条，重复的跳过。
    pub fn append(&self, name: &str, line: &str) -> Result<Meta, String> {
        let (title, scope, mut body) = match self.get(name) {
            Ok(d) => (d.meta.title, d.meta.scope, d.body),
            Err(_) => ("全局记忆".to_string(), "global".to_string(), String::new()),
        };
        let clean = scrub(line);
        let item = format!("- {}", clean.text.trim());
        if !body.lines().any(|l| l.trim() == item) {
            if !body.is_empty() && !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str(&item);
            body.push('\n');
        }
        self.put(name, &title, &scope, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir() -> PathBuf {
        let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.push("target");
        p.push("memtest");
        p.push(format!(
            "d-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        p
    }

    #[test]
    fn put_get_list_delete_roundtrip() {
        let dir = tmp_dir();
        let m = Memory::open(&dir).unwrap();

        m.put("global", "用户偏好", "global", "- 喜欢直接给结论").unwrap();
        let d = m.get("global").unwrap();
        assert_eq!(d.meta.title, "用户偏好");
        assert_eq!(d.meta.scope, "global");
        assert!(d.body.contains("喜欢直接给结论"));

        let all = m.list();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "global");

        assert!(m.delete("global").unwrap());
        assert!(!m.delete("global").unwrap());
        assert!(m.list().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn distillation_is_conservative() {
        assert!(should_distill("以后都用中文回答"));
        assert!(should_distill("默认用 pnpm，不要用 npm"));
        assert!(should_distill("我喜欢先看结论"));
        assert!(!should_distill("今天天气怎么样？"), "提问不沉淀");
        assert!(!should_distill("跑 echo hi"), "命令不沉淀");
        assert!(!should_distill("嗯"), "太短");
        assert!(!should_distill(&"很长的一段话".repeat(60)), "太长");
    }

    #[test]
    fn append_is_idempotent() {
        let dir = tmp_dir();
        let m = Memory::open(&dir).unwrap();
        m.append("global", "用中文回答").unwrap();
        m.append("global", "用中文回答").unwrap();
        let body = m.get("global").unwrap().body;
        assert_eq!(body.matches("用中文回答").count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_path_traversal() {
        let dir = tmp_dir();
        let m = Memory::open(&dir).unwrap();
        assert!(m.get("../secret").is_err());
        assert!(m.put("a/b", "x", "global", "y").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_hits_body() {
        let dir = tmp_dir();
        let m = Memory::open(&dir).unwrap();
        m.put("proj-nexus", "Nexus 项目", "project", "- 用 Rust 写 daemon").unwrap();
        m.put("global", "用户偏好", "global", "- 早睡").unwrap();
        let hit = m.search("rust");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].name, "proj-nexus");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_file_without_front_matter_still_reads() {
        let dir = tmp_dir();
        let m = Memory::open(&dir).unwrap();
        fs::write(dir.join("notes.md"), "随手记的一句话\n").unwrap();
        let d = m.get("notes").unwrap();
        assert_eq!(d.meta.title, "notes");
        assert!(d.body.contains("随手记"));
        let _ = fs::remove_dir_all(&dir);
    }
}



