# -*- coding: utf-8 -*-
"""同一个目标路径上两个传输抢着写时，要明确报错，而不是互相踩。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) idx 里存三行：sha / have / 最后更新时间
old = '''    let mut have: usize = 0;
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
    }'''
new = '''    let mut have: usize = 0;
    let mut same_file = true;
    let mut busy = false;
    if let Ok(txt) = std::fs::read_to_string(&idx) {
        let mut lines = txt.lines();
        let recorded = lines.next().unwrap_or("").trim().to_string();
        have = lines
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let updated: f64 = lines
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0.0);
        if !recorded.is_empty() && !expect_sha.is_empty() && recorded != expect_sha {
            // 换了文件：如果另一条传输刚还在写，就别抢；超过 2 分钟算它已经死了
            if have > 0 && now_secs() - updated < 120.0 {
                busy = true;
            } else {
                same_file = false;
                have = 0;
            }
        } else if recorded.is_empty() {
            have = 0;
        }
    }
    if busy {
        return Err(std::io::Error::other(
            "这个路径正在被另一条传输写入（内容不同），等它结束或换个路径",
        ));
    }'''
assert old in src, "idx 解析没匹配"
src = src.replace(old, new, 1)

# 2) 每片都更新时间
old = '''    have = seq + 1;
    std::fs::write(&idx, format!("{expect_sha}\\n{have}\\n"))?;'''
new = '''    have = seq + 1;
    std::fs::write(
        &idx,
        format!("{expect_sha}\\n{have}\\n{:.3}\\n", now_secs()),
    )?;'''
assert old in src, "idx 写入没匹配"
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
