# -*- coding: utf-8 -*-
"""给直传补一条真 TCP 往返测试。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

assert "mod direct_tests" not in src

src += '''
#[cfg(test)]
mod direct_tests {
    use super::*;

    fn tmp(name: &str) -> String {
        let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.push("target");
        p.push("directtest");
        let _ = std::fs::create_dir_all(&p);
        p.push(name);
        p.to_string_lossy().to_string()
    }

    /// 真的开一个端口、真的连过去、真的校验哈希。
    #[tokio::test]
    async fn direct_roundtrip_over_tcp() {
        let payload = b"direct-transfer-payload-0123456789".to_vec();
        let sha = nexus_protocol::sha256_hex(&payload);

        let src_path = tmp("src.bin");
        let dst_path = tmp("dst.bin");
        for p in [&src_path, &dst_path] {
            let _ = std::fs::remove_file(p);
        }
        std::fs::write(&src_path, &payload).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let recv_handle = tokio::spawn(recv_direct(
            tx,
            "C-RECV".to_string(),
            dst_path.clone(),
            sha.clone(),
            payload.len() as u64,
        ));

        // 第一条消息是 ready，里面有端口
        let first = rx.recv().await.expect("应当收到 ready");
        let v: serde_json::Value = serde_json::from_str(first.trim()).unwrap();
        assert_eq!(v["type"], "file.recv.ready");
        assert_eq!(v["payload"]["ok"], true);
        let port = v["payload"]["port"].as_u64().expect("要有端口") as u16;

        let (tx2, mut rx2) = mpsc::unbounded_channel::<String>();
        send_direct(
            tx2,
            "C-SEND".to_string(),
            "127.0.0.1".to_string(),
            port,
            src_path.clone(),
        )
        .await
        .expect("发送应当成功");

        let sent: serde_json::Value = serde_json::from_str(rx2.recv().await.unwrap().trim()).unwrap();
        assert_eq!(sent["type"], "file.send.done");
        assert_eq!(sent["payload"]["ok"], true);

        // 接收方收完会回一条 done
        let done = loop {
            let msg = rx.recv().await.expect("应当收到 done");
            let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
            if v["type"] == "file.recv.done" {
                break v;
            }
        };
        assert_eq!(done["payload"]["ok"], true, "{}", done);
        assert_eq!(std::fs::read(&dst_path).unwrap(), payload, "落地内容要和源文件一致");
        assert!(!std::path::Path::new(&format!("{dst_path}.direct")).exists(), "临时文件要收掉");
        recv_handle.await.unwrap();
    }

    #[tokio::test]
    async fn direct_recv_rejects_wrong_checksum() {
        let payload = b"abc".to_vec();
        let dst_path = tmp("bad.bin");
        let _ = std::fs::remove_file(&dst_path);
        let src_path = tmp("bad-src.bin");
        std::fs::write(&src_path, &payload).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(recv_direct(
            tx,
            "C-BAD".to_string(),
            dst_path.clone(),
            "deadbeef".to_string(),
            payload.len() as u64,
        ));
        let first = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(first.trim()).unwrap();
        let port = v["payload"]["port"].as_u64().unwrap() as u16;

        let (tx2, _rx2) = mpsc::unbounded_channel::<String>();
        send_direct(tx2, "C-S".into(), "127.0.0.1".into(), port, src_path)
            .await
            .unwrap();

        let done = loop {
            let msg = rx.recv().await.expect("应当收到 done");
            let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
            if v["type"] == "file.recv.done" {
                break v;
            }
        };
        assert_eq!(done["payload"]["ok"], false, "哈希不对必须判失败");
        assert!(!std::path::Path::new(&dst_path).exists(), "坏文件不该落地");
    }
}
'''

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
