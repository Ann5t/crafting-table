# -*- coding: utf-8 -*-
"""补 file.stat；并让 wait_meta 按"哪种回报"等待（ready / done 会先后到）。"""

agent_path = r"crates\nexus-agent\src\lib.rs"
src = open(agent_path, encoding="utf-8").read()

anchor = '                "file.recv.prepare" => {'
assert anchor in src
stat_handler = '''                "file.stat" => {
                    let path = env
                        .payload
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let reply = match tokio::fs::read(&path).await {
                        Ok(data) => Envelope::new(
                            "file.result",
                            &env.corr_id,
                            json!({
                                "ok": true,
                                "bytes": data.len(),
                                "name": path,
                                "sha256": nexus_protocol::sha256_hex(&data),
                            }),
                        ),
                        Err(e) => Envelope::new(
                            "file.result",
                            &env.corr_id,
                            json!({ "ok": false, "error": e.to_string() }),
                        ),
                    };
                    let _ = tx.send(line(&reply));
                }
                "file.recv.prepare" => {'''
src = src.replace(anchor, stat_handler, 1)
open(agent_path, "w", encoding="utf-8", newline="").write(src)

# hub：把回报的消息类型也记进 meta
hub_path = r"crates\nexus-hub\src\lib.rs"
hub = open(hub_path, encoding="utf-8").read()
old = """            if let Some(t) = s.files.get_mut(&env.corr_id) {
                t.meta = env.payload.as_object().cloned().unwrap_or_default();"""
new = """            if let Some(t) = s.files.get_mut(&env.corr_id) {
                t.meta = env.payload.as_object().cloned().unwrap_or_default();
                t.meta.insert("kind".to_string(), Value::String(env.kind.clone()));"""
assert old in hub
hub = hub.replace(old, new, 1)
open(hub_path, "w", encoding="utf-8", newline="").write(hub)

# nexusd：按 kind 等待
main_path = r"crates\nexusd\src\main.rs"
msrc = open(main_path, encoding="utf-8").read()
old_wait = """/// 等某条传输变成终态，返回它的 meta。
async fn wait_meta(app: &App, id: &str) -> Option<serde_json::Map<String, Value>> {
    for _ in 0..600 {
        {
            let s = app.hub.lock().expect("hub");
            if let Some(t) = s.files.get(id) {
                if t.status == "ok" || t.status == "failed" {
                    return Some(t.meta.clone());
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    None
}"""
new_wait = """/// 等某条传输收到指定类型的回报（ready / done / result 会先后到）。
async fn wait_meta(app: &App, id: &str, want: &str) -> Option<serde_json::Map<String, Value>> {
    for _ in 0..600 {
        {
            let s = app.hub.lock().expect("hub");
            if let Some(t) = s.files.get(id)
                && t.meta.get("kind").and_then(|v| v.as_str()) == Some(want)
            {
                return Some(t.meta.clone());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    None
}"""
assert old_wait in msrc
msrc = msrc.replace(old_wait, new_wait, 1)

# 四个调用点补参数
msrc = msrc.replace('wait_meta(&app, &stat_id).await', 'wait_meta(&app, &stat_id, "file.result").await')
msrc = msrc.replace('wait_meta(&app, &prep_id).await', 'wait_meta(&app, &prep_id, "file.recv.done").await')
msrc = msrc.replace('wait_meta(&app, &send_id).await', 'wait_meta(&app, &send_id, "file.send.done").await')
open(main_path, "w", encoding="utf-8", newline="").write(msrc)
print("ok")
