use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::{Child, Command, Stdio},
    thread,
    time::Instant,
};

use uuid::Uuid;

use super::*;

const SIMULATED_KEY: &str = "fixture-managed-token-that-is-never-persisted";

fn fixture_model(status: u16, data: Value) -> Result<(Url, thread::JoinHandle<()>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = Url::parse(&format!(
        "http://{}/chat/completions",
        listener.local_addr()?
    ))?;
    let handler = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(connection.try_clone().unwrap());
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        assert!(first.starts_with("POST /chat/completions "));
        let mut authenticated = false;
        let mut length = 0;
        for line in reader.by_ref().lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            if name.eq_ignore_ascii_case("authorization") {
                authenticated = value.trim().strip_prefix("Bearer ") == Some(SIMULATED_KEY);
            }
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
        }
        assert!(authenticated);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["model"], "fixture-model");
        let bytes = serde_json::to_vec(&data).unwrap();
        write!(connection, "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nContent-Type: application/json\r\nX-Request-Id: fixture-provider-receipt\r\nConnection: close\r\n\r\n", bytes.len()).unwrap();
        connection.write_all(&bytes).unwrap();
    });
    Ok((address, handler))
}

#[test]
fn provider_authentication_and_quota_failures_keep_receipts() -> Result<()> {
    let runtime = crate::RuntimeBuilder::new_multi_thread()
        .enable_all()
        .worker_threads(1)
        .build()?;
    for (http, data, expected) in [
        (401, json!({}), "authentication"),
        (402, json!({}), "billing"),
        (429, json!({}), "rate_limit"),
        (
            200,
            json!({"base_resp":{"status_code":1008,"status_msg":SIMULATED_KEY}}),
            "billing",
        ),
    ] {
        let (address, finish) = fixture_model(http, data)?;
        let api = ChatApi {
            http: model_http::client(Duration::from_secs(5), None)?,
            runtime: &runtime,
            address,
            secret: SIMULATED_KEY,
            anthropic: false,
            plan: None,
            automatic_workspace: false,
        };
        let mut receipt = Receipt::default();
        let failure = api
            .completion(
                &mut json!({"model":"fixture-model"}),
                &mut receipt,
                &Reply::default(),
            )
            .unwrap_err();
        finish.join().unwrap();
        let result = receipt.failure(failure.code, failure.message);
        assert_eq!(result["failure_code"], expected);
        assert_eq!(result["provider_request"], "fixture-provider-receipt");
        assert_eq!(result["request_attempted"], true);
        assert!(!result.to_string().contains(SIMULATED_KEY));
    }
    Ok(())
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "set CRAFTING_TABLE_INTEGRATION_CENTER to the built crafting-table-center executable"]
fn managed_connection_runs_through_center_and_fixture_origin() -> Result<()> {
    let binary =
        crate::setting_os("CRAFTING_TABLE_INTEGRATION_CENTER").context("缺少中心测试程序路径")?;
    let folder = tempfile::tempdir()?;
    let pairing = folder.path().join("paired.device.json");
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let center_url = format!("http://{address}");
    drop(listener);
    assert!(
        Command::new(&binary)
            .arg("--data")
            .arg(folder.path())
            .args(["pair", "fixture-device", "--server", &center_url, "--out"])
            .arg(&pairing)
            .stdout(Stdio::null())
            .status()?
            .success()
    );
    let _center = Running(
        Command::new(&binary)
            .arg("--data")
            .arg(folder.path())
            .args(["serve", "--port", &address.port().to_string()])
            .env("CRAFTING_TABLE_OUTBOUND_PROXY", "socks9://127.0.0.1:1")
            .stdout(Stdio::null())
            .spawn()?,
    );
    let client = net::client(Duration::from_secs(5), None)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while client
        .get(&format!("{center_url}/api/health"))
        .call()
        .is_err()
    {
        ensure!(Instant::now() < deadline, "测试中心未启动");
        thread::sleep(Duration::from_millis(50));
    }
    let key = Zeroizing::new(std::fs::read_to_string(folder.path().join("owner.key"))?);
    let bearer = Zeroizing::new(format!("Bearer {}", key.trim()));
    let list = format!("{center_url}/api/connections/deepseek/models");
    assert!(matches!(
        client.get(&list).call(),
        Err(ureq::Error::Status(401, _))
    ));
    let catalog: Value = net::read_json(
        client.get(&list).set("Authorization", &bearer).call()?,
        65536,
    )?;
    assert_eq!(catalog["source"], "official");
    assert!(
        catalog["ids"]
            .as_array()
            .unwrap()
            .contains(&json!("deepseek-flash"))
    );
    assert!(catalog["key"].is_null());
    let owner = |suffix: &str, data: &Value| -> Result<Value> {
        net::read_json(
            net::post(
                client
                    .post(&format!("{center_url}{suffix}"))
                    .set("Authorization", &bearer),
                data,
            )?,
            65536,
        )
    };
    let configured = owner("/api/connections/deepseek", &json!({"key":SIMULATED_KEY}))?;
    assert_eq!(
        configured,
        json!({"configured":true,"devices":["fixture-device"]})
    );
    let fallback: Value = net::read_json(
        client.get(&list).set("Authorization", &bearer).call()?,
        65536,
    )?;
    assert_eq!(fallback["source"], "fallback");
    assert_eq!(fallback["ids"], catalog["ids"]);
    assert!(!fallback.to_string().contains(SIMULATED_KEY));
    let remote = NodeClient::connect(&pairing)?;
    let claim_input = json!({"caps":[],"managed_connections":true});
    assert!(remote.post("claim", &claim_input)?.is_null());
    let id = Uuid::from_u128(1);
    owner(
        "/api/jobs",
        &json!({"id":id.to_string(),"kind":"chat","provider":"deepseek","model":"fixture-model",
        "prompt":"验证已授权设备"}),
    )?;
    let job = remote.post("claim", &claim_input)?;
    assert_eq!(job["credential_source"], "managed");
    assert!(!job.to_string().contains(SIMULATED_KEY));
    let key = managed_connection(&job, &remote, "deepseek")?.key;
    let (address, finish) = fixture_model(
        200,
        json!({"id":"fixture-fallback-id","model":"fixture-model",
        "choices":[{"message":{"content":format!("执行成功 {SIMULATED_KEY}")}}]}),
    )?;
    let api = ChatApi {
        http: model_http::client(Duration::from_secs(5), None)?,
        runtime: &remote.runtime,
        address,
        secret: &key,
        anthropic: false,
        plan: None,
        automatic_workspace: false,
    };
    let mut receipt = Receipt::default();
    let message = conversation(
        &job,
        &remote,
        &api,
        &mut receipt,
        &Reply::default(),
        job["prompt"].clone(),
        None,
    )
    .unwrap();
    finish.join().unwrap();
    let mut result = receipt.success(&message);
    result["id"] = job["id"].clone();
    result["lease"] = job["lease"].clone();
    let (spool, _guard) = crate::private_spool(&pairing)?;
    crate::save_receipt(&spool, id, &result)?;
    assert!(!std::fs::read_to_string(spool.join(format!("{id}.json")))?.contains(SIMULATED_KEY));
    crate::flush(&remote, &spool, &Default::default())?;
    let state: Value = net::read_json(
        client
            .get(&format!("{center_url}/api/state"))
            .set("Authorization", &bearer)
            .call()?,
        65536,
    )?;
    assert!(!state.to_string().contains(SIMULATED_KEY));
    let saved = &state["jobs"][0];
    assert_eq!(saved["status"], "done");
    assert_eq!(saved["request_node"], "fixture-device");
    assert_eq!(saved["billing_source"], "provider_api");
    assert_eq!(saved["credential_source"], "managed");
    assert_eq!(saved["provider_request"], "fixture-provider-receipt");
    assert_eq!(saved["message"], "执行成功 [凭据已隐藏]");
    Ok(())
}
