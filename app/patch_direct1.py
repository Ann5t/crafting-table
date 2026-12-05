# -*- coding: utf-8 -*-
"""点对点直传（D-04 的"数据不经 hub 中转"）。

接收方开一个临时监听端口，发送方直连过去，hub 只在中间传话。
"""

agent_path = r"crates\nexus-agent\src\lib.rs"
src = open(agent_path, encoding="utf-8").read()

# 1) 直传的两个函数（放在 read_file 之前）
anchor = "fn read_file(path: &str, max_bytes: usize) -> std::io::Result<Vec<u8>> {"
assert anchor in src

funcs = '''/// 接收方：开端口、等一条连接、收完校验再改名。
///
/// 返回监听端口，由调用方立刻回报 hub；真正收数据在后台跑。
async fn recv_direct(
    tx: mpsc::UnboundedSender<String>,
    cid: String,
    path: String,
    expect_sha: String,
    total_bytes: u64,
) {
    let listener = match tokio::net::TcpListener::bind("0.0.0.0:0").await {
        Ok(l) => l,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.ready",
                &cid,
                json!({ "ok": false, "error": e.to_string() }),
            )));
            return;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let _ = tx.send(line(&Envelope::new(
        "file.recv.ready",
        &cid,
        json!({ "ok": true, "port": port }),
    )));

    // 只等一条连接；超时就放弃，免得端口一直挂着
    let accept = tokio::time::timeout(Duration::from_secs(120), listener.accept()).await;
    let mut stream = match accept {
        Ok(Ok((s, _))) => s,
        Ok(Err(e)) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.done",
                &cid,
                json!({ "ok": false, "error": e.to_string() }),
            )));
            return;
        }
        Err(_) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.done",
                &cid,
                json!({ "ok": false, "error": "等发送方超时（120 秒）" }),
            )));
            return;
        }
    };

    let part = format!("{path}.direct");
    let mut file = match tokio::fs::File::create(&part).await {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.done",
                &cid,
                json!({ "ok": false, "error": e.to_string() }),
            )));
            return;
        }
    };
    let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
    let mut got: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                got += n as u64;
                sha2::Digest::update(&mut hasher, &buf[..n]);
                if tokio::io::AsyncWriteExt::write_all(&mut file, &buf[..n]).await.is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = tokio::io::AsyncWriteExt::flush(&mut file).await;
    let digest: String = sha2::Digest::finalize(hasher)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let ok_sha = expect_sha.is_empty() || digest == expect_sha;
    let ok_size = total_bytes == 0 || got == total_bytes;
    if ok_sha && ok_size {
        if std::path::Path::new(&path).exists() {
            let _ = std::fs::remove_file(&path);
        }
        match std::fs::rename(&part, &path) {
            Ok(_) => {
                let _ = tx.send(line(&Envelope::new(
                    "file.recv.done",
                    &cid,
                    json!({ "ok": true, "bytes": got, "sha256": digest, "name": path }),
                )));
            }
            Err(e) => {
                let _ = tx.send(line(&Envelope::new(
                    "file.recv.done",
                    &cid,
                    json!({ "ok": false, "error": e.to_string() }),
                )));
            }
        }
    } else {
        let _ = std::fs::remove_file(&part);
        let _ = tx.send(line(&Envelope::new(
            "file.recv.done",
            &cid,
            json!({
                "ok": false,
                "error": if ok_sha {
                    format!("字节数不对：收到 {got}，期望 {total_bytes}")
                } else {
                    format!("校验不通过：{digest}")
                },
            }),
        )));
    }
}

/// 发送方：直连对端端口，把文件流过去。
async fn send_direct(
    tx: mpsc::UnboundedSender<String>,
    cid: String,
    host: String,
    port: u16,
    path: String,
) -> std::io::Result<u64> {
    let data = tokio::fs::read(&path).await?;
    let mut stream = tokio::net::TcpStream::connect((host.as_str(), port)).await?;
    tokio::io::AsyncWriteExt::write_all(&mut stream, &data).await?;
    tokio::io::AsyncWriteExt::shutdown(&mut stream).await?;
    let _ = tx.send(line(&Envelope::new(
        "file.send.done",
        &cid,
        json!({ "ok": true, "bytes": data.len() }),
    )));
    Ok(data.len() as u64)
}

fn read_file(path: &str, max_bytes: usize) -> std::io::Result<Vec<u8>> {'''

src = src.replace(anchor, funcs, 1)

# 2) 消息分发：file.recv.prepare / file.send.direct
old_pull = '                "file.pull" => {'
new_pull = '''                "file.recv.prepare" => {
                    let path = env
                        .payload
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let sha = env
                        .payload
                        .get("sha256")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let total = env.payload.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
                    let cid = env.corr_id.clone();
                    let tx2 = tx.clone();
                    tokio::spawn(async move { recv_direct(tx2, cid, path, sha, total).await });
                }
                "file.send.direct" => {
                    let host = env
                        .payload
                        .get("host")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let port = env.payload.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                    let path = env
                        .payload
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let cid = env.corr_id.clone();
                    let tx2 = tx.clone();
                    tokio::spawn(async move {
                        if let Err(e) = send_direct(tx2.clone(), cid.clone(), host, port, path).await {
                            let _ = tx2.send(line(&Envelope::new(
                                "file.send.done",
                                &cid,
                                json!({ "ok": false, "error": e.to_string() }),
                            )));
                        }
                    });
                }
                "file.pull" => {'''
assert old_pull in src
src = src.replace(old_pull, new_pull, 1)

open(agent_path, "w", encoding="utf-8", newline="").write(src)
print("ok")
