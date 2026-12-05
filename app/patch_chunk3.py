# -*- coding: utf-8 -*-
"""重写分片测试（上一版把 total 写混了）。"""

import re

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

start = src.index("#[cfg(test)]\nmod chunk_tests {")
src = src[:start]

src += '''#[cfg(test)]
mod chunk_tests {
    use super::*;

    fn tmp(name: &str) -> String {
        let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.push("target");
        p.push("chunktest");
        let _ = std::fs::create_dir_all(&p);
        p.push(name);
        p.to_string_lossy().to_string()
    }

    fn clean(path: &str) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{path}.part"));
        let _ = std::fs::remove_file(format!("{path}.part.idx"));
    }

    #[test]
    fn chunks_are_appended_in_order() {
        let path = tmp("a.bin");
        clean(&path);
        let whole = b"hello world";
        let sha = nexus_protocol::sha256_hex(whole);

        // 三块：hello / wor / ld
        assert_eq!(write_chunk(&path, 0, 3, &sha, b"hello ").unwrap(), (1, false));
        assert_eq!(write_chunk(&path, 1, 3, &sha, b"wor").unwrap(), (2, false));
        // 重传场景：第 1 块又来了 → 跳过，不重复追加
        assert_eq!(write_chunk(&path, 1, 3, &sha, b"wor").unwrap(), (2, true));
        assert_eq!(write_chunk(&path, 2, 3, &sha, b"ld").unwrap().0, 3);

        assert_eq!(std::fs::read(&path).unwrap(), whole, "最终文件应当和原文件一致");
        assert!(!std::path::Path::new(&format!("{path}.part")).exists(), "临时文件应当收掉");
        clean(&path);
    }

    #[test]
    fn out_of_order_chunks_are_rejected() {
        let path = tmp("b.bin");
        clean(&path);
        let err = write_chunk(&path, 2, 3, "", b"x").unwrap_err();
        assert!(err.to_string().contains("乱序"), "{err}");
        clean(&path);
    }

    #[test]
    fn bad_whole_checksum_discards_the_file() {
        let path = tmp("c.bin");
        clean(&path);
        let err = write_chunk(&path, 0, 1, "deadbeef", b"abc").unwrap_err();
        assert!(err.to_string().contains("校验"), "{err}");
        assert!(!std::path::Path::new(&path).exists(), "坏文件不该留下");
        clean(&path);
    }
}
'''

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
