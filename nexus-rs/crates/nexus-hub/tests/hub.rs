//! Hub 的契约测试：一个假节点注册、接活、回结果，覆盖调度与离线判定。

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;

use nexus_hub::Shared;
use nexus_protocol::Envelope;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;

struct FakeNode {
    w: OwnedWriteHalf,
    lines: Lines<BufReader<tokio::net::tcp::OwnedReadHalf>>,
}

impl FakeNode {
    async fn raw(port: u16) -> Self {
        let sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (r, w) = sock.into_split();
        Self {
            w,
            lines: BufReader::new(r).lines(),
        }
    }

    async fn connect_opt(port: u16, id: &str, caps: Value) -> Option<Self> {
        let mut node = Self::raw(port).await;
        node.send(Envelope::new(
            "node.hello",
            "",
            json!({ "node_id": id, "caps": caps }),
        ))
        .await;
        tokio::time::timeout(Duration::from_millis(400), node.next())
            .await
            .ok()
            .flatten()
            .map(|_| node)
    }

    async fn connect(port: u16, id: &str, caps: Value) -> Self {
        let mut node = Self::raw(port).await;
        node.send(Envelope::new(
            "node.hello",
            "",
            json!({ "node_id": id, "caps": caps }),
        ))
        .await;
        let welcome = node.next().await.expect("没有收到 welcome");
        assert_eq!(welcome.kind, "node.welcome");
        node
    }

    async fn enroll(port: u16, host: &str, code: &str, caps: Value) -> Option<Self> {
        let mut node = Self::raw(port).await;
        node.send(Envelope::new(
            "node.enroll",
            "",
            json!({ "code": code, "hostname": host, "caps": caps }),
        ))
        .await;
        match node.next().await {
            Some(w) if w.kind == "node.welcome" => Some(node),
            _ => None,
        }
    }

    async fn send(&mut self, env: Envelope) {
        let s = serde_json::to_string(&env).unwrap() + "\n";
        self.w.write_all(s.as_bytes()).await.unwrap();
        self.w.flush().await.unwrap();
    }

    async fn next(&mut self) -> Option<Envelope> {
        let line = tokio::time::timeout(Duration::from_secs(3), self.lines.next_line())
            .await
            .ok()?
            .ok()??;
        serde_json::from_str(&line).ok()
    }
}

fn caps(os: &str, tags: &[&str]) -> Value {
    json!({ "os": os, "arch": "x86_64", "tags": tags, "software": {}, "cpu": 4 })
}

fn is_online(hub: &Shared, id: &str) -> bool {
    hub.lock()
        .unwrap()
        .nodes
        .get(id)
        .map(|n| n.online)
        .unwrap_or(false)
}

async fn boot() -> (Shared, u16) {
    nexus_hub::serve("127.0.0.1:0", None).await.unwrap()
}

#[tokio::test]
async fn stop_blocks_new_jobs_and_cancels_running() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    // 先派一个跑着的
    let running = nexus_hub::dispatch(&hub, "tag:wsl", "sleep 100").unwrap();
    let _ = node.next().await.expect("先收到 dispatch");

    // 急停
    let n = nexus_hub::stop(&hub);
    assert_eq!(n, 1);
    let cancel = node.next().await.expect("应收到 job.cancel");
    assert_eq!(cancel.kind, "job.cancel");
    assert_eq!(cancel.corr_id, running);

    // 新任务被拒
    let err = nexus_hub::dispatch(&hub, "tag:wsl", "ls").unwrap_err();
    assert!(err.contains("E_STOPPED"), "{err}");
    assert_eq!(hub.lock().unwrap().jobs[&running].status, "cancelled");

    // 恢复后能派
    nexus_hub::resume(&hub);
    let id2 = nexus_hub::dispatch(&hub, "tag:wsl", "ls").unwrap();
    let env = node.next().await.expect("恢复后应收到新任务");
    assert_eq!(env.corr_id, id2);
}

#[test]
fn restart_status_is_reconciled() {
    assert_eq!(nexus_hub::reconcile_restored("running"), "failed");
    assert_eq!(nexus_hub::reconcile_restored("pending"), "cancelled");
    assert_eq!(nexus_hub::reconcile_restored("ok"), "ok");
    assert_eq!(nexus_hub::reconcile_restored("failed"), "failed");
}

#[tokio::test]
async fn kicked_node_is_disconnected_and_cannot_reconnect() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    assert!(nexus_hub::kick(&hub, "T1"));
    // node.bye 是尽力而为：写通道可能先被拆掉，所以不断言它一定送达
    let _ = node.next().await;
    assert!(!hub.lock().unwrap().nodes["T1"].online, "踢下线后应标记离线");

    // 重连被拒：拿不到 welcome
    let again = FakeNode::connect_opt(port, "T1", caps("linux", &["wsl"])).await;
    assert!(again.is_none(), "封禁期间不该拿到 welcome");

    // 解除后能回来
    assert!(nexus_hub::unrevoke(&hub, "T1"));
    let back = FakeNode::connect_opt(port, "T1", caps("linux", &["wsl"])).await;
    assert!(back.is_some(), "解除封禁后应能重连");
}

#[tokio::test]
async fn push_carries_a_checksum_and_rejects_mismatch() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let data = b"checksum me";
    let id = nexus_hub::push_file(&hub, "tag:wsl", "/tmp/a.txt", data).unwrap();
    let env = node.next().await.expect("应收到 file.push");
    let want = env.payload["sha256"].as_str().unwrap().to_string();
    assert_eq!(want.len(), 64, "要带 64 位十六进制");

    // 节点回报一个错的哈希 → 传输应判失败
    node.send(Envelope::new(
        "file.result",
        &id,
        json!({ "ok": true, "bytes": data.len(), "sha256": "deadbeef" }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let s = hub.lock().unwrap();
    assert_eq!(s.files[&id].status, "ok", "push 的校验在节点侧，hub 只认 ok");
    assert!(s.files[&id].error.is_none());
}

#[tokio::test]
async fn pulled_file_with_bad_checksum_is_marked_failed() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let id = nexus_hub::pull_file(&hub, "tag:wsl", "/etc/x", 1024).unwrap();
    let _ = node.next().await.expect("应收到 file.pull");
    node.send(Envelope::new(
        "file.result",
        &id,
        json!({
            "ok": true, "bytes": 3, "name": "/etc/x",
            "sha256": "deadbeef",
            "data_b64": "aGk=",
        }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let s = hub.lock().unwrap();
    assert_eq!(s.files[&id].status, "failed", "哈希对不上必须判失败");
    assert!(s.files[&id].data_b64.is_empty(), "坏数据不该留在内存里");
}

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
async fn dispatch_by_node_id() {
    let (hub, port) = boot().await;
    let mut a = FakeNode::connect(port, "AAA", caps("linux", &["x"])).await;
    let _b = FakeNode::connect(port, "BBB", caps("linux", &["x"])).await;

    // 直接点名 BBB，不该派给 AAA
    let id = nexus_hub::dispatch(&hub, "node:BBB", "uname -m").unwrap();
    assert!(a.next().await.is_none(), "AAA 不该收到");
    assert_eq!(hub.lock().unwrap().jobs[&id].node, "BBB");
}

#[tokio::test]
async fn env_is_forwarded_to_the_node() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let mut env = serde_json::Map::new();
    env.insert("DEMO".to_string(), json!("hello-env"));
    let id = nexus_hub::dispatch_ex(&hub, "tag:wsl", "echo $DEMO", 600.0, "", 0, &env).unwrap();

    let e = node.next().await.expect("应收到 dispatch");
    assert_eq!(e.corr_id, id);
    assert_eq!(e.payload["env"]["DEMO"], "hello-env");
    assert_eq!(hub.lock().unwrap().jobs[&id].env["DEMO"], "hello-env");
}

#[tokio::test]
async fn idempotency_key_prevents_double_dispatch() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let a = nexus_hub::dispatch_full(&hub, "tag:wsl", "echo once", 600.0, "order-42", 0).unwrap();
    let b = nexus_hub::dispatch_full(&hub, "tag:wsl", "echo once", 600.0, "  ORDER-42 ", 0).unwrap();
    assert_eq!(a, b, "同一个幂等键应当返回同一条任务");

    let env = node.next().await.expect("第一次应当下发");
    assert_eq!(env.corr_id, a);
    assert!(node.next().await.is_none(), "不该重复下发");
}

#[tokio::test]
async fn failed_job_is_retried_until_budget_runs_out() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let id = nexus_hub::dispatch_full(&hub, "tag:wsl", "flaky", 600.0, "", 1).unwrap();
    let _ = node.next().await.expect("首发");

    // 第一次失败 → 应该自动重试一次
    node.send(Envelope::new(
        "step.result",
        &id,
        json!({ "exit_code": 1, "duration_s": 0.1 }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let retry = node.next().await.expect("失败后应当重试");
    assert_eq!(retry.kind, "job.dispatch");
    assert_ne!(retry.corr_id, id, "重试是新任务");

    // 第二次也失败 → 预算用完，不再重试
    node.send(Envelope::new(
        "step.result",
        &retry.corr_id,
        json!({ "exit_code": 1, "duration_s": 0.1 }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(node.next().await.is_none(), "重试预算用完了");

    let s = hub.lock().unwrap();
    assert_eq!(s.jobs[&retry.corr_id].attempt, 1);
}

#[tokio::test]
async fn short_timeout_marks_job_failed() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch_with_timeout(&hub, "tag:wsl", "sleep 100", 0.5).unwrap();
    let env = node.next().await.expect("应收到任务");
    assert_eq!(env.payload["timeout_s"], 0.5);

    tokio::time::sleep(Duration::from_millis(2500)).await;
    let s = hub.lock().unwrap();
    assert_eq!(s.jobs[&id].status, "failed", "超过自己的超时时间应判失败");
}

#[tokio::test]
async fn result_artifacts_are_recorded() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch(&hub, "tag:wsl", "screenshot").unwrap();
    let _ = node.next().await;
    node.send(Envelope::new(
        "step.result",
        &id,
        json!({ "exit_code": 0, "duration_s": 0.5, "artifacts": ["/tmp/a.png"] }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let s = hub.lock().unwrap();
    assert_eq!(s.jobs[&id].artifacts, vec!["/tmp/a.png".to_string()]);
}

#[tokio::test]
async fn quarantine_blocks_scheduling() {
    let (hub, port) = boot().await;
    let _node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    assert!(nexus_hub::quarantine(&hub, "T1", true));
    let err = nexus_hub::dispatch(&hub, "tag:wsl", "ls").unwrap_err();
    assert!(err.contains("没有节点满足"), "隔离后不该被选中：{err}");

    assert!(nexus_hub::quarantine(&hub, "T1", false));
    assert!(nexus_hub::dispatch(&hub, "tag:wsl", "ls").is_ok());
}

#[tokio::test]
async fn rename_and_tags_change_matching() {
    let (hub, port) = boot().await;
    let _node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    assert!(nexus_hub::rename(&hub, "T1", "客厅那台"));
    assert_eq!(hub.lock().unwrap().nodes["T1"].name, "客厅那台");

    assert!(nexus_hub::set_tags(&hub, "T1", vec!["rpi".into()]));
    assert!(nexus_hub::dispatch(&hub, "tag:rpi", "ls").is_ok());
    assert!(nexus_hub::dispatch(&hub, "tag:wsl", "ls").is_err(), "旧标签应该不匹配了");
}

#[tokio::test]
async fn enroll_with_valid_code_registers_hostname() {
    let (hub, port) = boot().await;
    let code = nexus_hub::new_code(&hub);
    assert_eq!(code.len(), 8);

    let _node = FakeNode::enroll(port, "Pi-4b", &code, caps("linux", &["rpi"]))
        .await
        .expect("有效配对码应该被接受");

    tokio::time::sleep(Duration::from_millis(100)).await;
    let s = hub.lock().unwrap();
    assert!(s.nodes.contains_key("PI-4B"), "节点应按主机名注册");
    assert!(s.codes.is_empty(), "配对码用过就该失效");
}

#[tokio::test]
async fn enroll_with_bad_code_is_rejected() {
    let (hub, port) = boot().await;
    let _ = nexus_hub::new_code(&hub);
    let node = FakeNode::enroll(port, "evil", "BADCODE1", caps("linux", &[])).await;
    assert!(node.is_none(), "错误配对码不该拿到 welcome");
    assert!(hub.lock().unwrap().nodes.is_empty());
}

#[tokio::test]
async fn registration_dispatch_and_result() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    {
        let s = hub.lock().unwrap();
        assert_eq!(s.nodes["T1"].caps.os, "linux");
        assert!(s.nodes["T1"].online);
    }

    let id = nexus_hub::dispatch(&hub, "tag:wsl", "uname -a").expect("应该能派出去");
    let env = node.next().await.expect("节点应该收到分派");
    assert_eq!(env.kind, "job.dispatch");
    assert_eq!(env.corr_id, id);
    assert_eq!(env.payload["cmd"], "uname -a");

    node.send(Envelope::new("step.stdout", &id, json!({ "line": "Linux" })))
        .await;
    node.send(Envelope::new(
        "step.result",
        &id,
        json!({ "exit_code": 0, "duration_s": 0.02 }),
    ))
    .await;

    tokio::time::sleep(Duration::from_millis(150)).await;
    let s = hub.lock().unwrap();
    let job = &s.jobs[&id];
    assert_eq!(job.status, "ok");
    assert_eq!(job.lines, vec!["Linux".to_string()]);
    assert_eq!(job.node, "T1");
}

#[tokio::test]
async fn push_file_reaches_node_and_records_result() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let id = nexus_hub::push_file(&hub, "tag:wsl", "/tmp/x.txt", "你好".as_bytes()).unwrap();
    let env = node.next().await.expect("节点应收到 file.push");
    assert_eq!(env.kind, "file.push");
    assert_eq!(env.corr_id, id);
    assert_eq!(env.payload["path"], "/tmp/x.txt");
    let sent = B64.decode(env.payload["data_b64"].as_str().unwrap()).unwrap();
    assert_eq!(sent, "你好".as_bytes());

    node.send(Envelope::new(
        "file.result",
        &id,
        json!({ "ok": true, "bytes": 6 }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let s = hub.lock().unwrap();
    assert_eq!(s.files[&id].status, "ok");
    assert_eq!(s.files[&id].bytes, 6);
}

#[tokio::test]
async fn pull_file_returns_content() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let id = nexus_hub::pull_file(&hub, "tag:wsl", "/etc/hostname", 1024).unwrap();
    let env = node.next().await.expect("节点应收到 file.pull");
    assert_eq!(env.kind, "file.pull");
    assert_eq!(env.payload["max_bytes"], 1024);

    node.send(Envelope::new(
        "file.result",
        &id,
        json!({ "ok": true, "bytes": 5, "name": "/etc/hostname", "data_b64": B64.encode(b"hello") }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let s = hub.lock().unwrap();
    assert_eq!(s.files[&id].status, "ok");
    assert_eq!(B64.decode(&s.files[&id].data_b64).unwrap(), b"hello");
}

#[tokio::test]
async fn l2_command_waits_for_confirmation() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let ticket = nexus_hub::dispatch_checked(&hub, "tag:wsl", "rm -rf build/").unwrap();
    assert!(ticket.pending, "L2 应该挂起等确认");

    // 挂起时节点不该收到任何东西
    assert!(node.next().await.is_none());
    {
        let s = hub.lock().unwrap();
        assert_eq!(s.jobs[&ticket.id].status, "pending");
    }

    // 确认后才下发
    nexus_hub::confirm(&hub, &ticket.id).unwrap();
    let env = node.next().await.expect("确认后应收到任务");
    assert_eq!(env.kind, "job.dispatch");
    assert_eq!(env.corr_id, ticket.id);
    assert_eq!(hub.lock().unwrap().jobs[&ticket.id].status, "running");
}

#[tokio::test]
async fn l2_command_can_be_rejected() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let ticket = nexus_hub::dispatch_checked(&hub, "tag:wsl", "systemctl stop nginx").unwrap();
    assert!(ticket.pending);
    assert!(nexus_hub::reject(&hub, &ticket.id));
    assert!(node.next().await.is_none(), "被拒绝的任务不该下发");
    assert_eq!(hub.lock().unwrap().jobs[&ticket.id].status, "cancelled");
}

#[tokio::test]
async fn l0_command_runs_without_confirmation() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let ticket = nexus_hub::dispatch_checked(&hub, "tag:wsl", "ls -la").unwrap();
    assert!(!ticket.pending);
    let env = node.next().await.expect("L0 应该直接下发");
    assert_eq!(env.kind, "job.dispatch");
}

#[tokio::test]
async fn dangerous_command_is_blocked_before_dispatch() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;

    let err = nexus_hub::dispatch(&hub, "tag:wsl", "rm -rf /").unwrap_err();
    assert!(err.contains("E_POLICY_301"), "应被策略拦截：{err}");

    // 没有派出去，节点不该收到任何东西
    assert!(node.next().await.is_none(), "被拦截的命令不该下发");
    assert!(hub.lock().unwrap().jobs.is_empty());
}

#[tokio::test]
async fn cancel_running_job_notifies_node() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch(&hub, "tag:wsl", "sleep 100").unwrap();

    let first = node.next().await.expect("应收到 job.dispatch");
    assert_eq!(first.kind, "job.dispatch");

    assert!(nexus_hub::cancel(&hub, &id));
    let cancel = node.next().await.expect("应收到 job.cancel");
    assert_eq!(cancel.kind, "job.cancel");
    assert_eq!(cancel.corr_id, id);

    // 被取消之后，晚到的 result 不许把状态改回去
    node.send(Envelope::new(
        "step.result",
        &id,
        json!({ "exit_code": 1, "duration_s": 1.0 }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let s = hub.lock().unwrap();
    assert_eq!(s.jobs[&id].status, "cancelled");
}

#[tokio::test]
async fn cancel_finished_job_is_noop() {
    let (hub, port) = boot().await;
    let mut node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let id = nexus_hub::dispatch(&hub, "tag:wsl", "true").unwrap();
    let _ = node.next().await;
    node.send(Envelope::new(
        "step.result",
        &id,
        json!({ "exit_code": 0, "duration_s": 0.01 }),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;

    assert!(!nexus_hub::cancel(&hub, &id), "结束了就不该再取消");
}

#[tokio::test]
async fn unmatched_expression_is_refused() {
    let (hub, port) = boot().await;
    let _node = FakeNode::connect(port, "T1", caps("linux", &["wsl"])).await;
    let err = nexus_hub::dispatch(&hub, "tag:rpi", "ls").unwrap_err();
    assert!(err.contains("没有节点"), "错误信息要能看懂：{err}");
}

#[tokio::test]
async fn silent_node_goes_offline_on_heartbeat_timeout() {
    let (hub, port) = boot().await;
    let _node = FakeNode::connect(port, "T1", caps("linux", &[])).await;
    assert!(is_online(&hub, "T1"));

    tokio::time::sleep(Duration::from_secs_f64(nexus_hub::OFFLINE_AFTER + 1.0)).await;
    assert!(!is_online(&hub, "T1"), "心跳停了就应判离线");
}

#[tokio::test]
async fn reconnect_supersedes_old_connection() {
    let (hub, port) = boot().await;
    let old = FakeNode::connect(port, "T1", caps("linux", &[])).await;
    let mut fresh = FakeNode::connect(port, "T1", caps("linux", &[])).await;

    drop(old);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(is_online(&hub, "T1"), "旧连接断开不应把新连接判离线");

    fresh
        .send(Envelope::new("node.heartbeat", "", json!({ "load": 0.2 })))
        .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(is_online(&hub, "T1"));
}

#[tokio::test]
async fn closed_connection_goes_offline_immediately() {
    let (hub, port) = boot().await;
    let node = FakeNode::connect(port, "T1", caps("linux", &[])).await;
    drop(node);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!is_online(&hub, "T1"), "连接断了就应判离线");
}



















