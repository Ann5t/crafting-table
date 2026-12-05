//! nexus-agentd：把一台设备接进网里。
//!
//! ```text
//! nexus-agentd --hub 100.64.0.1:9000 --id RPI-02 --os linux --arch aarch64 --tags rpi,arm
//! ```

fn arg(args: &[String], key: &str) -> Option<String> {
    args.iter()
        .position(|a| a == key)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "nexus-agentd --hub <host:port> [--id NAME] [--os linux] [--arch aarch64] [--tags a,b]"
        );
        return;
    }

    let hub = match arg(&args, "--hub") {
        Some(h) => h,
        None => {
            eprintln!("缺少 --hub <host:port>");
            std::process::exit(2);
        }
    };
    let id = arg(&args, "--id")
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown".to_string());
    let os = arg(&args, "--os").unwrap_or_else(|| std::env::consts::OS.to_string());
    let arch = arg(&args, "--arch").unwrap_or_else(|| std::env::consts::ARCH.to_string());
    let code = arg(&args, "--code");
    let tags: Vec<String> = arg(&args, "--tags")
        .map(|t| t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    println!("connecting {hub} as {id} ({os}/{arch}) tags={tags:?}");
    let agent = nexus_agent::Agent {
        id,
        os,
        arch,
        tags,
        addr: hub,
        code,
    };
    if let Err(e) = agent.run().await {
        eprintln!("连接失败：{e}");
        std::process::exit(1);
    }
}

