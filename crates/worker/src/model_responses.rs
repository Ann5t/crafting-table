use std::io::Read;

use serde_json::{Value, json};

use super::{ChatApi, Failure, Receipt, clean_field, redact, stream};
use crate::{followup, model_http, replies::Reply};

const NAMESPACE: &str = "workbench";

pub(super) struct Lease<'a> {
    pub job: &'a Value,
    pub device: &'a str,
}

fn invalid() -> Failure {
    Failure::response("ChatGPT 套餐服务返回了无法读取的回复。")
}

fn content_parts(content: &Value) -> Result<Vec<Value>, Failure> {
    content
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|part| match part["type"].as_str() {
            Some("text") => Ok(json!({"type":"input_text","text":part["text"]})),
            Some("image_url") => Ok(
                json!({"type":"input_image","image_url":part["image_url"]["url"],"detail":"auto"}),
            ),
            _ => Err(invalid()),
        })
        .collect()
}

fn encode(chat: &Value) -> Result<Value, Failure> {
    let mut input = Vec::new();
    for message in chat["messages"].as_array().ok_or_else(invalid)? {
        let content = &message["content"];
        let role = message["role"].as_str().ok_or_else(invalid)?;
        if let Some(items) = message["response_items"].as_array() {
            input.extend(items.iter().cloned());
            continue;
        }
        let content = if content.is_array() {
            json!(content_parts(content)?)
        } else {
            content.clone()
        };
        input.push(if role == "tool" {
            json!({"type":"function_call_output","call_id":message["tool_call_id"],"output":content})
        } else {
            let role = if role == "system" { "developer" } else { role };
            json!({"role":role,"content":content})
        });
    }
    let mut request = json!({"input":input,"include":["reasoning.encrypted_content"]});
    if let Some(effort) = chat["reasoning_effort"].as_str() {
        request["reasoning"] = json!({"effort":effort});
    }
    if let Some(tools) = chat["tools"].as_array().filter(|items| !items.is_empty()) {
        let functions: Vec<_> = tools.iter().map(|tool| {
            let function = &tool["function"];
            json!({"type":"function","name":function["name"],"description":function["description"],
                "parameters":function["parameters"],"strict":false})
        }).collect();
        request["tools"] = json!([{"type":"namespace","name":NAMESPACE,
            "description":"工作台的项目资料和对话执行端工具。","tools":functions}]);
    }
    if chat["search_for_followup"] == true {
        request["tools"] = json!([{"type":"web_search"}]);
        request["include"] = json!([
            "web_search_call.action.sources",
            "reasoning.encrypted_content"
        ]);
    }
    Ok(request)
}

pub(super) fn complete(
    api: &ChatApi<'_>,
    lease: &Lease<'_>,
    chat: &Value,
    receipt: &mut Receipt,
    live: &Reply,
) -> Result<Value, Failure> {
    let request = encode(chat)?;
    let outbound = api
        .http
        .post(api.address.clone())
        .bearer_auth(api.secret)
        .header("X-Device", lease.device)
        .json(&json!({"id":lease.job["id"],"lease":lease.job["lease"],"request":request}));
    let body = model_http::send(api.runtime, outbound, live.stop_signal())
        .map_err(|_| Failure::new("network", "与中枢的 ChatGPT 套餐连接中断。"))?;
    let status = body.response.status().as_u16();
    if status != 200 {
        return Err(match status {
            401 => Failure::new("authentication", "请在设置中重新授权 ChatGPT 套餐。"),
            429 => Failure::new("billing", "ChatGPT 套餐目前没有可用额度。"),
            _ => Failure::http(status),
        });
    }
    if let Some(id) = body
        .response
        .headers()
        .get("x-request-id")
        .and_then(|id| id.to_str().ok())
    {
        receipt.id = clean_field(id, api.secret, 256);
    }
    let mut result = decode(body, api.secret, live)?;
    if receipt.id.is_empty() {
        receipt.id = clean_field(result["id"].as_str().unwrap_or_default(), api.secret, 256);
    }
    receipt.actual_model = clean_field(
        result["model"].as_str().unwrap_or_default(),
        api.secret,
        180,
    );
    redact(&mut result, api.secret);
    Ok(result)
}

fn decode(input: impl Read, secret: &str, live: &Reply) -> Result<Value, Failure> {
    let mut text = stream::Redactor::new(secret);
    let mut thinking = stream::Redactor::new(secret);
    let mut completed = None;
    stream::read_events(input, |event| {
        let response = &event["response"];
        match event["type"].as_str() {
            Some("response.output_text.delta" | "response.refusal.delta") => {
                if let Some(delta) = event["delta"].as_str() {
                    live.append(&text.feed(delta));
                }
            }
            Some("response.reasoning_summary_text.delta") => {
                if let Some(delta) = event["delta"].as_str() {
                    live.thinking(&thinking.feed(delta));
                }
            }
            Some("response.completed") if response["status"] == "completed" => {
                completed = Some(response.clone());
                return Ok(true);
            }
            Some("response.failed" | "response.incomplete" | "error") => {
                let code = response["error"]["code"]
                    .as_str()
                    .or(event["code"].as_str());
                return Err(match code {
                    Some("subscription_sharing_usage_limit_exceeded") => {
                        Failure::new("billing", "ChatGPT 套餐目前没有可用额度。")
                    }
                    Some("subscription_sharing_usage_unavailable") => {
                        Failure::new("authorization", "ChatGPT 套餐授权目前不可用，请检查登录。")
                    }
                    _ => Failure::response("ChatGPT 套餐服务未完成本轮回复。"),
                });
            }
            _ => {}
        }
        Ok(false)
    })?;
    let response = completed.ok_or_else(invalid)?;
    live.append(&text.tail);
    live.thinking(&thinking.tail);
    let output = response["output"].as_array().ok_or_else(invalid)?;
    let mut answer = String::new();
    let mut calls = Vec::new();
    for item in output {
        match item["type"].as_str() {
            Some("message") => {
                for part in item["content"].as_array().into_iter().flatten() {
                    if let Some(text) = part["text"].as_str().or(part["refusal"].as_str()) {
                        answer.push_str(text);
                    }
                }
            }
            Some("function_call") => {
                if !item["namespace"].is_null() && item["namespace"] != NAMESPACE {
                    return Err(invalid());
                }
                let id = item["call_id"]
                    .as_str()
                    .filter(|id| {
                        !id.is_empty()
                            && id.len() <= 64
                            && id.bytes().all(|byte| byte.is_ascii_graphic())
                    })
                    .ok_or_else(invalid)?;
                let name = item["name"].as_str().ok_or_else(invalid)?;
                let arguments = item["arguments"].as_str().ok_or_else(invalid)?;
                if calls.iter().any(|call: &Value| call["id"] == id) {
                    return Err(invalid());
                }
                calls.push(json!({"type":"function","id":id,"function":{"name":name,"arguments":arguments}}));
            }
            _ => {}
        }
    }
    Ok(
        json!({"id":response["id"],"model":response["model"],"choices":[{"message":{
            "role":"assistant","content":answer,"tool_calls":calls,"response_items":output,
        }}]}),
    )
}

pub(super) fn review(job: &Value, context: &str, api: &ChatApi<'_>, live: &Reply) -> Value {
    let mut request = json!({"model":job["model"],"search_for_followup":true,
        "messages":[{"role":"user","content":followup::codex_prompt(context)}]});
    let result = match api.completion(&mut request, &mut Receipt::default(), live) {
        Ok(result) => result,
        Err(error) => return json!({"failed":error.code}),
    };
    let message = &result["choices"][0]["message"];
    let text = message["content"].as_str().unwrap_or_default();
    if followup::is_closed(text) {
        return json!({"closed":true});
    }
    let mut sources = Vec::new();
    for item in message["response_items"].as_array().into_iter().flatten() {
        if item["type"] == "web_search_call" {
            followup::add_codex_sources(&mut sources, item);
            followup::add_codex_sources(&mut sources, &item["action"]);
        }
    }
    let finding = followup::sourced_reply(text, &sources);
    if finding.is_null() {
        json!({"failed":"evidence"})
    } else {
        finding
    }
}
