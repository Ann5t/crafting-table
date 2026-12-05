# -*- coding: utf-8 -*-
"""H-08 密钥保管：token 可轮换、常数时间比较、文件 0600、环境变量覆盖。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

pairs = [
    # 1) 结构体字段
    ("    token: String,\n    hub_port: u16,",
     "    token: Mutex<String>,\n    hub_port: u16,"),
    # 2) 初始化
    ("        token: token.clone(),\n        hub_port,",
     "        token: Mutex::new(token.clone()),\n        hub_port,"),
    # 3) 常数时间比较放在中间件前面
    ("/// 除了静态页，所有 /api 都要求 `Authorization: Bearer <token>` 或 `?token=`。",
     '''/// 常数时间比较：不让响应时间泄露"前几位对不对"。
fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// 除了静态页，所有 /api 都要求 `Authorization: Bearer <token>` 或 `?token=`。'''),
    # 4) header 比较
    ("        .map(|t| t == app.token)\n        .unwrap_or(false);",
     "        .map(|t| token_eq(t, &app.token.lock().expect(\"token\")))\n        .unwrap_or(false);"),
    # 5) query 比较
    ("        .map(|q| q.split('&').any(|kv| kv.strip_prefix(\"token=\") == Some(app.token.as_str())))\n        .unwrap_or(false);",
     """        .map(|q| {
            let token = app.token.lock().expect("token").clone();
            q.split('&').any(|kv| match kv.strip_prefix("token=") {
                Some(v) => token_eq(v, &token),
                None => false,
            })
        })
        .unwrap_or(false);"""),
]

for old, new in pairs:
    assert old in src, "没匹配: " + old.splitlines()[0][:50]
    src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
