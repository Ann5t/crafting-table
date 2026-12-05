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

/// 列出有可见窗口的进程（Windows）/ wmctrl 列表（Linux）。
async fn list_windows(tx: mpsc::UnboundedSender<String>, cid: String) {
    let t0 = Instant::now();
    let mut command = if cfg!(windows) {
        // 用 -File 而不是 -Command：命令行里带引号/管道的字符串
        // 在 CreateProcess 那层很容易被吃掉，落成脚本文件最稳。
        let dir = artifact_dir();
        let script = dir.join("list-windows.ps1");
        let body = r#"
Get-Process | Where-Object { $_.MainWindowTitle -ne '' } | Sort-Object ProcessName | ForEach-Object {
  "{0}  {1}  {2}" -f $_.Id, $_.ProcessName, $_.MainWindowTitle
}
"#;
        let _ = std::fs::write(&script, body);
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script);
        c
    } else {
        let mut c = tokio::process::Command::new("wmctrl");
        c.arg("-l");
        c
    };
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
    pub async fn run(self) -> std::io::Result<()> {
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
            "software": {},
            "cpu": 0,
            "commands": ["shell"],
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
                    let tx2 = tx.clone();
                    let run2 = running.clone();
                    tokio::spawn(async move { exec(tx2, run2, cid, cmd).await });
                }
                "job.cancel" => {
                    let pid = running.lock().expect("running").remove(&env.corr_id);
                    if let Some(pid) = pid {
                        kill_pid(pid).await;
                    }
                }
                "file.push" => {
                    let path = env.payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let data = B64
                        .decode(env.payload.get("data_b64").and_then(|v| v.as_str()).unwrap_or(""))
                        .unwrap_or_default();
                    let reply = match write_file(path, &data) {
                        Ok(n) => Envelope::new(
                            "file.result",
                            &env.corr_id,
                            json!({ "ok": true, "bytes": n, "name": path }),
                        ),
                        Err(e) => Envelope::new(
                            "file.result",
                            &env.corr_id,
                            json!({ "ok": false, "error": e.to_string() }),
                        ),
                    };
                    let _ = tx.send(line(&reply));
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

async fn exec(tx: mpsc::UnboundedSender<String>, running: Running, cid: String, cmd: String) {
    if cmd.trim().eq_ignore_ascii_case("screenshot") || cmd.trim() == "截图" {
        capture(tx, cid).await;
        return;
    }
    if cmd.trim().eq_ignore_ascii_case("windows") || cmd.trim() == "窗口" {
        list_windows(tx, cid).await;
        return;
    }
    let t0 = Instant::now();
    let mut command = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(&cmd);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(&cmd);
        c
    };
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());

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
    }

    if let Some(out) = child.stdout.take() {
        let mut lines = BufReader::new(out).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
        }
    }
    if let Some(err) = child.stderr.take() {
        let mut lines = BufReader::new(err).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let _ = tx.send(line(&Envelope::new("step.stdout", &cid, json!({ "line": l }))));
        }
    }

    let code = child.wait().await.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    running.lock().expect("running").remove(&cid);
    let dur = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    let _ = tx.send(line(&Envelope::new(
        "step.result",
        &cid,
        json!({ "exit_code": code, "duration_s": dur, "artifacts": [] }),
    )));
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








