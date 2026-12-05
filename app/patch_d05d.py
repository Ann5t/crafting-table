# -*- coding: utf-8 -*-
"""去掉调试输出，补日志追读的单元测试。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) 去掉 eprintln
old = """    let text = String::from_utf8_lossy(&chunk[..=last_nl]).to_string();
    eprintln!(
        "[pump] {cid} from={from} bytes={} lines={}",
        data.len(),
        text.lines().count()
    );"""
new = """    let text = String::from_utf8_lossy(&chunk[..=last_nl]).to_string();"""
assert old in src
src = src.replace(old, new, 1)

# 2) 测试
assert "mod log_tests" not in src
src += '''
#[cfg(test)]
mod log_tests {
    use super::*;

    fn job(name: &str) -> String {
        let id = format!("test-{name}");
        let _ = std::fs::remove_file(log_path(&id));
        let _ = std::fs::remove_file(journal_path(&id));
        id
    }

    #[tokio::test]
    async fn drain_sends_complete_lines_and_keeps_partial() {
        let id = job("drain");
        std::fs::write(log_path(&id), "one\\ntwo\\nthr").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        let from = drain_log(&id, &tx, 0);
        let a = rx.recv().await.unwrap();
        let b = rx.recv().await.unwrap();
        let va: serde_json::Value = serde_json::from_str(a.trim()).unwrap();
        let vb: serde_json::Value = serde_json::from_str(b.trim()).unwrap();
        assert_eq!(va["payload"]["line"], "one");
        assert_eq!(vb["payload"]["line"], "two");
        assert!(rx.try_recv().is_err(), "半行不能发出去");
        assert_eq!(from, 8, "两个完整行共 8 字节");

        // 补上剩下的半行，从 from 继续读
        std::fs::write(log_path(&id), "one\\ntwo\\nthree\\n").unwrap();
        let from2 = drain_log(&id, &tx, from);
        let c = rx.recv().await.unwrap();
        let vc: serde_json::Value = serde_json::from_str(c.trim()).unwrap();
        assert_eq!(vc["payload"]["line"], "three");
        assert_eq!(from2, 14);
    }

    #[tokio::test]
    async fn exit_marker_is_filtered_and_readable() {
        let id = job("marker");
        std::fs::write(log_path(&id), "hello\\n__NEXUS_EXIT:7\\n").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        drain_log(&id, &tx, 0);
        let msg = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
        assert_eq!(v["payload"]["line"], "hello");
        assert!(rx.try_recv().is_err(), "退出码标记不该展示给用户");
        assert_eq!(read_exit_code(&id), 7, "但重连时要能读出来");
    }

    #[test]
    fn journal_roundtrip() {
        let id = job("journal");
        save_journal(&id, 4242, "echo hi", 12);
        let all = load_journals();
        let (_, j) = all.iter().find(|(c, _)| c == &id).expect("应当能读回来");
        assert_eq!(j["pid"], 4242);
        assert_eq!(j["offset"], 12);
        assert_eq!(j["cmd"], "echo hi");
        let _ = std::fs::remove_file(journal_path(&id));
    }
}
'''

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
