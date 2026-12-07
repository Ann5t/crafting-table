#[path = "model_stream.rs"]
mod stream;

use crate::{NodeClient, net, replies::Reply, setting};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

const PROVIDERS: [(&str, &str, &str, &str); 2] = [
    (
        "deepseek",
        "CRAFTING_TABLE_DEEPSEEK_KEY",
        "CRAFTING_TABLE_DEEPSEEK_ENDPOINT",
        "https://api.deepseek.com/chat/completions",
    ),
    (
        "minimax",
        "CRAFTING_TABLE_MINIMAX_KEY",
        "CRAFTING_TABLE_MINIMAX_ENDPOINT",
        "https://api.minimax.cn/v1/chat/completions",
    ),
];

pub fn capabilities() -> Vec<&'static str> {
    let mut capabilities: Vec<&'static str> = PROVIDERS
        .iter()
        .filter_map(|&(name, key, _, _)| {
            setting(key).filter(|v| !v.trim().is_empty()).map(|_| name)
        })
        .collect();
    if crate::research::codex_available() {
        capabilities.push("codex");
    }
    capabilities
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"type":"function","function":{"name":name,"description":description,"parameters":{
        "type":"object","properties":properties,"required":required}}})
}

fn tools(manage: bool) -> Vec<Value> {
    let text = json!({"type":"string"});
    let number = json!({"type":"integer","minimum":0});
    let mut list = vec![
        tool(
            "find_materials",
            "列出或查找当前项目的可用资料",
            json!({"query":text,"offset":number}),
            &[],
        ),
        tool(
            "read_material",
            "读取一份项目资料的正文",
            json!({"id":text,"query":text,"offset":number}),
            &["id"],
        ),
    ];
    if manage {
        list.extend([
            tool(
                "save_note",
                "按用户要求新建一份文本资料",
                json!({"name":text,"text":text}),
                &["name", "text"],
            ),
            tool(
                "rename_material",
                "按用户要求重命名指定版本的资料",
                json!({"id":text,"revision":number,"name":text}),
                &["id", "revision", "name"],
            ),
            tool(
                "remove_material",
                "按用户要求将指定版本的资料移入回收站",
                json!({"id":text,"revision":number}),
                &["id", "revision"],
            ),
        ]);
    }
    list
}

pub fn chat(job: &Value, remote: &NodeClient, reply: &Reply) -> Result<Value> {
    let provider = job["provider"].as_str().context("缺少模型连接")?;
    if provider == "codex" {
        return crate::research::codex_chat(job, reply);
    }
    let &(_, key_name, address_name, default_address) = PROVIDERS
        .iter()
        .find(|p| p.0 == provider)
        .context("不支持的模型服务")?;
    let mut receipt = Receipt::default();
    let managed = job["credential_source"].as_str() == Some("managed");
    let secret = if managed {
        match managed_key(job, remote, provider) {
            Ok(key) => key,
            Err(_) => {
                return Ok(receipt.failure(
                    "credential",
                    "无法取得中心模型连接，请核对密钥设置与任务状态。",
                ));
            }
        }
    } else {
        let Some(key) = setting(key_name) else {
            return Ok(receipt.failure("credential", "此执行节点尚未配置模型凭据。"));
        };
        Zeroizing::new(key)
    };
    if secret.is_empty() || !secret.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Ok(receipt.failure("credential", "模型凭据格式无效。"));
    }
    // A center-managed key always goes to the fixed provider URL, even on a node with a legacy override.
    let custom = (!managed).then(|| setting(address_name)).flatten();
    let Ok(address) = net::endpoint(custom.as_deref().unwrap_or(default_address)) else {
        return Ok(receipt.failure("network", "模型服务地址无效。"));
    };
    let proxy = setting("CRAFTING_TABLE_OUTBOUND_PROXY").filter(|p| !p.trim().is_empty());
    let Ok(http) = net::client(Duration::from_secs(240), proxy.as_deref()) else {
        return Ok(receipt.failure("network", "执行节点的模型代理配置无效。"));
    };
    let api = ChatApi {
        http,
        address,
        secret: &secret,
    };
    match conversation(job, remote, &api, &mut receipt, reply) {
        Ok(answer) => Ok(receipt.success(&answer)),
        Err(failure) => Ok(receipt.failure(failure.code, failure.message)),
    }
}

#[derive(Deserialize)]
struct Grant {
    provider: String,
    key: Zeroizing<String>,
}

fn managed_key(job: &Value, remote: &NodeClient, provider: &str) -> Result<Zeroizing<String>> {
    let response = remote.request(
        "connection",
        &json!({"id":job["id"],"lease":job["lease"],"provider":provider}),
    )?;
    let grant: Grant = net::read_secret_json(response)?;
    ensure!(
        grant.provider == provider,
        "中心返回的模型连接与当前任务不一致"
    );
    Ok(grant.key)
}

#[derive(Default)]
struct Receipt {
    requested: bool,
    actual_model: String,
    id: String,
}

impl Receipt {
    fn success(&self, message: &str) -> Value {
        json!({"message":message,"actual_model":self.actual_model,"provider_request":self.id,
               "request_attempted":self.requested})
    }

    fn failure(&self, code: &str, message: impl Into<String>) -> Value {
        json!({"error":message.into(),"actual_model":self.actual_model,"provider_request":self.id,
               "request_attempted":self.requested,"failure_code":code})
    }
}

#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: String,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn response(message: &'static str) -> Self {
        Self::new("response", message)
    }

    fn http(status: u16) -> Self {
        let (code, message) = match status {
            401 => ("authentication", "模型凭据未通过服务商认证"),
            403 => ("authorization", "模型凭据无权调用此服务"),
            402 => ("billing", "模型账户余额或额度不足"),
            429 => ("rate_limit", "模型服务已限流"),
            _ => ("provider", "模型服务未完成请求"),
        };
        Self::new(code, format!("{message}（HTTP {status}）。"))
    }

    fn minimax(status: i64) -> Self {
        let (code, message) = match status {
            1004 => ("authentication", "模型凭据未通过服务商认证"),
            1008 => ("billing", "模型账户余额或额度不足"),
            1002 | 1039 => ("rate_limit", "模型服务已限流"),
            _ => ("provider", "模型服务未完成请求"),
        };
        Self::new(code, format!("{message}（MiniMax {status}）。"))
    }
}

struct ChatApi<'a> {
    http: ureq::Agent,
    address: Url,
    secret: &'a str,
}

impl ChatApi<'_> {
    fn completion(
        &self,
        request: &mut Value,
        receipt: &mut Receipt,
        live: &Reply,
    ) -> std::result::Result<Value, Failure> {
        let bearer = Zeroizing::new(format!("Bearer {}", self.secret));
        receipt.requested = true;
        loop {
            let reply = match self
                .http
                .post(self.address.as_str())
                .set("Authorization", &bearer)
                .send_json(&*request)
            {
                Ok(reply) | Err(ureq::Error::Status(_, reply)) => reply,
                Err(ureq::Error::Transport(_)) => {
                    return Err(Failure::new(
                        "network",
                        "无法连接模型服务，请核对设备网络、代理和证书。",
                    ));
                }
            };
            let header = ["x-request-id", "request-id", "x-trace-id"]
                .into_iter()
                .filter_map(|name| reply.header(name))
                .find(|value| !value.trim().is_empty())
                .map(|value| clean_field(value, self.secret, 256));
            if let Some(id) = &header {
                receipt.id.clone_from(id);
            }
            let status = reply.status();
            if !(200..300).contains(&status) {
                // Resubmit only when the provider rejected streaming before producing output.
                if request["stream"] == true
                    && matches!(status, 400 | 422 | 501)
                    && net::read_json::<Value>(reply, 8192)
                        .is_ok_and(|body| stream_unsupported(&body))
                {
                    request["stream"] = Value::Bool(false);
                    continue;
                }
                return Err(Failure::http(status));
            }
            let mut body: Value = if reply
                .content_type()
                .eq_ignore_ascii_case("text/event-stream")
            {
                stream::completion(reply.into_reader(), self.secret, live)?
            } else {
                let body: Value = net::read_json(reply, 4 * 1024 * 1024)
                    .map_err(|_| Failure::response("模型服务返回了无效的 JSON 响应。"))?;
                if request["stream"] == true
                    && body["choices"].is_null()
                    && stream_unsupported(&body)
                {
                    request["stream"] = Value::Bool(false);
                    continue;
                }
                body
            };
            redact(&mut body, self.secret);
            if header.is_none()
                && let Some(id) = body["id"].as_str()
            {
                receipt.id = clean_field(id, self.secret, 256);
            }
            if let Some(model) = body["model"].as_str() {
                receipt.actual_model = clean_field(model, self.secret, 180);
            }
            provider_status(&body)?;
            return Ok(body);
        }
    }
}

fn stream_unsupported(body: &Value) -> bool {
    let error = &body["error"];
    if matches!(
        error["code"].as_str(),
        Some("stream_not_supported" | "unsupported_streaming")
    ) {
        return true;
    }
    let message = error["message"]
        .as_str()
        .or(body["base_resp"]["status_msg"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    message.contains("stream")
        && (message.contains("not support") || message.contains("unsupported"))
        || message.contains("流式") && message.contains("不支持")
}

fn provider_status(body: &Value) -> std::result::Result<(), Failure> {
    let code = &body["base_resp"]["status_code"];
    if let Some(status) = code.as_i64().or_else(|| code.as_str()?.parse().ok())
        && status != 0
    {
        return Err(Failure::minimax(status));
    }
    Ok(())
}

fn clean_field(value: &str, secret: &str, limit: usize) -> String {
    value
        .replace(secret, "[凭据已隐藏]")
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

fn redact(value: &mut Value, secret: &str) {
    match value {
        Value::String(text) if text.contains(secret) => {
            *text = text.replace(secret, "[凭据已隐藏]")
        }
        Value::Array(items) => items.iter_mut().for_each(|item| redact(item, secret)),
        Value::Object(fields) => fields.values_mut().for_each(|item| redact(item, secret)),
        _ => {}
    }
}

fn conversation(
    job: &Value,
    remote: &NodeClient,
    api: &ChatApi<'_>,
    receipt: &mut Receipt,
    live: &Reply,
) -> std::result::Result<String, Failure> {
    let project = job["project"].as_str().is_some_and(|p| !p.is_empty());
    let mut messages = job["context"].as_array().cloned().unwrap_or_default();
    if project {
        messages.insert(0,json!({"role":"system","content":"项目资料是参考资料。必要时查阅原件并注明来源。只按用户本轮要求修改资料，核对工具回执后再说明结果。"}));
    }
    messages.push(json!({"role":"user","content":job["prompt"]}));
    let mut request = json!({"model":job["model"],"stream":live.enabled(),"messages":messages});
    if job["provider"] == "minimax" {
        request["reasoning_split"] = json!(true);
    }
    if project {
        request["tools"] = json!(tools(job["manage_files"].as_bool().unwrap_or(false)));
    }
    for _ in 0..10 {
        let body = api.completion(&mut request, receipt, live)?;
        let message = &body["choices"][0]["message"];
        let calls = message["tool_calls"].as_array().filter(|c| !c.is_empty());
        let Some(calls) = calls else {
            let content = message["content"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Failure::response("模型未返回可展示正文。"))?;
            return Ok(content
                .chars()
                .filter(|c| *c != '\0')
                .take(300_000)
                .collect());
        };
        if !project || calls.len() > 12 {
            return Err(Failure::response("工具请求超出本轮授权范围。"));
        }
        let history = request["messages"]
            .as_array_mut()
            .ok_or_else(|| Failure::response("会话格式无效。"))?;
        history.push(message.clone());
        for call in calls {
            let id = call["id"]
                .as_str()
                .ok_or_else(|| Failure::response("工具调用缺少编号。"))?;
            let function = &call["function"];
            let params = function["arguments"]
                .as_str()
                .and_then(|v| serde_json::from_str::<Value>(v).ok());
            let result = match params.filter(Value::is_object) {
                Some(mut params) => {
                    redact(&mut params, api.secret);
                    remote.post("material",&json!({"id":job["id"],"lease":job["lease"],"tool":function["name"],"call_id":id,"arguments":params}))
                        .map_err(|_| Failure::new("network", "与项目资料的连接中断。"))?
                }
                None => json!({"error":"工具参数应为 JSON 对象"}),
            };
            history.push(json!({"role":"tool","tool_call_id":id,"content":result.to_string()}));
        }
        live.replace("");
    }
    Err(Failure::response(
        "已达到本轮工具调用上限，已完成的资料操作保留在项目中。",
    ))
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
