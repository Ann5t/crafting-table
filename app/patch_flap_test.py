# -*- coding: utf-8 -*-
"""设备反复上下线时的状态一致性测试。"""

path = r"crates\nexus-hub\tests\hub.rs"
src = open(path, encoding="utf-8").read()

anchor = "#[tokio::test]\nasync fn dispatch_by_node_id() {"
assert anchor in src

tests = '''#[tokio::test]
async fn node_flapping_leaves_consistent_state() {
    let (hub, port) = boot().await;
    let mut completed = 0;

    for round in 0..6 {
        let mut node = FakeNode::connect(port, "FLAP", caps("linux", &["wsl"])).await;
        // 重连后应当能立刻派活
        let id = nexus_hub::dispatch(&hub, "tag:wsl", "echo hi").unwrap();
        let env = node.next().await.expect("重连后应当收到 dispatch");
        assert_eq!(env.corr_id, id, "第 {round} 轮派错了任务");

        if round % 2 == 0 {
            node.send(Envelope::new(
                "step.result",
                &id,
                json!({ "exit_code": 0, "duration_s": 0.01, "artifacts": [] }),
            ))
            .await;
            completed += 1;
        }
        // 另一半情况：任务还在跑就直接断线
        drop(node);
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    let s = hub.lock().unwrap();
    assert!(!s.nodes["FLAP"].online, "最后一轮断开后应标离线");
    assert!(s.nodes.len() == 1, "重复重连不该堆出多个节点");
    let pending = s.jobs.values().filter(|j| j.status == "pending").count();
    assert_eq!(pending, 0, "不该有任务卡在 pending");
    let ok = s.jobs.values().filter(|j| j.status == "ok").count();
    assert_eq!(ok, completed, "回结果的任务应当都是 ok");
    // 剩下的是断线时还在跑的任务：要么 running 等超时、要么已失败，不能凭空消失
    assert_eq!(s.jobs.len(), 6, "派过 6 个任务，记录不能少");
}

#[tokio::test]
async fn rapid_reconnect_does_not_duplicate_work() {
    let (hub, port) = boot().await;
    // 五次快速重连，每次都不回结果
    for _ in 0..5 {
        let node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
        drop(node);
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let s = hub.lock().unwrap();
    assert_eq!(s.nodes.len(), 1, "同一个 id 只该有一条记录");
    assert!(s.jobs.is_empty(), "没派活就不该有任务");
}

'''

src = src.replace(anchor, tests + anchor, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
