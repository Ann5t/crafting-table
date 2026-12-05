# -*- coding: utf-8 -*-
"""分片续传必须绑定"同一个文件"：meta 里记整文件哈希，换了文件就重来。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

old = '''fn write_chunk(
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
    }'''

new = '''fn write_chunk(
    path: &str,
    seq: usize,
    total: usize,
    expect_sha: &str,
    data: &[u8],
) -> std::io::Result<(usize, bool)> {
    let part = format!("{path}.part");
    let idx = format!("{path}.part.idx");
    // idx 第一行是整文件哈希：换了文件就不能接着续，必须从头来。
    // 否则会把两个文件的分片拼在一起（最终校验虽然能拦住，但永远传不完）。
    let mut have: usize = 0;
    let mut same_file = true;
    if let Ok(txt) = std::fs::read_to_string(&idx) {
        let mut lines = txt.lines();
        let recorded = lines.next().unwrap_or("").trim().to_string();
        have = lines
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        if !recorded.is_empty() && !expect_sha.is_empty() && recorded != expect_sha {
            same_file = false;
            have = 0;
        } else if recorded.is_empty() {
            have = 0;
        }
    }
    if !same_file {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&idx);
    }
    if seq < have {
        return Ok((have, true)); // 这块已经有了
    }'''

assert old in src, "write_chunk 头没匹配"
src = src.replace(old, new, 1)

old2 = '''    have = seq + 1;
    std::fs::write(&idx, have.to_string())?;'''
new2 = '''    have = seq + 1;
    std::fs::write(&idx, format!("{expect_sha}\\n{have}\\n"))?;'''
assert old2 in src, "idx 写入没匹配"
src = src.replace(old2, new2, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
