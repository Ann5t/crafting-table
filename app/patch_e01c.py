# -*- coding: utf-8 -*-
"""E-01 真因：Add-Type 在受限令牌下失败（要编译 C#），所以枚举从来没成功。

改成直接用 Rust 调 Win32：agent 本身就能列窗口，不依赖 PowerShell。
"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) Rust 版枚举（放在 list_windows 之前）
anchor = "/// 列出有可见窗口的进程（Windows）/ wmctrl 列表（Linux）。"
assert anchor in src

native = '''/// 直接用 Win32 枚举窗口。
///
/// 以前是让 PowerShell 跑 Add-Type 再去调 EnumWindows——但 Add-Type 要现场编译 C#，
/// 在受限令牌下会直接失败，于是"看不到窗口"其实是**脚本没跑起来**，不是没有窗口。
#[cfg(windows)]
fn windows_native(max: usize) -> Vec<String> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam as *mut Vec<String>);
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return TRUE;
        }
        let mut title = [0u16; 512];
        let n = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
        if n <= 0 {
            return TRUE;
        }
        let mut class = [0u16; 256];
        unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        out.push(format!(
            "{pid}  {}  {}",
            String::from_utf16_lossy(&class)
                .trim_end_matches('\\u{0}')
                .to_string(),
            String::from_utf16_lossy(&title)
                .trim_end_matches('\\u{0}')
                .to_string()
        ));
        TRUE
    }

    let mut rows: Vec<String> = Vec::new();
    unsafe {
        EnumWindows(Some(visit), &mut rows as *mut Vec<String> as LPARAM);
    }
    rows.sort();
    rows.truncate(max);
    rows
}

/// 列出有可见窗口的进程（Windows）/ wmctrl 列表（Linux）。'''

src = src.replace(anchor, native, 1)

# 2) list_windows 的 Windows 分支改用 Rust 版
old_start = src.index("async fn list_windows(tx: mpsc::UnboundedSender<String>, cid: String) {")
old_end = src.index("    command.stdout(std::process::Stdio::piped());", old_start)
new_head = '''async fn list_windows(tx: mpsc::UnboundedSender<String>, cid: String) {
    let t0 = Instant::now();

    // Windows：自己调 API，不起 PowerShell
    #[cfg(windows)]
    {
        let rows = windows_native(120);
        if rows.is_empty() {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": "没有可见窗口（或当前进程看不到用户桌面）" }),
            )));
        } else {
            for r in &rows {
                let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": r }))));
            }
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("共 {} 个可见窗口", rows.len()) }),
            )));
        }
        let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
        let _ = tx.send(line(&Envelope::new(
            "step.result",
            &cid,
            json!({ "exit_code": 0, "duration_s": dur, "artifacts": [] }),
        )));
        return;
    }

    #[cfg(not(windows))]
    let mut command = {
'''
src = src[:old_start] + new_head + src[old_end:]

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
