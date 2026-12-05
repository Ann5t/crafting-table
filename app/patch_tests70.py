# -*- coding: utf-8 -*-
"""并发与异常路径的 hub 测试。"""

path = r"crates\nexus-hub\tests\hub.rs"
src = open(path, encoding="utf-8").read()

anchor = "#[tokio::test]\nasync fn dispatch_by_node_id() {"
assert anchor in src

tests = '''#[tokio::test]
async fn many_jobs_in_flight_are_all_tracked() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    // 一次派 30 个：都要登记、都要送到节点、结果都要落到对应的任务上
    let mut ids = Vec::new();
    for i in 0..30 {
        let id = nexus_hub::dispatch(&hub, "tag:wsl", &format!("echo {i}")).unwrap();
        ids.push(id);
    }
    let mut seen = std::collections::HashSet::new();
    for _ in 0..30 {
        let env = node.next().await.expect("应当收到 dispatch");
        assert!(seen.insert(env.corr_id.clone()), "同一个任务不该派两次");
        node.send(Envelope::new(
            "step.result",
            &env.corr_id,
            json!({ "exit_code": 0, "duration_s": 0.05, "artifacts": [] }),
        ))
        .await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;

    let s = hub.lock().unwrap();
    assert_eq!(s.jobs.len(), 30);
    for id in &ids {
        let j = s.jobs.get(id).expect("任务应当还在");
        assert_eq!(j.status, "ok", "{} 的状态是 {}", id, j.status);
    }
    assert_eq!(seen.len(), 30, "30 个任务都要送达");
}

#[tokio::test]
async fn results_for_unknown_jobs_are_ignored() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch(&hub, "tag:wsl", "echo hi").unwrap();
    let _ = node.next().await.unwrap();

    // 伪造一条不存在任务的结果：不能 panic、不能污染别的任务
    node.send(Envelope::new(
        "step.result",
        "J-999",
        json!({ "exit_code": 0, "duration_s": 0.0, "artifacts": [] }),
    ))
    .await;
    node.send(Envelope::new(
        "step.result",
        &id,
        json!({ "exit_code": 0, "duration_s": 0.1, "artifacts": [] }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let s = hub.lock().unwrap();
    assert_eq!(s.jobs[&id].status, "ok");
    assert!(!s.jobs.contains_key("J-999"), "不存在的任务不该被凭空创建");
}

#[tokio::test]
async fn repeated_cancel_is_harmless() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch(&hub, "tag:wsl", "sleep 60").unwrap();
    let _ = node.next().await.unwrap();

    assert!(nexus_hub::cancel(&hub, &id));
    // 连按三次取消：不该重复发通知、不该把状态改坏
    assert!(!nexus_hub::cancel(&hub, &id));
    assert!(!nexus_hub::cancel(&hub, &id));
    let s = hub.lock().unwrap();
    assert_eq!(s.jobs[&id].status, "cancelled");
}

#[tokio::test]
async fn dispatch_after_stop_is_refused() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    nexus_hub::stop(&hub);
    let err = nexus_hub::dispatch(&hub, "tag:wsl", "echo hi").unwrap_err();
    assert!(err.contains("E_STOPPED"), "{err}");
    // 节点不该收到任何 dispatch
    assert!(tokio::time::timeout(Duration::from_millis(200), node.next())
        .await
        .unwrap_or(None)
        .is_none());
}

#[tokio::test]
async fn node_disconnect_marks_running_job() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch(&hub, "tag:wsl", "long job").unwrap();
    let _ = node.next().await.unwrap();

    drop(node);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let s = hub.lock().unwrap();
    assert!(!s.nodes["T1"].online, "断开后节点应标离线");
    assert!(
        s.jobs[&id].status == "running" || s.jobs[&id].status == "failed",
        "任务状态应当是 running（等超时）或 failed，实际 {}",
        s.jobs[&id].status
    );
}

'''

src = src.replace(anchor, tests + anchor, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
