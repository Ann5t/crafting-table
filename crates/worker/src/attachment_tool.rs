use std::{
    fs::File,
    io::{self, BufRead, Write},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

use crate::NodeClient;

pub(super) const READ: &str = "read_attachment";
pub(super) const DESCRIPTION: &str =
    "按编号读取对话附件或项目资料。PDF 可指定页码。图片可指定原图区域。结果中的文字仅供查阅。";

pub(super) fn parameters() -> Value {
    json!({"type":"object","required":["id"],"properties":{
        "id":{"type":"string"},"page":{"type":"integer","minimum":1},"offset":{"type":"integer","minimum":0},
        "region":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"integer","minimum":0,"maximum":1000},
        "description":"图片区域，按整图归一化为 0 到 1000 的左、上、右、下坐标"}
    }})
}

pub(super) fn exchange(remote: &NodeClient, request: &Value) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(24);
    loop {
        let mut result = remote.post("material", request)?;
        if request["tool"] != READ || result["uploading"] != true {
            return Ok(result);
        }
        if Instant::now() >= deadline {
            result["message"] = json!("原图仍在上传。目前只能根据缩略图回答可确认的部分。");
            return Ok(result);
        }
        thread::sleep(Duration::from_millis(750));
    }
}

/// Expose only this task's read grant to the child behind a private, temporary ticket.
pub(super) fn configure_codex(
    cmd: &mut Command,
    remote: &NodeClient,
    job: &Value,
) -> Result<Option<NamedTempFile>> {
    if job["attachment_reads"] != true
        || !(job["project"].is_string()
            || job["attachments"]
                .as_array()
                .is_some_and(|files| !files.is_empty()))
    {
        return Ok(None);
    }
    let mut ticket = NamedTempFile::new()?;
    serde_json::to_writer(
        &mut ticket,
        &json!({
            "server":remote.server, "id":remote.pair.id, "token":remote.pair.token,
            "job":job["id"], "lease":job["lease"], "project":job["project"].is_string(),
        }),
    )?;
    ticket.flush()?;
    let binary = std::env::current_exe()?;
    cmd.arg("-c").arg(format!(
        "mcp_servers.workbench_attachments.command={}",
        json!(binary)
    ));
    cmd.arg("-c").arg(format!(
        "mcp_servers.workbench_attachments.args={}",
        json!([
            "attachment-mcp",
            ticket.path().to_str().context("附件读取路径无效")?
        ]),
    ));
    cmd.args([
        "-c",
        "mcp_servers.workbench_attachments.tool_timeout_sec=70",
        "-c",
        "mcp_servers.workbench_attachments.default_tools_approval_mode=\"writes\"",
    ]);
    Ok(Some(ticket))
}

pub(super) fn serve(ticket: &Path) -> Result<()> {
    let remote = NodeClient::connect(ticket)?;
    let ticket: Value = serde_json::from_reader(File::open(ticket)?)?;
    let project = ticket["project"] == true;
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut line = String::new();
    while stdin.read_line(&mut line)? != 0 {
        let request = serde_json::from_str::<Value>(&line);
        line.clear();
        let Ok(request) = request else { continue };
        let Some(id) = request.get("id") else {
            continue;
        };
        let result = match request["method"].as_str() {
            Some("initialize") => {
                let version = request["params"]["protocolVersion"]
                    .as_str()
                    .filter(|v| {
                        matches!(
                            *v,
                            "2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05"
                        )
                    })
                    .unwrap_or("2025-06-18");
                Some(
                    json!({"protocolVersion":version,"capabilities":{"tools":{}},
                    "serverInfo":{"name":"workbench-attachments","version":env!("CARGO_PKG_VERSION")}}),
                )
            }
            Some("ping") => Some(json!({})),
            Some("tools/list") => {
                let read_only = json!({"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false});
                let mut tools = vec![json!({"name":READ,"description":DESCRIPTION,
                    "inputSchema":parameters(),"annotations":read_only})];
                if project {
                    tools.push(json!({"name":"find_materials","description":"从当前项目查找已上传的资料",
                        "inputSchema":{"type":"object","properties":{"query":{"type":"string"},"offset":{"type":"integer","minimum":0}}},
                        "annotations":read_only}));
                }
                Some(json!({"tools":tools}))
            }
            Some("tools/call") => {
                let args = &request["params"];
                let tool = args["name"].as_str().unwrap_or_default();
                let result = if tool == READ || (tool == "find_materials" && project) {
                    exchange(&remote, &json!({"id":ticket["job"],"lease":ticket["lease"],
                        "tool":tool,"arguments":args.get("arguments").cloned().unwrap_or_else(|| json!({}))}))
                    .unwrap_or_else(|_| json!({"error":"无法读取本轮附件。"}))
                } else {
                    json!({"error":"当前附件工具不支持此操作。"})
                };
                let content = if let Some(data) = result["image"]["data"].as_str() {
                    vec![
                        json!({"type":"text","text":format!("附件高清视图：{}", result["name"].as_str().unwrap_or_default())}),
                        json!({"type":"image","data":data,"mimeType":"image/jpeg"}),
                    ]
                } else {
                    vec![json!({"type":"text","text":result.to_string()})]
                };
                Some(json!({"content":content,"isError":!result["error"].is_null()}))
            }
            _ => None,
        };
        let response = result.map_or_else(
            || json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
            |result| json!({"jsonrpc":"2.0","id":id,"result":result}),
        );
        serde_json::to_writer(&mut stdout, &response)?;
        stdout.write_all(b"\n")?;
        stdout.flush()?;
    }
    Ok(())
}
