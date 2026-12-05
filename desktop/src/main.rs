//! Nexus 桌面壳。
//!
//! 它不重复实现界面：直接开一个窗口加载 hub 提供的页面，
//! 桌面端和浏览器看到的永远是同一套 UI。
//!
//! hub 地址怎么来（按优先级）：
//! 1. 环境变量 `NEXUS_HUB_URL`（可以直接带 `?token=`）
//! 2. 可执行文件旁的 `nexus.desktop.json`：`{ "url": "...", "token": "..." }`
//! 3. 可执行文件旁的 `nexus.token`（或上级目录）→ `http://127.0.0.1:8080/?token=...`
//! 4. 都没有 → 显示内置的说明页

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn with_token(url: &str, token: &str) -> String {
    let token = token.trim();
    if token.is_empty() || url.contains("token=") {
        return url.to_string();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}token={token}")
}

/// 找 hub 的完整网址（含 token）。
fn resolve_url() -> Option<String> {
    if let Ok(u) = std::env::var("NEXUS_HUB_URL") {
        let u = u.trim().to_string();
        if !u.is_empty() {
            return Some(u);
        }
    }

    // 安装到 Program Files 时那边不一定可写，所以也认一份放在用户目录的配置
    let mut dirs = vec![exe_dir()];
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs.push(std::path::PathBuf::from(appdata).join("Nexus"));
    }

    for dir in &dirs {
        if let Ok(text) = std::fs::read_to_string(dir.join("nexus.desktop.json")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(u) = v.get("url").and_then(|x| x.as_str()) {
                    let u = u.trim();
                    if !u.is_empty() {
                        let token = v.get("token").and_then(|x| x.as_str()).unwrap_or("");
                        return Some(with_token(u, token));
                    }
                }
            }
        }
    }

    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    for dir in &dirs {
        candidates.push(dir.join("nexus.token"));
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("nexus.token"));
        }
    }
    for p in candidates {
        if let Ok(t) = std::fs::read_to_string(&p) {
            let t = t.trim();
            if !t.is_empty() {
                return Some(format!("http://127.0.0.1:8080/?token={t}"));
            }
        }
    }
    None
}

/// 窗口起不来时弹个框，别在 release 下静默退出（没有控制台可看）。
fn show_error(msg: &str) {
    eprintln!("[nexus-desktop] {msg}");
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let text: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
        let title: Vec<u16> = "Nexus".encode_utf16().chain(std::iter::once(0)).collect();
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn main() {
    let hub = resolve_url();
    if hub.is_none() {
        eprintln!("[nexus-desktop] 没找到 hub 地址，将显示说明页");
    }

    // Tauri 在 setup 失败时会 panic，这里兜住，转成人话提示。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tauri::Builder::default()
            .setup(move |app| {
                use tauri::{WebviewUrl, WebviewWindowBuilder};
                let target = match &hub {
                    Some(u) => match u.parse() {
                        Ok(url) => WebviewUrl::External(url),
                        Err(e) => {
                            eprintln!("[nexus-desktop] hub 地址不合法：{e}");
                            WebviewUrl::App("index.html".into())
                        }
                    },
                    None => WebviewUrl::App("index.html".into()),
                };
                WebviewWindowBuilder::new(app, "main", target)
                    .title("Nexus")
                    .inner_size(1280.0, 860.0)
                    .min_inner_size(900.0, 600.0)
                    .build()?;
                Ok(())
            })
            .run(tauri::generate_context!())
    }));

    match result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => show_error(&format!(
            "窗口起不来：{e}\n\n若是缺 WebView2，装一下 Microsoft Edge WebView2 Runtime 再试。"
        )),
        Err(_) => show_error(
            "窗口起不来（初始化失败）。\n\n常见原因：缺少 WebView2 Runtime，或被安全策略禁止创建窗口。",
        ),
    }
}
