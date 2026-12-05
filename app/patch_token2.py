# -*- coding: utf-8 -*-
"""token：落盘权限 0600、轮换接口。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

# 1) 写 token 文件时收紧权限
old = """    let token: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    let _ = std::fs::write(&path, &token);
    token
}"""
new = """    let token: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    write_token_file(&path, &token);
    token
}

/// 写 token：顺手把权限收到 0600（Windows 上做不到就跳过，文档里说清楚）。
fn write_token_file(path: &str, token: &str) {
    let _ = std::fs::write(path, token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

fn token_path() -> String {
    std::env::var("NEXUS_TOKEN_FILE").unwrap_or_else(|_| "nexus.token".to_string())
}"""
assert old in src
src = src.replace(old, new, 1)

# 2) 轮换接口
old = "fn muted_path() -> std::path::PathBuf {"
new = """async fn api_token_rotate(State(app): State<Arc<App>>) -> Json<Value> {
    let mut buf = [0u8; 32];
    let _ = getrandom::fill(&mut buf);
    let fresh: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    {
        let mut t = app.token.lock().expect("token");
        *t = fresh.clone();
    }
    if std::env::var("NEXUS_TOKEN").is_err() {
        write_token_file(&token_path(), &fresh);
    }
    app.audit("token.rotate", "hub", true, "");
    Json(json!({ "ok": true, "token": fresh }))
}

fn muted_path() -> std::path::PathBuf {"""
assert old in src
src = src.replace(old, new, 1)

old = '        .route("/api/notices/feedback", post(api_feedback))'
new = '''        .route("/api/notices/feedback", post(api_feedback))
        .route("/api/token/rotate", post(api_token_rotate))'''
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
