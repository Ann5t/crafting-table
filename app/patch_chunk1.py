# -*- coding: utf-8 -*-
"""D-04：分片传输（按 seq 追加，重复的块直接跳过 —— 这就是断点续传）。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) 分片写入辅助函数（放在 read_file 之前）
old = "fn read_file(path: &str, max_bytes: usize) -> std::io::Result<Vec<u8>> {"
new = '''/// 分片写入：第 seq 块追加到 `<path>.part`，最后一块校验后改名。
///
/// 重复的块会被跳过（返回 already=true），所以连接断了重传整个文件也能接着走。
fn write_chunk(
    path: &str,
    seq: usize,
    total: usize,
    expect_sha: &str,
    data: &[u8],
) -> std::io::Result<(usize, bool)> {
    let part = format!("{path}.part");
    let idx = format!("{path}.part.idx");
    let mut have: usize = std::fs::read_to_string(&idx)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    if seq < have {
        return Ok((have, true)); // 这块已经有了
    }
    if seq > have {
        return Err(std::io::Error::other(format!(
            "分片乱序：期望 {have}，收到 {seq}"
        )));
    }
    if let Some(parent) = std::path::Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&part)?;
    f.write_all(data)?;
    f.flush()?;
    have = seq + 1;
    std::fs::write(&idx, have.to_string())?;

    if have == total {
        let all = std::fs::read(&part)?;
        let got = nexus_protocol::sha256_hex(&all);
        if !expect_sha.is_empty() && got != expect_sha {
            let _ = std::fs::remove_file(&part);
            let _ = std::fs::remove_file(&idx);
            return Err(std::io::Error::other(format!(
                "整文件校验不通过：{got} != {expect_sha}"
            )));
        }
        if std::path::Path::new(path).exists() {
            let _ = std::fs::remove_file(path);
        }
        std::fs::rename(&part, path)?;
        let _ = std::fs::remove_file(&idx);
    }
    Ok((have, false))
}

fn read_file(path: &str, max_bytes: usize) -> std::io::Result<Vec<u8>> {'''
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
