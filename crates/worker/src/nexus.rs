use crate::{net, setting};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Write},
    time::Duration,
};

#[derive(Deserialize)]
struct Snapshot {
    version: String,
    nodes: Vec<LegacyDevice>,
}

#[derive(Deserialize, Serialize)]
struct LegacyDevice {
    id: String,
    name: String,
    os: String,
    arch: String,
    #[serde(default)]
    tags: Vec<String>,
    status: String,
    #[serde(default)]
    quarantined: bool,
    #[serde(default)]
    revoked: bool,
}

/// Reads the Nexus 1.1.8 snapshot contract without copying chat, jobs or credentials.
pub fn inventory(base: &str) -> Result<()> {
    let base = net::endpoint(base)?;
    let token = setting("CRAFTING_TABLE_NEXUS_TOKEN")
        .context("请在当前进程设置 CRAFTING_TABLE_NEXUS_TOKEN")?;
    ensure!(!token.trim().is_empty(), "需要 Nexus 读取凭据");
    let url = format!("{}/api/state", base.as_str().trim_end_matches('/'));
    let client = net::client(Duration::from_secs(15), None)?;
    let result = net::response(
        client
            .get(&url)
            .set("Authorization", &format!("Bearer {token}"))
            .call(),
    )?;
    let data: Snapshot = net::read_json(result, 8 * 1024 * 1024)?;
    let mut out = io::stdout().lock();
    serde_json::to_writer_pretty(
        &mut out,
        &serde_json::json!({"source":"nexus","version":data.version,"devices":data.nodes}),
    )?;
    writeln!(out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nexus_snapshot_keeps_only_inventory() -> Result<()> {
        let s: Snapshot = serde_json::from_value(
            serde_json::json!({"version":"1.1.8","thread":"private","jobs":[{}],
            "nodes":[{"id":"pi","name":"树莓派","os":"linux","arch":"aarch64","status":"online","commands":["unused"]}]}),
        )?;
        let entry = serde_json::to_value(&s.nodes[0])?;
        assert!(entry.get("commands").is_none() && entry["arch"] == "aarch64");
        Ok(())
    }
}
