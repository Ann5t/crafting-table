use std::{
    ffi::OsStr,
    fs::{File, OpenOptions as HostOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use cap_std::fs::{Dir, File as WorkspaceFile, OpenOptions, Permissions};
use glob::{MatchOptions, Pattern};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const TEXT_LIMIT: usize = 512 * 1024;
const SEARCH_BYTES: usize = 24 * 1024 * 1024;
const SEARCH_ENTRIES: usize = 12_000;
const SEARCH_RESULTS: usize = 80;

pub(super) fn open_regular(dir: &Dir, path: impl AsRef<Path>) -> Result<WorkspaceFile> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(path, &options)?;
    ensure!(file.metadata()?.is_file(), "只能读取普通文件。");
    Ok(file)
}

pub(super) fn write_lock(spool: &Path) -> Result<File> {
    let lock = HostOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(spool.join(".workspace-write.lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn bytes(file: WorkspaceFile, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn text(bytes: Vec<u8>, limit: usize) -> Result<String> {
    ensure!(bytes.len() <= limit, "文件超出本工具的文本大小限制。");
    ensure!(!bytes.contains(&0), "该文件包含二进制数据。");
    String::from_utf8(bytes).context("该文件不是 UTF-8 文本。")
}

fn target<'a>(root: &Dir, path: &'a Path) -> Result<(Dir, &'a OsStr)> {
    let name = path.file_name().context("请指定文件名。")?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = root
        .open_dir(parent)
        .context("目标目录不存在或超出了授权范围。")?;
    Ok((dir, name))
}

fn permissions(dir: &Dir, name: &OsStr) -> Result<Option<Permissions>> {
    match dir.symlink_metadata(name) {
        Ok(metadata) => {
            ensure!(metadata.is_file(), "目标必须是普通文件。");
            Ok(Some(metadata.permissions()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn save(
    dir: &Dir,
    name: &OsStr,
    content: &str,
    previous: Option<Permissions>,
    expected: Option<&str>,
) -> Result<()> {
    let temp = format!(".ct-write-{}.tmp", Uuid::new_v4());
    let mut staged = dir.open_with(&temp, OpenOptions::new().write(true).create_new(true))?;
    let committed = (|| -> Result<()> {
        staged.write_all(content.as_bytes())?;
        if let Some(permissions) = previous.as_ref() {
            staged.set_permissions(permissions.clone())?;
        }
        staged.sync_all()?;
        drop(staged);
        if let Some(expected) = expected {
            ensure!(
                permissions(dir, name)?.is_some()
                    && text(bytes(open_regular(dir, name)?, TEXT_LIMIT)?, TEXT_LIMIT)? == expected,
                "文件已经变更，请重新读取后再应用补丁。"
            );
        }
        if previous.is_some() {
            dir.rename(&temp, dir, name)?;
        } else {
            dir.hard_link(&temp, dir, name)?;
        }
        Ok(())
    })();
    let _ = dir.remove_file(&temp);
    committed.context("无法保存工作目录中的文件")
}

pub(super) fn write(root: &Dir, path: &Path, content: &str, replace: bool) -> Result<()> {
    ensure!(
        content.len() <= super::FILE_BYTES,
        "单次写入最多 32 KiB 文本。"
    );
    ensure!(!content.contains('\0'), "写入内容必须是文本。");
    let (dir, name) = target(root, path)?;
    let previous = permissions(&dir, name)?;
    ensure!(
        replace || previous.is_none(),
        "文件已存在，替换需明确指定 replace。"
    );
    save(&dir, name, content, previous, None)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PatchInput {
    pub(super) path: String,
    pub(super) edits: Vec<Edit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    old_text: String,
    new_text: String,
}

pub(super) fn patch(root: &Dir, input: &PatchInput) -> Result<Value> {
    let path = Path::new(super::relative(&input.path)?);
    let (dir, name) = target(root, path)?;
    let previous = permissions(&dir, name)?.context("要编辑的文件不存在。")?;
    let original = text(bytes(open_regular(&dir, name)?, TEXT_LIMIT)?, TEXT_LIMIT)?;
    let changed = apply_edits(&original, &input.edits)?;
    save(&dir, name, &changed, Some(previous), Some(&original))?;
    Ok(json!({"path":path,"saved":true,"edits":input.edits.len(),"bytes":changed.len()}))
}

fn apply_edits(original: &str, edits: &[Edit]) -> Result<String> {
    ensure!(
        (1..=16).contains(&edits.len()),
        "一次补丁需要 1 到 16 段修改。"
    );
    let mut spans = Vec::with_capacity(edits.len());
    let mut size = original.len();
    for (index, edit) in edits.iter().enumerate() {
        let number = index + 1;
        let from = edit.old_text.as_str();
        let to = edit.new_text.as_str();
        ensure!(
            !from.is_empty() && !to.contains('\0'),
            "第 {number} 段的文本参数无效。"
        );
        let start = original
            .find(from)
            .with_context(|| format!("第 {number} 段原文已变更或不存在。"))?;
        ensure!(
            original.rfind(from) == Some(start),
            "第 {number} 段原文出现多次，请扩大上下文。"
        );
        size = size.saturating_add(to.len()).saturating_sub(from.len());
        spans.push((start, start + from.len(), to));
    }
    spans.sort_unstable_by_key(|span| span.0);
    ensure!(
        spans.windows(2).all(|spans| spans[0].1 <= spans[1].0),
        "补丁的原文范围重叠。"
    );
    ensure!(size <= TEXT_LIMIT, "补丁后的文件超过 512 KiB。");
    let mut result = String::with_capacity(size);
    let mut copied = 0;
    for (start, end, replacement) in spans {
        result.push_str(&original[copied..start]);
        result.push_str(replacement);
        copied = end;
    }
    result.push_str(&original[copied..]);
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchInput {
    #[serde(default = "super::current_directory")]
    path: String,
    glob: Option<String>,
    query: Option<String>,
    #[serde(default)]
    regex: bool,
    #[serde(default = "case_sensitive_default")]
    case_sensitive: bool,
}

fn case_sensitive_default() -> bool {
    true
}

pub(super) fn search(root: &Dir, input: SearchInput, stopped: &dyn Fn() -> bool) -> Result<Value> {
    let path = Path::new(super::relative(&input.path)?);
    let dir = root.open_dir(path).context("无法打开搜索目录。")?;
    let glob = input
        .glob
        .map(|pattern| {
            ensure!(
                !pattern.is_empty() && pattern.len() <= 512,
                "路径模式需包含 1 到 512 字节。"
            );
            Pattern::new(&pattern).context("路径通配模式无效。")
        })
        .transpose()?;
    let query = input
        .query
        .map(|pattern| {
            ensure!(
                !pattern.is_empty() && pattern.len() <= 512,
                "搜索词需包含 1 到 512 字节。"
            );
            let pattern = if input.regex {
                pattern
            } else {
                regex::escape(&pattern)
            };
            RegexBuilder::new(&pattern)
                .case_insensitive(!input.case_sensitive)
                .size_limit(128 * 1024)
                .build()
                .context("正文搜索表达式无效或过于复杂。")
        })
        .transpose()?;
    ensure!(
        query.is_some() || glob.is_some(),
        "请输入正文或路径搜索条件。"
    );
    let mut scan = Search {
        path,
        glob,
        query,
        stopped,
        entries: 0,
        bytes: 0,
        skipped: 0,
        results: Vec::new(),
        truncated: false,
    };
    scan.walk(&dir, &mut PathBuf::new(), 0)?;
    scan.results
        .sort_by(|a, b| match a["path"].as_str().cmp(&b["path"].as_str()) {
            std::cmp::Ordering::Equal => a["line"].as_u64().cmp(&b["line"].as_u64()),
            order => order,
        });
    Ok(json!({"matches":scan.results,"truncated":scan.truncated,"skipped":scan.skipped}))
}

struct Search<'a> {
    path: &'a Path,
    glob: Option<Pattern>,
    query: Option<Regex>,
    stopped: &'a dyn Fn() -> bool,
    entries: usize,
    bytes: usize,
    skipped: usize,
    results: Vec<Value>,
    truncated: bool,
}

impl Search<'_> {
    fn walk(&mut self, dir: &Dir, relative: &mut PathBuf, depth: usize) -> Result<()> {
        for entry in dir.entries()? {
            ensure!(!(self.stopped)(), "已停止本轮。");
            if self.entries == SEARCH_ENTRIES || self.results.len() == SEARCH_RESULTS {
                self.truncated = true;
                break;
            }
            self.entries += 1;
            let Ok(entry) = entry else {
                self.skipped += 1;
                continue;
            };
            let name = entry.file_name();
            let Some(label) = name.to_str() else {
                self.skipped += 1;
                continue;
            };
            if label == ".git" || (label.starts_with(".ct-write-") && label.ends_with(".tmp")) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                self.skipped += 1;
                continue;
            };
            relative.push(&name);
            if kind.is_dir() && depth < 32 {
                match dir.open_dir(&name) {
                    Ok(child) => self.walk(&child, relative, depth + 1)?,
                    Err(_) => self.skipped += 1,
                }
            } else if kind.is_dir() {
                self.skipped += 1;
            } else if kind.is_file()
                && self.glob.as_ref().is_none_or(|pattern| {
                    pattern.matches_path_with(
                        relative,
                        MatchOptions {
                            require_literal_separator: true,
                            ..MatchOptions::new()
                        },
                    )
                })
            {
                self.file(dir, &name, relative);
            }
            relative.pop();
            if self.truncated {
                break;
            }
        }
        Ok(())
    }

    fn file(&mut self, dir: &Dir, name: &OsStr, relative: &Path) {
        let path = self.path.join(relative);
        let path = path.strip_prefix(".").unwrap_or(&path);
        let Some(query) = &self.query else {
            self.results.push(json!({"path":path}));
            return;
        };
        let budget = SEARCH_BYTES - self.bytes;
        if budget == 0 {
            self.truncated = true;
            return;
        }
        let limit = TEXT_LIMIT.min(budget);
        let file = open_regular(dir, name).and_then(|file| {
            ensure!(
                file.metadata()?.len() <= limit as u64,
                "文件超出剩余搜索范围。"
            );
            Ok(file)
        });
        let Ok(file) = file else {
            self.skipped += 1;
            return;
        };
        let Ok(content) = bytes(file, limit) else {
            self.skipped += 1;
            return;
        };
        self.bytes += content.len().min(budget);
        let Ok(content) = text(content, limit) else {
            self.skipped += 1;
            return;
        };
        for (index, line) in content.lines().enumerate() {
            if let Some(found) = query.find(line) {
                let start = line.ceil_char_boundary(found.start().saturating_sub(72));
                let excerpt = line[start..].chars().take(240).collect::<String>();
                self.results
                    .push(json!({"path":path,"line":index + 1,"text":excerpt}));
                if self.results.len() == SEARCH_RESULTS {
                    self.truncated = true;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_preserve_line_endings_and_reject_ambiguous_or_stale_edits() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(folder.path(), cap_std::ambient_authority())?;
        let file = "进度.txt";
        root.write(file, "草案\r\n状态：待定\r\n完成\r\n")?;
        let edited = serde_json::from_value(json!({"path":file,"edits":[
            {"old_text":"状态：待定","new_text":"状态：已核对"},
            {"old_text":"草案","new_text":"正式"}
        ]}))?;
        patch(&root, &edited)?;
        assert_eq!(
            root.read_to_string(file)?,
            "正式\r\n状态：已核对\r\n完成\r\n"
        );
        assert!(patch(&root, &edited).is_err());
        assert!(
            apply_edits(
                "aaa",
                &[Edit {
                    old_text: "aa".into(),
                    new_text: "b".into()
                }]
            )
            .is_err()
        );
        assert_eq!(
            root.read_to_string(file)?,
            "正式\r\n状态：已核对\r\n完成\r\n"
        );
        Ok(())
    }
}
