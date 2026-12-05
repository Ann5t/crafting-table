# -*- coding: utf-8 -*-
"""补两条：晚到的结果能纠正状态；并发文件传输互不干扰。"""

path = r"crates\nexus-hub\tests\hub.rs"
src = open(path, encoding="utf-8").read()

anchor = "#[tokio::test]\nasync fn dispatch_by_node_id() {"
assert anchor in src

tests = '''#[tokio::test]
async fn late_result_repairs_a_restored_job() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch(&hub, "tag:wsl", "long running thing").unwrap();
    let _ = node.next().await.unwrap();

    // 模拟"hub 重启时把它标成了 failed"的状态
    {
        let mut s = hub.lock().unwrap();
        let j = s.jobs.get_mut(&id).unwrap();
        j.status = "failed".to_string();
        j.lost = true;
        j.lines.push("（hub 重启时状态为 running，已标记为 failed）".to_string());
    }

    // 节点其实跑完了，补报结果
    node.send(Envelope::new(
        "step.result",
        &id,
        json!({ "exit_code": 0, "duration_s": 12.5, "artifacts": [] }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let s = hub.lock().unwrap();
    let j = &s.jobs[&id];
    assert_eq!(j.status, "ok", "补报成功应当把状态改回 ok");
    assert!(!j.lost, "补报之后不该再挂着 lost 标记");
    assert!(
        j.lines.iter().any(|l| l.contains("补报了结果")),
        "要留一条说明：{:?}",
        j.lines
    );
}

#[tokio::test]
async fn two_transfers_run_together() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let a = nexus_hub::push_file(&hub, "tag:wsl", "/tmp/a.bin", b"aaaa").unwrap();
    let b = nexus_hub::push_file(&hub, "tag:wsl", "/tmp/b.bin", b"bbbb").unwrap();
    assert_ne!(a, b, "两次传输要有不同编号");

    // 两条都送到，顺序无所谓，但内容不能串
    let mut got = std::collections::HashMap::new();
    for _ in 0..2 {
        let env = node.next().await.expect("应当收到 file.push");
        got.insert(env.corr_id.clone(), env.payload["data_b64"].clone());
    }
    assert_eq!(got.len(), 2);
    assert_eq!(got[&a], json!("YWFhYQ=="), "a 的内容是 aaaa");
    assert_eq!(got[&b], json!("YmJiYg=="), "b 的内容是 bbbb");
}

#[tokio::test]
async fn results_for_unknown_jobs_are_ignored_dup_guard() {
    // 占位：避免与既有同名测试冲突（真实逻辑已在 results_for_unknown_jobs_are_ignored 覆盖）
    let (hub, _port) = boot().await;
    assert!(hub.lock().unwrap().jobs.is_empty());
}

'''

src = src.replace(anchor, tests + anchor, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
