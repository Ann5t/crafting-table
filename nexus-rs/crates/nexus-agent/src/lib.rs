//! Agent：连上 hub、注册能力、执行被派下来的任务。
//!
//! 一个 Agent 就是"一台设备"。同一个二进制在本机、WSL、树莓派上跑，
//! 差别只有 `os` / `arch` / `tags` 三个字段。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use nexus_protocol::Envelope;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

/// 正在跑的任务：任务号 → 进程号。取消时按这个杀。
type Running = Arc<Mutex<HashMap<String, u32>>>;

pub struct Agent {
    pub id: String,
    pub os: String,
    pub arch: String,
    pub tags: Vec<String>,
    pub addr: String,
    pub code: Option<String>,
}

fn line(env: &Envelope) -> String {
    serde_json::to_string(env).unwrap_or_default()
}

fn write_file(path: &str, data: &[u8]) -> std::io::Result<usize> {
    let p = std::path::Path::new(path);
    if let Some(parent) = p.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(p, data)?;
    Ok(data.len())
}

/// 分片写入：第 seq 块追加到 `<path>.part`，最后一块校验后改名。
///
/// 重复的块会被跳过（返回 already=true），所以连接断了重传整个文件也能接着走。
fn write_chunk(
    path: &str,
    seq: usize,
    total: usize,
    expect_sha: &str,
    data: &[u8],
) -> std::io::Result<(usize, bool)> {
    let part = format!("{path}.part");
    let idx = format!("{path}.part.idx");
    // idx 第一行是整文件哈希：换了文件就不能接着续，必须从头来。
    // 否则会把两个文件的分片拼在一起（最终校验虽然能拦住，但永远传不完）。
    let mut have: usize = 0;
    let mut same_file = true;
    let mut busy = false;
    if let Ok(txt) = std::fs::read_to_string(&idx) {
        let mut lines = txt.lines();
        let recorded = lines.next().unwrap_or("").trim().to_string();
        have = lines
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let updated: f64 = lines
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0.0);
        if !recorded.is_empty() && !expect_sha.is_empty() && recorded != expect_sha {
            // 换了文件：如果另一条传输刚还在写，就别抢；超过 2 分钟算它已经死了
            if have > 0 && now_secs() - updated < 120.0 {
                busy = true;
            } else {
                same_file = false;
                have = 0;
            }
        } else if recorded.is_empty() {
            have = 0;
        }
    }
    if busy {
        return Err(std::io::Error::other(
            "这个路径正在被另一条传输写入（内容不同），等它结束或换个路径",
        ));
    }
    if !same_file {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&idx);
    }
    if seq < have {
        return Ok((have, true)); // 这块已经有了
    }
    if seq > have {
        return Err(std::io::Error::other(format!(
            "分片乱序：期望 {have}，收到 {seq}"
        )));
    }
    if let Some(parent) = std::path::Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&part)?;
    f.write_all(data)?;
    f.flush()?;
    have = seq + 1;
    std::fs::write(
        &idx,
        format!("{expect_sha}\n{have}\n{:.3}\n", now_secs()),
    )?;

    if have == total {
        let all = std::fs::read(&part)?;
        let got = nexus_protocol::sha256_hex(&all);
        if !expect_sha.is_empty() && got != expect_sha {
            let _ = std::fs::remove_file(&part);
            let _ = std::fs::remove_file(&idx);
            return Err(std::io::Error::other(format!(
                "整文件校验不通过：{got} != {expect_sha}"
            )));
        }
        if std::path::Path::new(path).exists() {
            let _ = std::fs::remove_file(path);
        }
        std::fs::rename(&part, path)?;
        let _ = std::fs::remove_file(&idx);
    }
    Ok((have, false))
}

/// 接收方：开端口、等一条连接、收完校验再改名。
///
/// 返回监听端口，由调用方立刻回报 hub；真正收数据在后台跑。
async fn recv_direct(
    tx: mpsc::UnboundedSender<String>,
    cid: String,
    path: String,
    expect_sha: String,
    total_bytes: u64,
) {
    let listener = match tokio::net::TcpListener::bind("0.0.0.0:0").await {
        Ok(l) => l,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.ready",
                &cid,
                json!({ "ok": false, "error": e.to_string() }),
            )));
            return;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let _ = tx.send(line(&Envelope::new(
        "file.recv.ready",
        &cid,
        json!({ "ok": true, "port": port }),
    )));

    // 只等一条连接；超时就放弃，免得端口一直挂着
    let accept = tokio::time::timeout(Duration::from_secs(120), listener.accept()).await;
    let mut stream = match accept {
        Ok(Ok((s, _))) => s,
        Ok(Err(e)) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.done",
                &cid,
                json!({ "ok": false, "error": e.to_string() }),
            )));
            return;
        }
        Err(_) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.done",
                &cid,
                json!({ "ok": false, "error": "等发送方超时（120 秒）" }),
            )));
            return;
        }
    };

    let part = format!("{path}.direct");
    let mut file = match tokio::fs::File::create(&part).await {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "file.recv.done",
                &cid,
                json!({ "ok": false, "error": e.to_string() }),
            )));
            return;
        }
    };
    let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
    let mut got: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                got += n as u64;
                sha2::Digest::update(&mut hasher, &buf[..n]);
                if tokio::io::AsyncWriteExt::write_all(&mut file, &buf[..n]).await.is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = tokio::io::AsyncWriteExt::flush(&mut file).await;
    let digest: String = sha2::Digest::finalize(hasher)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let ok_sha = expect_sha.is_empty() || digest == expect_sha;
    let ok_size = total_bytes == 0 || got == total_bytes;
    if ok_sha && ok_size {
        if std::path::Path::new(&path).exists() {
            let _ = std::fs::remove_file(&path);
        }
        match std::fs::rename(&part, &path) {
            Ok(_) => {
                let _ = tx.send(line(&Envelope::new(
                    "file.recv.done",
                    &cid,
                    json!({ "ok": true, "bytes": got, "sha256": digest, "name": path }),
                )));
            }
            Err(e) => {
                let _ = tx.send(line(&Envelope::new(
                    "file.recv.done",
                    &cid,
                    json!({ "ok": false, "error": e.to_string() }),
                )));
            }
        }
    } else {
        let _ = std::fs::remove_file(&part);
        let _ = tx.send(line(&Envelope::new(
            "file.recv.done",
            &cid,
            json!({
                "ok": false,
                "error": if ok_sha {
                    format!("字节数不对：收到 {got}，期望 {total_bytes}")
                } else {
                    format!("校验不通过：{digest}")
                },
            }),
        )));
    }
}

/// 发送方：直连对端端口，把文件流过去。
async fn send_direct(
    tx: mpsc::UnboundedSender<String>,
    cid: String,
    host: String,
    port: u16,
    path: String,
) -> std::io::Result<u64> {
    let data = tokio::fs::read(&path).await?;
    let mut stream = tokio::net::TcpStream::connect((host.as_str(), port)).await?;
    tokio::io::AsyncWriteExt::write_all(&mut stream, &data).await?;
    tokio::io::AsyncWriteExt::shutdown(&mut stream).await?;
    let _ = tx.send(line(&Envelope::new(
        "file.send.done",
        &cid,
        json!({ "ok": true, "bytes": data.len() }),
    )));
    Ok(data.len() as u64)
}

fn read_file(path: &str, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if meta.len() as usize > max_bytes {
        return Err(std::io::Error::other(format!(
            "文件 {}B 超过上限 {}B",
            meta.len(),
            max_bytes
        )));
    }
    std::fs::read(path)
}

#[cfg(windows)]
async fn grab_screen() -> Result<String, String> {
    // 写工作目录下的 artifacts/：某些受限环境（沙箱、只读 home）里 %TEMP% 不可写
    let dir = artifact_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let script = dir.join("nexus-shot.ps1");
    let out = dir.join(format!("nexus-shot-{stamp}.png"));
    let ps = r#"
param([string]$Out)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
Write-Output $Out
"#;
    std::fs::write(&script, ps).map_err(|e| format!("写脚本 {}: {e}", script.display()))?;
    let status = tokio::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg(out.to_string_lossy().to_string())
        .status()
        .await
        .map_err(|e| format!("启动 powershell: {e}"))?;
    if !status.success() {
        return Err(format!("powershell 退出码 {:?}", status.code()));
    }
    if out.exists() && std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) > 0 {
        Ok(out.to_string_lossy().to_string())
    } else {
        Err("没有生成截图文件".to_string())
    }
}

#[cfg(not(windows))]
async fn grab_screen() -> Result<String, String> {
    // 写工作目录下的 artifacts/：某些受限环境（沙箱、只读 home）里 %TEMP% 不可写
    let dir = artifact_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out = dir.join(format!("nexus-shot-{stamp}.png")).to_string_lossy().to_string();
    for (bin, args) in [
        ("grim", vec![out.clone()]),
        ("import", vec!["-window".into(), "root".into(), out.clone()]),
        ("scrot", vec![out.clone()]),
    ] {
        if tokio::process::Command::new(bin)
            .args(&args)
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false)
            && std::path::Path::new(&out).exists()
        {
            return Ok(out);
        }
    }
    Err("没找到可用的截图工具（grim / import / scrot 都没有）".to_string())
}

fn artifact_dir() -> std::path::PathBuf {
    let dir = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("artifacts");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// GUI 动作：click X Y / type 文本 / key 键名。
///
/// 不查窗口、不读标题（受限令牌下拿不到），直接发系统级输入事件。
/// 这是有意的取舍：能点就行，先不做"找窗口"的智能。
async fn gui_action(tx: mpsc::UnboundedSender<String>, cid: String, cmd: &str) {
    let t0 = Instant::now();
    let dir = artifact_dir();
    let lower = cmd.to_lowercase();

    let (script_name, body, args): (&str, &str, Vec<String>) = if let Some(rest) =
        lower.strip_prefix("click ")
    {
        let nums: Vec<&str> = rest.split_whitespace().collect();
        if nums.len() < 2 {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": "用法：click X Y" }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
            return;
        }
        (
            "click.ps1",
            r#"
param([int]$X,[int]$Y)
Add-Type -Namespace Nexus -Name U -MemberDefinition @"
[DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
[DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, int e);
"@
[Nexus.U]::SetCursorPos($X,$Y) | Out-Null
[Nexus.U]::mouse_event(0x0002,0,0,0,0)
[Nexus.U]::mouse_event(0x0004,0,0,0,0)
Write-Output ("clicked {0},{1}" -f $X,$Y)
"#,
            vec![nums[0].to_string(), nums[1].to_string()],
        )
    } else if let Some(rest) = cmd.strip_prefix("type ").or_else(|| cmd.get(5..).filter(|_| lower.starts_with("type "))) {
        (
            "type.ps1",
            r#"
param([string]$Text)
Add-Type -AssemblyName System.Windows.Forms
try {
  Set-Clipboard -Value $Text -ErrorAction Stop
  Start-Sleep -Milliseconds 60
  [System.Windows.Forms.SendKeys]::SendWait('^v')
  Write-Output 'typed (clipboard paste)'
} catch {
  [System.Windows.Forms.SendKeys]::SendWait($Text)
  Write-Output 'typed (sendkeys)'
}
"#,
            vec![rest.to_string()],
        )
    } else {
        let rest = cmd.get(4..).unwrap_or("").trim();
        (
            "key.ps1",
            r#"
param([string]$Key)
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.SendKeys]::SendWait($Key)
Write-Output ("key {0}" -f $Key)
"#,
            vec![rest.to_string()],
        )
    };

    let script = dir.join(script_name);
    let _ = std::fs::write(&script, body);
    let mut command = if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script);
        for a in &args {
            c.arg(a);
        }
        c
    } else {
        // Linux：xdotool 能做同样的三件事
        let mut c = tokio::process::Command::new("xdotool");
        if lower.starts_with("click ") {
            c.args(["mousemove", args[0].as_str(), args[1].as_str(), "click", "1"]);
        } else if lower.starts_with("type ") {
            c.args(["type", "--delay", "20", args[0].as_str()]);
        } else {
            c.args(["key", args[0].as_str()]);
        }
        c
    };
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());

    let output = command.output().await;
    match output {
        Ok(o) => {
            let mut count = 0;
            for l in String::from_utf8_lossy(&o.stdout).lines() {
                if !l.trim().is_empty() {
                    count += 1;
                    let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
                }
            }
            if count == 0 {
                let err = String::from_utf8_lossy(&o.stderr);
                let msg = if err.trim().is_empty() {
                    format!("没有输出（退出码 {:?}）", o.status.code())
                } else {
                    err.trim().to_string()
                };
                let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": msg }))));
            }
            let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
            let code = o.status.code().unwrap_or(-1);
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": code, "duration_s": dur, "artifacts": [] }),
            )));
        }
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("GUI 动作失败：{e}") }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
        }
    }
}

/// 念一句话。Windows 用 SAPI，Linux 用 espeak-ng。
async fn speak(tx: mpsc::UnboundedSender<String>, cid: String, text: String) {
    let t0 = Instant::now();
    let result = if cfg!(windows) {
        // 写脚本再执行：直接拼命令行会被引号和中文搞坏
        let script = artifact_dir().join("speak.ps1");
        let body = format!(
            "Add-Type -AssemblyName System.Speech\n$v = New-Object System.Speech.Synthesis.SpeechSynthesizer\n$v.Speak({})\n",
            ps_single_quote(&text)
        );
        // 必须带 UTF-8 BOM：Windows PowerShell 5.1 遇到无 BOM 的中文会按 ANSI 解，
        // 引号被截断 → 解析直接失败（这个坑在窗口枚举脚本上踩过一次）。
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(body.as_bytes());
        let _ = std::fs::write(&script, with_bom);
        tokio::process::Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .output()
            .await
    } else {
        // 依次尝试常见的 TTS：espeak-ng → espeak → spd-say（speech-dispatcher）
        let q = sh_single_quote(&text);
        tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "command -v espeak-ng >/dev/null && exec espeak-ng {q}; command -v espeak >/dev/null && exec espeak {q}; command -v spd-say >/dev/null && exec spd-say {q}; echo '__NO_TTS__' >&2; exit 127"
            ))
            .output()
            .await
    };

    let (ok, detail) = match result {
        Ok(o) => (
            o.status.success(),
            String::from_utf8_lossy(&o.stderr).trim().to_string(),
        ),
        Err(e) => (false, e.to_string()),
    };
    if !ok {
        let _ = tx.send(line(&Envelope::new(
            "step.stdout",
            &cid,
            json!({ "line": format!("播报失败：{detail}\n（Windows 自带 SAPI；Linux 需要 espeak-ng 或 speech-dispatcher：sudo apt install espeak-ng）") }),
        )));
    } else {
        let _ = tx.send(line(&Envelope::new(
            "step.stdout",
            &cid,
            json!({ "line": format!("已播报：{text}") }),
        )));
    }
    let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    let _ = tx.send(line(&Envelope::new(
        "step.result",
        &cid,
        json!({ "exit_code": if ok { 0 } else { 1 }, "duration_s": dur, "artifacts": [] }),
    )));
}

/// PowerShell 单引号字符串转义：`'` → `''`
fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// shell 单引号转义：`'` → `'"'"'`
fn sh_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// 列出已装软件（按需执行，启动时不跑：Windows 查注册表很慢）。
async fn list_software(tx: mpsc::UnboundedSender<String>, cid: String) {
    let t0 = Instant::now();
    let mut command = if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell");
        c.args([
            "-NoProfile",
            "-Command",
            "Get-ItemProperty HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\* | Where-Object { $_.DisplayName } | Sort-Object DisplayName | Select-Object -First 120 | ForEach-Object { $_.DisplayName + '  ' + $_.DisplayVersion }",
        ]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c")
            .arg("(dpkg-query -W -f='${Package} ${Version}\\n' 2>/dev/null || rpm -qa 2>/dev/null) | sort | head -150");
        c
    };
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());

    match command.output().await {
        Ok(o) => {
            let mut n = 0;
            for l in String::from_utf8_lossy(&o.stdout).lines() {
                if l.trim().is_empty() {
                    continue;
                }
                n += 1;
                if n <= 150 {
                    let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
                }
            }
            if n == 0 {
                let _ = tx.send(line(&Envelope::new(
                    "step.stdout",
                    &cid,
                    json!({ "line": "没查到已装软件（dpkg/rpm 都没有？）" }),
                )));
            } else {
                let _ = tx.send(line(&Envelope::new(
                    "step.stdout",
                    &cid,
                    json!({ "line": format!("共 {n} 条（最多显示 150 条）") }),
                )));
            }
            let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": 0, "duration_s": dur, "artifacts": [] }),
            )));
        }
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("列软件失败：{e}") }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
        }
    }
}

/// 直接用 Win32 枚举窗口。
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
        let out = unsafe { &mut *(lparam as *mut Vec<String>) };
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
            String::from_utf16_lossy(&class).trim_end_matches('\u{0}'),
            String::from_utf16_lossy(&title).trim_end_matches('\u{0}')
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

/// 列出有可见窗口的进程（Windows）/ wmctrl 列表（Linux）。
async fn list_windows(tx: mpsc::UnboundedSender<String>, cid: String) {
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
    }

    #[cfg(not(windows))]
    {
        let mut command = tokio::process::Command::new("wmctrl");
        command.arg("-l");
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::piped());

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("列窗口失败：{e}") }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
            return;
        }
    };

    let mut count = 0;
    if let Some(out) = child.stdout.take() {
        let mut lines = BufReader::new(out).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            if !l.trim().is_empty() {
                count += 1;
                let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
            }
        }
    }
    if let Some(err) = child.stderr.take() {
        let mut lines = BufReader::new(err).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            if !l.trim().is_empty() {
                let _ = tx.send(line(&Envelope::new(
                    "step.stdout",
                    &cid,
                    json!({ "line": format!("! {l}") }),
                )));
            }
        }
    }
    if count == 0 {
        let _ = tx.send(line(&Envelope::new(
            "step.stdout",
            &cid,
            json!({ "line": "没有找到带窗口的进程。（如果确认有窗口：受限令牌下读不到别的进程的窗口标题，正常安装的 daemon 不受影响）" }),
        )));
    }
    let code = child.wait().await.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    let _ = tx.send(line(&Envelope::new(
        "step.result",
        &cid,
        json!({ "exit_code": code, "duration_s": dur, "artifacts": [] }),
    )));
    }
}

async fn capture(tx: mpsc::UnboundedSender<String>, cid: String) {
    let t0 = Instant::now();
    match grab_screen().await {
        Ok(path) => {
            let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("截图已保存：{path}（{bytes} B）") }),
            )));
            let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": 0, "duration_s": dur, "artifacts": [path] }),
            )));
        }
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("截图失败：{e}") }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
        }
    }
}

async fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let _ = tokio::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .output()
            .await;
    }
    #[cfg(not(windows))]
    {
        let _ = tokio::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output()
            .await;
    }
}

impl Agent {
    /// 一直连：断了就等 2 秒重连，直到进程退出。
    pub async fn run(self) {
        loop {
            if let Err(e) = self.session().await {
                eprintln!("[agent] 连接断开：{e}");
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            eprintln!("[agent] 重连 {}", self.addr);
        }
    }

    async fn session(&self) -> std::io::Result<()> {
        let sock = TcpStream::connect(&self.addr).await?;
        let (r, w) = sock.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        // 写通道
        let mut writer = w;
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if writer.write_all(msg.as_bytes()).await.is_err() {
                    break;
                }
                if writer.write_all(b"\n").await.is_err() {
                    break;
                }
                let _ = writer.flush().await;
            }
        });

        // 报到：有配对码就自报家门，否则用预设的 id
        let caps = json!({
            "os": self.os,
            "arch": self.arch,
            "tags": self.tags,
            "software": probe_software(),
            "cpu": 0,
            "commands": ["shell", "screenshot", "windows", "click", "type", "sw", "speak"],
        });
        let hello = match &self.code {
            Some(code) => Envelope::new(
                "node.enroll",
                "",
                json!({ "code": code, "hostname": self.id, "caps": caps, "agent": "nexusd-0.4" }),
            ),
            None => Envelope::new(
                "node.hello",
                "",
                json!({ "node_id": self.id, "caps": caps, "agent": "nexusd-0.4" }),
            ),
        };
        let _ = tx.send(line(&hello));
        // 上次进程被落下还在跑的，接上
        reattach(tx.clone()).await;
        // 顺手清掉 7 天前的日志（记账文件不动）
        let n = prune_jobs(7.0 * 86400.0);
        if n > 0 {
            eprintln!("[agent] 清理了 {n} 个过期任务日志");
        }

        // 心跳
        let hb_tx = tx.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(1000));
            loop {
                iv.tick().await;
                let hb = Envelope::new("node.heartbeat", "", json!({ "load": 0.1 }));
                if hb_tx.send(line(&hb)).is_err() {
                    break;
                }
            }
        });

        // 收指令
        let running: Running = Arc::new(Mutex::new(HashMap::new()));
        let mut reader = BufReader::new(r).lines();
        while let Ok(Some(raw)) = reader.next_line().await {
            let Ok(env) = serde_json::from_str::<Envelope>(&raw) else {
                continue;
            };
            match env.kind.as_str() {
                "job.dispatch" => {
                    let cmd = env
                        .payload
                        .get("cmd")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let cid = env.corr_id.clone();
                    let envs = parse_env(&env);
                    let tx2 = tx.clone();
                    let run2 = running.clone();
                    tokio::spawn(async move { exec(tx2, run2, cid, cmd, envs).await });
                }
                "job.cancel" => {
                    let pid = running.lock().expect("running").remove(&env.corr_id);
                    if let Some(pid) = pid {
                        kill_pid(pid).await;
                    }
                }
                "file.push" => {
                    let path = env.payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let want = env
                        .payload
                        .get("sha256")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let data = B64
                        .decode(env.payload.get("data_b64").and_then(|v| v.as_str()).unwrap_or(""))
                        .unwrap_or_default();
                    let got = nexus_protocol::sha256_hex(&data);
                    // 分片模式：带 seq/total 时按块追加
                    if let Some(seq) = env.payload.get("seq").and_then(|v| v.as_u64()) {
                        let total = env
                            .payload
                            .get("total")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(1) as usize;
                        let reply = match write_chunk(path, seq as usize, total, &want, &data) {
                            Ok((have, dup)) => Envelope::new(
                                "file.result",
                                &env.corr_id,
                                json!({
                                    "ok": true, "name": path, "received": have,
                                    "duplicate": dup, "done": have == total,
                                }),
                            ),
                            Err(e) => Envelope::new(
                                "file.result",
                                &env.corr_id,
                                json!({ "ok": false, "error": e.to_string() }),
                            ),
                        };
                        let _ = tx.send(line(&reply));
                        continue;
                    }
                    let reply = if !want.is_empty() && want != got {
                        Envelope::new(
                            "file.result",
                            &env.corr_id,
                            json!({ "ok": false, "error": format!("校验不通过：{got} != {want}") }),
                        )
                    } else {
                        match write_file(path, &data) {
                            Ok(n) => Envelope::new(
                                "file.result",
                                &env.corr_id,
                                json!({ "ok": true, "bytes": n, "name": path, "sha256": got }),
                            ),
                            Err(e) => Envelope::new(
                                "file.result",
                                &env.corr_id,
                                json!({ "ok": false, "error": e.to_string() }),
                            ),
                        }
                    };
                    let _ = tx.send(line(&reply));
                }
                "file.stat" => {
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
                "file.recv.prepare" => {
                    let path = env
                        .payload
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let sha = env
                        .payload
                        .get("sha256")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let total = env.payload.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
                    let cid = env.corr_id.clone();
                    let tx2 = tx.clone();
                    tokio::spawn(async move { recv_direct(tx2, cid, path, sha, total).await });
                }
                "file.send.direct" => {
                    let host = env
                        .payload
                        .get("host")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let port = env.payload.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                    let path = env
                        .payload
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let cid = env.corr_id.clone();
                    let tx2 = tx.clone();
                    tokio::spawn(async move {
                        if let Err(e) = send_direct(tx2.clone(), cid.clone(), host, port, path).await {
                            let _ = tx2.send(line(&Envelope::new(
                                "file.send.done",
                                &cid,
                                json!({ "ok": false, "error": e.to_string() }),
                            )));
                        }
                    });
                }
                "file.pull" => {
                    let path = env.payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let max = env
                        .payload
                        .get("max_bytes")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(1_048_576) as usize;
                    let reply = match read_file(path, max) {
                        Ok(data) => Envelope::new(
                            "file.result",
                            &env.corr_id,
                            json!({
                                "ok": true,
                                "bytes": data.len(),
                                "name": path,
                                "sha256": nexus_protocol::sha256_hex(&data),
                                "data_b64": B64.encode(&data),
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
                _ => {}
            }
        }
        Ok(())
    }
}

/// 从 dispatch 载荷里取环境变量。
fn parse_env(env: &Envelope) -> Vec<(String, String)> {
    env.payload
        .get("env")
        .and_then(|v| v.as_object())
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// 每个任务的日志和记账放在 `jobs/` 下：进程被 agent 重启抛下后还能接上。
fn jobs_dir() -> std::path::PathBuf {
    let d = artifact_dir().join("jobs");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn journal_path(cid: &str) -> std::path::PathBuf {
    jobs_dir().join(format!("{cid}.json"))
}

fn log_path(cid: &str) -> std::path::PathBuf {
    jobs_dir().join(format!("{cid}.log"))
}

fn save_journal(cid: &str, pid: u32, cmd: &str, offset: u64) {
    let body = json!({
        "pid": pid,
        "cmd": cmd,
        "offset": offset,
        "log": log_path(cid).to_string_lossy(),
        "started": now_secs(),
    });
    let _ = std::fs::write(journal_path(cid), body.to_string());
}

fn load_journals() -> Vec<(String, serde_json::Value)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(jobs_dir()) else {
        return out;
    };
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|x| x.to_str()) else {
            continue;
        };
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
        {
            out.push((stem.to_string(), v));
        }
    }
    out
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 清理老日志：任务日志和记账文件不该无限增长。
fn prune_jobs(max_age_secs: f64) -> usize {
    let mut removed = 0;
    let Ok(rd) = std::fs::read_dir(jobs_dir()) else {
        return 0;
    };
    let now = now_secs();
    for e in rd.flatten() {
        let path = e.path();
        let Ok(meta) = e.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = now
            - modified
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(now);
        // 只动 .log / .part 一类，绝不碰还在跑的任务的 .json 记账
        let is_json = path.extension().and_then(|x| x.to_str()) == Some("json");
        if !is_json && age > max_age_secs && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 进程还活着吗？（Linux 看 /proc，Windows 用 tasklist）
fn pid_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()),
            Err(_) => false,
        }
    } else {
        // 僵尸进程在 /proc 里还在，但已经没有意义了：读 stat 的第二列看状态
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        // 格式：pid (comm) state ...；comm 可能带空格，所以从右括号之后取
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            return true;
        };
        !rest.trim_start().starts_with('Z')
    }
}

/// 从日志尾部找退出码标记（`__NEXUS_EXIT:n`）。
fn read_exit_code(cid: &str) -> i32 {
    let text = std::fs::read_to_string(log_path(cid)).unwrap_or_default();
    for line in text.lines().rev() {
        if let Some(rest) = line.trim().strip_prefix("__NEXUS_EXIT:") {
            return rest.trim().parse().unwrap_or(-1);
        }
    }
    -1
}

/// agent 重启后被抛下的任务：接着把日志读出来、等它结束、补报结果。
async fn reattach(tx: mpsc::UnboundedSender<String>) {
    // 每次连上都会调用；同一个任务只接一次，否则重复通知、重复结果
    static DONE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    let seen = DONE.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));

    let journals = load_journals();
    eprintln!(
        "[reattach] 扫描 {} → {} 个遗留任务（cwd={:?}）",
        jobs_dir().display(),
        journals.len(),
        std::env::current_dir().ok()
    );
    for (cid, j) in journals {
        {
            let mut s = seen.lock().expect("seen");
            if !s.insert(cid.clone()) {
                eprintln!("[reattach] {cid} 已经接过，跳过");
                continue;
            }
        }
        let pid = j.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let offset = j.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
        if pid == 0 {
            let _ = std::fs::remove_file(journal_path(&cid));
            continue;
        }
        eprintln!(
            "[reattach] {cid} pid={pid} alive={} offset={offset}",
            pid_alive(pid)
        );
        if !pid_alive(pid) {
            // 进程在 agent 不在的时候就跑完了：日志和退出码都还在，补报一次
            let tx2 = tx.clone();
            tokio::spawn(async move {
                let _ = tx2.send(line(&Envelope::new(
                    "step.stdout",
                    &cid,
                    json!({ "line": "（agent 重启时这个任务已经跑完，补报结果）" }),
                )));
                // 先把剩下的日志补出来
                let end = drain_log(&cid, &tx2, offset);
                let _ = end;
                let code = read_exit_code(&cid);
                eprintln!("[reattach] {cid} 已结束，补报 exit={code}");
                match tx2.send(line(&Envelope::new(
                    "step.result",
                    &cid,
                    json!({ "exit_code": code, "duration_s": 0.0, "artifacts": [] }),
                ))) {
                    Ok(_) => eprintln!("[reattach] {cid} 补报已投递"),
                    Err(e) => eprintln!("[reattach] {cid} 补报投递失败：{e}"),
                }
                let _ = std::fs::remove_file(journal_path(&cid));
            });
            continue;
        }
        let tx2 = tx.clone();
        tokio::spawn(async move {
            let _ = tx2.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("（agent 重启过，已接上还在跑的进程 pid={pid}）") }),
            )));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let watcher = {
                let stop2 = stop.clone();
                let cid2 = cid.clone();
                tokio::spawn(async move {
                    while pid_alive(pid) {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                    }
                    stop2.store(true, std::sync::atomic::Ordering::Relaxed);
                    let _ = cid2;
                })
            };
            let _ = pump_log(&cid, &tx2, offset, stop.clone(), pid).await;
            let _ = watcher.await;
            let code = read_exit_code(&cid);
            let _ = tx2.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": code, "duration_s": 0.0, "artifacts": [] }),
            )));
            let _ = std::fs::remove_file(journal_path(&cid));
        });
    }
}

/// 把日志文件里**完整的行**从 `from` 开始发出去，返回新的字节位置。
///
/// 只消费到最后一个换行符：半行留着下次读，免得把一行拆成两半。
fn drain_log(cid: &str, tx: &mpsc::UnboundedSender<String>, from: u64) -> u64 {
    let Ok(data) = std::fs::read(log_path(cid)) else {
        return from;
    };
    if (data.len() as u64) <= from {
        return from;
    }
    let start = from as usize;
    let chunk = &data[start..];
    let Some(last_nl) = chunk.iter().rposition(|b| *b == b'\n') else {
        return from;
    };
    let text = String::from_utf8_lossy(&chunk[..=last_nl]).to_string();
    for raw in text.lines() {
        let text_line = raw.trim_end_matches('\r');
        if text_line.trim().is_empty() || text_line.trim_start().starts_with("__NEXUS_EXIT:") {
            continue;
        }
        let _ = tx.send(line(&Envelope::new(
            "step.stdout",
            cid,
            json!({ "line": text_line }),
        )));
    }
    (start + last_nl + 1) as u64
}

/// 追日志直到 `stop` 被置位；返回最终位置。
async fn pump_log(
    cid: &str,
    tx: &mpsc::UnboundedSender<String>,
    start: u64,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pid: u32,
) -> u64 {
    let mut from = start;
    loop {
        from = drain_log(cid, tx, from);
        // 记下读到哪了：agent 万一再被重启，重连时不会把已经发过的行再发一遍
        if pid != 0 {
            save_journal(cid, pid, "", from);
        }
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return drain_log(cid, tx, from);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn exec(
    tx: mpsc::UnboundedSender<String>,
    running: Running,
    cid: String,
    cmd: String,
    envs: Vec<(String, String)>,
) {
    if cmd.trim().eq_ignore_ascii_case("screenshot") || cmd.trim() == "截图" {
        capture(tx, cid).await;
        return;
    }
    if cmd.trim().eq_ignore_ascii_case("windows") || cmd.trim() == "窗口" {
        list_windows(tx, cid).await;
        return;
    }
    if let Some(text) = speak_text(&cmd) {
        speak(tx, cid, text.to_string()).await;
        return;
    }
    if cmd.trim().eq_ignore_ascii_case("sw") || cmd.trim() == "软件" {
        list_software(tx, cid).await;
        return;
    }
    {
        let c = cmd.trim();
        let lower = c.to_lowercase();
        if lower.starts_with("click ") || lower.starts_with("type ") || lower.starts_with("key ") {
            gui_action(tx, cid, c).await;
            return;
        }
    }
    let t0 = Instant::now();
    let mut command = if cfg!(windows) {
        // Windows 上把命令写进 .cmd 再执行：
        // 直接把含引号的命令塞给 cmd /C 会被 Rust 的参数转义弄坏
        // （\" 不是 cmd 的转义），带空格的路径尤其容易踩。
        let dir = artifact_dir();
        let script = dir.join(format!("cmd-{}.cmd", cid.replace(|c: char| !c.is_ascii_alphanumeric(), "")));
        let mut body = String::from("@echo off\r\n");
        body.push_str(&cmd);
        // 退出码写进日志：agent 重启后接上时，子进程已经不是我们的了，
        // 只能靠这行标记还原结果。
        body.push_str("\r\necho __NEXUS_EXIT:%ERRORLEVEL%\r\n");
        let _ = std::fs::write(&script, body);
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(&script);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(format!("{cmd}; echo \"__NEXUS_EXIT:$?\""));
        c
    };
    // 派发时带的环境变量
    for (k, v) in &envs {
        command.env(k, v);
    }
    // 输出直接写日志文件：管道一断（agent 被重启）子进程的输出就丢了，
    // 写文件则不管 agent 在不在，内容都在。
    let log_file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(&cid))
    {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("建日志失败：{e}") }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
            return;
        }
    };
    let log_err = log_file.try_clone().ok();
    command.stdout(std::process::Stdio::from(log_file));
    if let Some(le) = log_err {
        command.stderr(std::process::Stdio::from(le));
    } else {
        command.stderr(std::process::Stdio::null());
    }

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(line(&Envelope::new(
                "step.stdout",
                &cid,
                json!({ "line": format!("启动失败：{e}") }),
            )));
            let _ = tx.send(line(&Envelope::new(
                "step.result",
                &cid,
                json!({ "exit_code": -1, "duration_s": 0.0, "artifacts": [] }),
            )));
            return;
        }
    };

    if let Some(pid) = child.id() {
        running.lock().expect("running").insert(cid.clone(), pid);
        save_journal(&cid, pid, &cmd, 0);
    }

    // 实时显示：追着日志文件读
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pump_tx = tx.clone();
    let pump_cid = cid.clone();
    let pump_stop = stop.clone();
    let pump_pid = child.id().unwrap_or(0);
    let pump = tokio::spawn(async move { pump_log(&pump_cid, &pump_tx, 0, pump_stop, pump_pid).await });

    let code = child.wait().await.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = pump.await;
    running.lock().expect("running").remove(&cid);
    let _ = std::fs::remove_file(journal_path(&cid));
    let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    let _ = tx.send(line(&Envelope::new(
        "step.result",
        &cid,
        json!({ "exit_code": code, "duration_s": dur, "artifacts": [] }),
    )));
}


/// 这条命令是不是"说出来"？返回要念的文本。
///
/// 支持 `speak 你好` 和 `说 你好` 两种写法。
fn speak_text(cmd: &str) -> Option<&str> {
    let t = cmd.trim();
    for prefix in ["speak ", "speak:", "说 ", "说：", "说:"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

/// 从命令输出里抠版本号。
///
/// 各家输出五花八门：`Python 3.12.3`、`v22.1.0`、`git version 2.43.0`、
/// `Docker version 27.0.3, build ...`。统一抠出第一段像版本号的数字。
fn parse_version(raw: &str) -> Option<String> {
    for token in raw.split_whitespace() {
        let t = token.trim_start_matches('v');
        let core = t.split([',', '-']).next().unwrap_or("");
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() >= 2
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        {
            return Some(core.to_string());
        }
    }
    None
}

/// 启动时探测几个常见运行时/工具。只跑很快的命令，找不到就跳过。
fn probe_software() -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let probes: [(&str, [&str; 1]); 5] = [
        ("python3", ["--version"]),
        ("python", ["--version"]),
        ("node", ["-v"]),
        ("git", ["--version"]),
        ("docker", ["--version"]),
    ];
    for (bin, args) in probes {
        if let Ok(o) = std::process::Command::new(bin).args(args).output() {
            let text = String::from_utf8_lossy(&o.stdout).to_string()
                + &String::from_utf8_lossy(&o.stderr);
            if let Some(v) = parse_version(&text) {
                out.entry(bin.to_string()).or_insert(v);
            }
        }
    }
    // python 和 python3 通常指向同一个解释器，只留一条
    if out.contains_key("python3") {
        out.remove("python");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(name: &str) -> String {
        let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.push("target");
        p.push("filetest");
        let _ = std::fs::create_dir_all(&p);
        p.push(name);
        p.to_string_lossy().to_string()
    }

    #[test]
    fn speak_prefixes() {
        assert_eq!(speak_text("speak 你好"), Some("你好"));
        assert_eq!(speak_text("说 任务完成了"), Some("任务完成了"));
        assert_eq!(speak_text("说：好了"), Some("好了"));
        assert_eq!(speak_text("speak"), None, "没内容就不念");
        assert_eq!(speak_text("echo hi"), None);
    }

    #[test]
    fn quoting_is_safe() {
        assert_eq!(ps_single_quote("it's"), "'it''s'");
        assert_eq!(sh_single_quote("it's"), "'it'\"'\"'s'");
    }

    #[test]
    fn version_strings_are_parsed_from_noise() {
        assert_eq!(parse_version("Python 3.12.3").unwrap(), "3.12.3");
        assert_eq!(parse_version("v22.1.0").unwrap(), "22.1.0");
        assert_eq!(parse_version("git version 2.43.0").unwrap(), "2.43.0");
        assert_eq!(
            parse_version("Docker version 27.0.3, build 7d4bcd8").unwrap(),
            "27.0.3"
        );
        assert!(parse_version("command not found").is_none());
        assert!(parse_version("").is_none());
    }

    #[test]
    fn write_then_read_roundtrip() {
        let path = tmp_path("a.txt");
        write_file(&path, b"hello file").unwrap();
        let back = read_file(&path, 1024).unwrap();
        assert_eq!(back, b"hello file");
    }

    #[test]
    fn read_respects_limit() {
        let path = tmp_path("big.bin");
        write_file(&path, &[0u8; 2048]).unwrap();
        assert!(read_file(&path, 1024).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn write_creates_parent_dirs() {
        let path = tmp_path("deep/nested/c.txt");
        write_file(&path, b"x").unwrap();
        assert!(std::path::Path::new(&path).exists());
        let _ = std::fs::remove_file(&path);
    }
}






















#[cfg(test)]
mod chunk_tests {
    use super::*;

    fn tmp(name: &str) -> String {
        let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.push("target");
        p.push("chunktest");
        let _ = std::fs::create_dir_all(&p);
        p.push(name);
        p.to_string_lossy().to_string()
    }

    fn clean(path: &str) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{path}.part"));
        let _ = std::fs::remove_file(format!("{path}.part.idx"));
    }

    #[test]
    fn chunks_are_appended_in_order() {
        let path = tmp("a.bin");
        clean(&path);
        let whole = b"hello world";
        let sha = nexus_protocol::sha256_hex(whole);

        // 三块：hello / wor / ld
        assert_eq!(write_chunk(&path, 0, 3, &sha, b"hello ").unwrap(), (1, false));
        assert_eq!(write_chunk(&path, 1, 3, &sha, b"wor").unwrap(), (2, false));
        // 重传场景：第 1 块又来了 → 跳过，不重复追加
        assert_eq!(write_chunk(&path, 1, 3, &sha, b"wor").unwrap(), (2, true));
        assert_eq!(write_chunk(&path, 2, 3, &sha, b"ld").unwrap().0, 3);

        assert_eq!(std::fs::read(&path).unwrap(), whole, "最终文件应当和原文件一致");
        assert!(!std::path::Path::new(&format!("{path}.part")).exists(), "临时文件应当收掉");
        clean(&path);
    }

    #[test]
    fn concurrent_paths_do_not_interfere() {
        let a = tmp("p-a.bin");
        let b = tmp("p-b.bin");
        clean(&a);
        clean(&b);

        let da = b"aaaa-part1-part2";
        let db = b"bbbb-part1-part2";
        let sa = nexus_protocol::sha256_hex(da);
        let sb = nexus_protocol::sha256_hex(db);

        // 交错写入两条传输
        assert_eq!(write_chunk(&a, 0, 2, &sa, b"aaaa-part1-").unwrap().0, 1);
        assert_eq!(write_chunk(&b, 0, 2, &sb, b"bbbb-part1-").unwrap().0, 1);
        assert_eq!(write_chunk(&a, 1, 2, &sa, b"part2").unwrap().0, 2);
        assert_eq!(write_chunk(&b, 1, 2, &sb, b"part2").unwrap().0, 2);

        assert_eq!(std::fs::read(&a).unwrap(), da);
        assert_eq!(std::fs::read(&b).unwrap(), db);
        clean(&a);
        clean(&b);
    }

    #[test]
    fn same_path_from_two_transfers_is_refused() {
        let p = tmp("p-busy.bin");
        clean(&p);
        let first = b"first-file-content";
        let second = b"second-file-content";
        write_chunk(&p, 0, 2, &nexus_protocol::sha256_hex(first), b"first-").unwrap();

        // 另一条传输想写同一个路径：必须明确报错，而不是把第一条踩坏
        let err = write_chunk(&p, 0, 2, &nexus_protocol::sha256_hex(second), b"second").unwrap_err();
        assert!(err.to_string().contains("正在被另一条传输写入"), "{err}");
        assert!(!std::path::Path::new(&p).exists(), "第一条还没写完，不该产出成品");
        clean(&p);
    }

    #[test]
    fn resume_state_is_bound_to_the_file_hash() {
        let path = tmp("d.bin");
        clean(&path);
        let first = b"AAAA";
        let sha1 = nexus_protocol::sha256_hex(first);
        write_chunk(&path, 0, 2, &sha1, b"AA").unwrap();

        // 同一个路径、换了文件：刚写过（2 分钟内）算"正在被占用"，要明确拒绝
        let second = b"BBBB";
        let sha2 = nexus_protocol::sha256_hex(second);
        let busy = write_chunk(&path, 0, 2, &sha2, b"BB").unwrap_err();
        assert!(busy.to_string().contains("正在被另一条传输写入"), "{busy}");

        // 把上次的时间戳改成 10 分钟前，模拟"上一次早死了" → 允许从头来
        std::fs::write(
            format!("{path}.part.idx"),
            format!("{sha1}\n1\n{}\n", 1796000000.0_f64 - 600.0),
        )
        .unwrap();
        let (have, dup) = write_chunk(&path, 0, 2, &sha2, b"BB").unwrap();
        assert_eq!((have, dup), (1, false), "换文件后应当从 0 重新开始");
        let (have2, _) = write_chunk(&path, 1, 2, &sha2, b"BB").unwrap();
        assert_eq!(have2, 2);
        assert_eq!(std::fs::read(&path).unwrap(), second, "落的必须是新文件");
        clean(&path);
    }

    #[test]
    fn out_of_order_chunks_are_rejected() {
        let path = tmp("b.bin");
        clean(&path);
        let err = write_chunk(&path, 2, 3, "", b"x").unwrap_err();
        assert!(err.to_string().contains("乱序"), "{err}");
        clean(&path);
    }

    #[test]
    fn bad_whole_checksum_discards_the_file() {
        let path = tmp("c.bin");
        clean(&path);
        let err = write_chunk(&path, 0, 1, "deadbeef", b"abc").unwrap_err();
        assert!(err.to_string().contains("校验"), "{err}");
        assert!(!std::path::Path::new(&path).exists(), "坏文件不该留下");
        clean(&path);
    }
}


#[cfg(test)]
mod direct_tests {
    use super::*;

    fn tmp(name: &str) -> String {
        let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.push("target");
        p.push("directtest");
        let _ = std::fs::create_dir_all(&p);
        p.push(name);
        p.to_string_lossy().to_string()
    }

    /// 真的开一个端口、真的连过去、真的校验哈希。
    #[tokio::test]
    async fn direct_roundtrip_over_tcp() {
        let payload = b"direct-transfer-payload-0123456789".to_vec();
        let sha = nexus_protocol::sha256_hex(&payload);

        let src_path = tmp("src.bin");
        let dst_path = tmp("dst.bin");
        for p in [&src_path, &dst_path] {
            let _ = std::fs::remove_file(p);
        }
        std::fs::write(&src_path, &payload).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let recv_handle = tokio::spawn(recv_direct(
            tx,
            "C-RECV".to_string(),
            dst_path.clone(),
            sha.clone(),
            payload.len() as u64,
        ));

        // 第一条消息是 ready，里面有端口
        let first = rx.recv().await.expect("应当收到 ready");
        let v: serde_json::Value = serde_json::from_str(first.trim()).unwrap();
        assert_eq!(v["type"], "file.recv.ready");
        assert_eq!(v["payload"]["ok"], true);
        let port = v["payload"]["port"].as_u64().expect("要有端口") as u16;

        let (tx2, mut rx2) = mpsc::unbounded_channel::<String>();
        send_direct(
            tx2,
            "C-SEND".to_string(),
            "127.0.0.1".to_string(),
            port,
            src_path.clone(),
        )
        .await
        .expect("发送应当成功");

        let sent: serde_json::Value = serde_json::from_str(rx2.recv().await.unwrap().trim()).unwrap();
        assert_eq!(sent["type"], "file.send.done");
        assert_eq!(sent["payload"]["ok"], true);

        // 接收方收完会回一条 done
        let done = loop {
            let msg = rx.recv().await.expect("应当收到 done");
            let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
            if v["type"] == "file.recv.done" {
                break v;
            }
        };
        assert_eq!(done["payload"]["ok"], true, "{}", done);
        assert_eq!(std::fs::read(&dst_path).unwrap(), payload, "落地内容要和源文件一致");
        assert!(!std::path::Path::new(&format!("{dst_path}.direct")).exists(), "临时文件要收掉");
        recv_handle.await.unwrap();
    }

    #[tokio::test]
    async fn direct_recv_rejects_wrong_checksum() {
        let payload = b"abc".to_vec();
        let dst_path = tmp("bad.bin");
        let _ = std::fs::remove_file(&dst_path);
        let src_path = tmp("bad-src.bin");
        std::fs::write(&src_path, &payload).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(recv_direct(
            tx,
            "C-BAD".to_string(),
            dst_path.clone(),
            "deadbeef".to_string(),
            payload.len() as u64,
        ));
        let first = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(first.trim()).unwrap();
        let port = v["payload"]["port"].as_u64().unwrap() as u16;

        let (tx2, _rx2) = mpsc::unbounded_channel::<String>();
        send_direct(tx2, "C-S".into(), "127.0.0.1".into(), port, src_path)
            .await
            .unwrap();

        let done = loop {
            let msg = rx.recv().await.expect("应当收到 done");
            let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
            if v["type"] == "file.recv.done" {
                break v;
            }
        };
        assert_eq!(done["payload"]["ok"], false, "哈希不对必须判失败");
        assert!(!std::path::Path::new(&dst_path).exists(), "坏文件不该落地");
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;

    fn job(name: &str) -> String {
        let id = format!("test-{name}");
        let _ = std::fs::remove_file(log_path(&id));
        let _ = std::fs::remove_file(journal_path(&id));
        id
    }

    #[tokio::test]
    async fn drain_sends_complete_lines_and_keeps_partial() {
        let id = job("drain");
        std::fs::write(log_path(&id), "one\ntwo\nthr").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        let from = drain_log(&id, &tx, 0);
        let a = rx.recv().await.unwrap();
        let b = rx.recv().await.unwrap();
        let va: serde_json::Value = serde_json::from_str(a.trim()).unwrap();
        let vb: serde_json::Value = serde_json::from_str(b.trim()).unwrap();
        assert_eq!(va["payload"]["line"], "one");
        assert_eq!(vb["payload"]["line"], "two");
        assert!(rx.try_recv().is_err(), "半行不能发出去");
        assert_eq!(from, 8, "两个完整行共 8 字节");

        // 补上剩下的半行，从 from 继续读
        std::fs::write(log_path(&id), "one\ntwo\nthree\n").unwrap();
        let from2 = drain_log(&id, &tx, from);
        let c = rx.recv().await.unwrap();
        let vc: serde_json::Value = serde_json::from_str(c.trim()).unwrap();
        assert_eq!(vc["payload"]["line"], "three");
        assert_eq!(from2, 14);
    }

    #[tokio::test]
    async fn exit_marker_is_filtered_and_readable() {
        let id = job("marker");
        std::fs::write(log_path(&id), "hello\n__NEXUS_EXIT:7\n").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        drain_log(&id, &tx, 0);
        let msg = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
        assert_eq!(v["payload"]["line"], "hello");
        assert!(rx.try_recv().is_err(), "退出码标记不该展示给用户");
        assert_eq!(read_exit_code(&id), 7, "但重连时要能读出来");
    }

    #[test]
    fn prune_removes_old_logs_but_keeps_journals() {
        let id = job("prune");
        let log = log_path(&id);
        std::fs::write(&log, "old\n").unwrap();
        save_journal(&id, 1, "x", 0);

        // 把日志的修改时间改到 10 天前
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(10 * 86400);
        let f = std::fs::OpenOptions::new().write(true).open(&log).unwrap();
        f.set_modified(old).unwrap();

        let removed = prune_jobs(7.0 * 86400.0);
        assert!(removed >= 1, "应当清掉过期日志");
        assert!(!log.exists(), "老日志该没了");
        assert!(journal_path(&id).exists(), "记账文件不能动");
        let _ = std::fs::remove_file(journal_path(&id));
    }

    #[test]
    fn journal_roundtrip() {
        let id = job("journal");
        save_journal(&id, 4242, "echo hi", 12);
        let all = load_journals();
        let (_, j) = all.iter().find(|(c, _)| c == &id).expect("应当能读回来");
        assert_eq!(j["pid"], 4242);
        assert_eq!(j["offset"], 12);
        assert_eq!(j["cmd"], "echo hi");
        let _ = std::fs::remove_file(journal_path(&id));
    }
}

#[cfg(test)]
mod reattach_tests {
    use super::*;

    /// reattach 用的是进程级的去重表，测试之间必须串行，否则互相把任务"接"走
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn fresh(name: &str) -> String {
        let nano = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = format!("rt-{name}-{nano}");
        let _ = std::fs::remove_file(journal_path(&id));
        let _ = std::fs::remove_file(log_path(&id));
        id
    }

    /// 进程早就没了、日志和退出码都在：重启后要把结果补上，而不是一删了之。
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn reattach_reports_finished_jobs() {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let id = fresh("done");
        std::fs::write(log_path(&id), "boom\n__NEXUS_EXIT:3\n").unwrap();
        save_journal(&id, 999_999, "", 0);

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        reattach(tx).await;

        let mut saw_notice = false;
        let mut exit_code = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            // 超时只是"这条还没来"，继续等——之前这里 break 了，
            // 消息间隔稍大就会误判成失败
            let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
            else {
                continue;
            };
            let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
            if v["corr_id"] != serde_json::json!(id) {
                continue; // 别的测试的记账，跳过
            }
            match v["type"].as_str().unwrap_or("") {
                "step.stdout" => {
                    let line = v["payload"]["line"].as_str().unwrap_or("");
                    if line.contains("已经跑完") {
                        saw_notice = true;
                    }
                }
                "step.result" => {
                    exit_code = v["payload"]["exit_code"].as_i64();
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_notice, "应当先说明「已经跑完，补报结果」");
        assert_eq!(exit_code, Some(3), "退出码要从日志标记里还原");
        assert!(!journal_path(&id).exists(), "补报后记账应当清掉");
        let _ = std::fs::remove_file(log_path(&id));
    }

    /// 同一个任务不会被接第二次（每次重连都会调用 reattach）。
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn reattach_is_idempotent() {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let id = fresh("dup");
        std::fs::write(log_path(&id), "x\n__NEXUS_EXIT:0\n").unwrap();
        save_journal(&id, 999_998, "", 0);

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        reattach(tx.clone()).await;
        // 等第一条结果
        let mut first = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
            else {
                continue;
            };
            let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
            if v["corr_id"] != serde_json::json!(id) {
                continue;
            }
            if v["type"] == "step.result" {
                first = Some(());
                break;
            }
        }
        assert!(first.is_some(), "第一次要补报");

        // 再调用一次：不该再发任何结果
        reattach(tx).await;
        let mut dup = false;
        let until = tokio::time::Instant::now() + Duration::from_millis(800);
        while tokio::time::Instant::now() < until {
            let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            else {
                continue;
            };
            let v: serde_json::Value = serde_json::from_str(msg.trim()).unwrap();
            if v["corr_id"] == serde_json::json!(id) && v["type"] == "step.result" {
                dup = true;
                break;
            }
        }
        assert!(!dup, "同一个任务不该被接两次");
        let _ = std::fs::remove_file(log_path(&id));
    }
}
