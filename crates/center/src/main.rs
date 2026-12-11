mod activity;
mod api;
mod attachments;
mod auth;
mod capabilities;
mod chatgpt;
mod cloud_codex;
mod devices;
mod discovery;
mod dispatch;
#[path = "../../../shared/display_icons.rs"]
mod display_icons;
mod dot;
mod error;
mod jobs;
mod library;
mod media_process;
mod model_catalog;
#[path = "../../../shared/model_providers.rs"]
mod model_providers;
mod model_settings;
mod previews;
mod project_history;
mod references;
mod replies;
mod research;
mod search;
mod storage;
mod subagents;
mod synchronization;
mod validate;
mod vault;
#[path = "../../../shared/workspaces.rs"]
mod workspaces;

#[cfg(test)]
mod tests;

use std::{
    env, fs,
    net::IpAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use storage::Store;

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 8765;
const DEFAULT_URL: &str = "http://127.0.0.1:8765";
const USAGE: &str = "工作台中心（Crafting Table Center）\n\n\
    crafting-table-center [--data PATH] [--qa] serve [--bind IP] [--port PORT]\n\
    crafting-table-center [--data PATH] [--qa] pair DEVICE --out PATH [--server URL]\n\
    crafting-table-center [--data PATH] [--qa] revoke DEVICE\n\
    crafting-table-center --version";

enum Command {
    Serve {
        bind: IpAddr,
        port: u16,
    },
    Pair {
        device: String,
        url: String,
        output: PathBuf,
    },
    Revoke {
        device: String,
    },
}

fn arguments() -> Result<Option<(PathBuf, bool, Command)>> {
    let mut args = env::args_os().skip(1).peekable();
    let explicit_data = args.next_if_eq("--data").is_some();
    let folder = if explicit_data {
        args.next().context("--data 需要数据目录。")?.into()
    } else {
        PathBuf::from("state-rust")
    };
    let qa = args.next_if_eq("--qa").is_some();
    ensure!(!qa || explicit_data, "验收中枢需要用 --data 指定独立目录。");
    let command = match args.next().as_deref().and_then(|arg| arg.to_str()) {
        None | Some("--help" | "-h") => {
            println!("{USAGE}");
            return Ok(None);
        }
        Some("--version" | "-V") => {
            println!(
                "工作台中心（Crafting Table Center）{}",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(None);
        }
        Some("serve" | "start") => {
            let mut bind = DEFAULT_HOST.parse()?;
            let mut port = DEFAULT_PORT;
            while let Some(option) = args.next() {
                match option.to_str() {
                    Some("--bind") => {
                        bind = args
                            .next()
                            .and_then(|arg| arg.into_string().ok())
                            .context("--bind 需要监听 IP 地址。")?
                            .parse()
                            .context("监听 IP 地址无效。")?;
                    }
                    Some("--port") => {
                        port = args
                            .next()
                            .and_then(|arg| arg.into_string().ok())
                            .context("--port 需要监听端口。")?
                            .parse()
                            .context("监听端口无效。")?;
                    }
                    _ => bail!("无法识别中心启动参数。\n{USAGE}"),
                }
            }
            Command::Serve { bind, port }
        }
        Some("pair") => {
            let device = args
                .next()
                .and_then(|arg| arg.into_string().ok())
                .context("请输入设备 ID。")?;
            let mut url = DEFAULT_URL.to_owned();
            let mut output = None;
            while let Some(option) = args.next() {
                match option.to_str() {
                    Some("--server") => {
                        url = args
                            .next()
                            .and_then(|arg| arg.into_string().ok())
                            .context("--server 需要中心地址。")?;
                    }
                    Some("--out") => {
                        output = Some(PathBuf::from(
                            args.next().context("--out 需要设备配置路径。")?,
                        ))
                    }
                    _ => bail!("无法识别设备配对参数。\n{USAGE}"),
                }
            }
            Command::Pair {
                device,
                url,
                output: output.context("请用 --out 指定设备配置路径。")?,
            }
        }
        Some("revoke") => {
            let device = args
                .next()
                .and_then(|arg| arg.into_string().ok())
                .context("请输入设备 ID。")?;
            if args.next().is_some() {
                bail!("无法识别设备撤销参数。\n{USAGE}");
            }
            Command::Revoke { device }
        }
        _ => bail!("无法识别命令。\n{USAGE}"),
    };
    Ok(Some((folder, qa, command)))
}

fn check_data_scope(folder: &Path, qa: bool) -> Result<()> {
    let marker = folder.join(".crafting-table-qa");
    if marker.try_exists()? {
        ensure!(qa, "该目录属于验收中枢，请用 --qa 启动。");
    } else if qa {
        fs::create_dir_all(folder)?;
        ensure!(
            fs::read_dir(folder)?.next().transpose()?.is_none(),
            "验收中枢需要一个空目录或已有的验收目录。"
        );
        auth::write_new(&marker, b"crafting-table-qa\n")?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let Some((folder, qa, command)) = arguments()? else {
        return Ok(());
    };
    check_data_scope(&folder, qa)?;
    let store =
        Store::open(&folder).with_context(|| format!("无法打开数据目录 {}", folder.display()))?;
    match command {
        Command::Serve { bind, port } => {
            if store.reclaim_purged().is_err() {
                eprintln!("部分已清除资料的原件暂无法清理。");
            }
            let key_path = folder.join("owner.key");
            discovery::start(store.clone());
            dot::assistant::start(store.clone());
            let owner = auth::owner_hash(&key_path)?;
            let listener = tokio::net::TcpListener::bind((bind, port))
                .await
                .context("无法监听中心地址。")?;
            let address = listener.local_addr()?;
            println!(
                "工作台中心已启动 http://{address} · 管理凭据文件 {}",
                key_path.display()
            );
            axum::serve(
                listener,
                api::router(store, owner, qa)
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown())
            .await?;
        }
        Command::Pair {
            device,
            url,
            output,
        } => {
            auth::device_id(&device)?;
            let url = auth::checked_url(&url, device == "center")?;
            let token = auth::token::<32>()?;
            let mut config = serde_json::json!({"server":url,"id":device,"token":token});
            if qa {
                config["qa"] = true.into();
            }
            let config = serde_json::to_vec_pretty(&config)?;
            auth::write_new(&output, &config)
                .with_context(|| format!("无法创建设备配置 {}", output.display()))?;
            if let Err(error) = store.pair(&device, &token) {
                fs::remove_file(&output)
                    .with_context(|| format!("{error} 无法移除未登记的设备配置。"))?;
                return Err(error.into());
            }
            println!("设备配置已写入 {}", output.display());
        }
        Command::Revoke { device } => {
            store.revoke(&device)?;
            println!("已撤销设备 {device}。");
        }
    }
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
