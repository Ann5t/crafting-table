use std::{collections::BTreeMap, io::Read};

use serde_json::{Value, json};

use super::{Failure, stream};
use crate::replies::Reply;

pub(super) fn request(input: &Value) -> Result<Value, Failure> {
    let mut system = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    for message in input["messages"].as_array().into_iter().flatten() {
        match message["role"].as_str() {
            Some("system") => system.extend(message["content"].as_str()),
            Some("user") => messages.push(json!({
                "role":"user","content":content(&message["content"])?
            })),
            Some("assistant") => messages.push(json!({
                "role":"assistant",
                "content":message.get("anthropic_blocks").unwrap_or(&message["content"])
            })),
            Some("tool") => {
                let result = json!({
                    "type":"tool_result","tool_use_id":message["tool_call_id"],
                    "content":content(&message["content"])?
                });
                if let Some(previous) = messages.last_mut()
                    && previous["role"] == "user"
                    && previous["content"][0]["type"] == "tool_result"
                    && let Some(results) = previous["content"].as_array_mut()
                {
                    results.push(result);
                } else {
                    messages.push(json!({"role":"user","content":[result]}));
                }
            }
            _ => return Err(Failure::response("Claude 请求包含不支持的消息。")),
        }
    }
    let mut request = json!({
        "model": input["model"], "messages": messages,
        "stream": input["stream"].as_bool().unwrap_or(false),
        "max_tokens": input["max_tokens"].as_u64().unwrap_or(4096)
    });
    if !system.is_empty() {
        request["system"] = json!(system.join("\n\n"));
    }
    if let Some(tools) = input["tools"].as_array().filter(|tools| !tools.is_empty()) {
        request["tools"] = json!(
            tools
                .iter()
                .map(|tool| {
                    let function = &tool["function"];
                    json!({"name":function["name"],"description":function["description"],
                   "input_schema":function["parameters"]})
                })
                .collect::<Vec<_>>()
        );
    }
    Ok(request)
}

fn content(input: &Value) -> Result<Value, Failure> {
    let Some(parts) = input.as_array() else {
        return Ok(input.clone());
    };
    parts
        .iter()
        .map(|part| match part["type"].as_str() {
            Some("text") => Ok(part.clone()),
            Some("image_url") => {
                let (mime, data) = part["image_url"]["url"]
                    .as_str()
                    .and_then(|url| url.strip_prefix("data:")?.split_once(";base64,"))
                    .ok_or_else(|| Failure::response("Claude 请求包含无法读取的图片。"))?;
                Ok(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}))
            }
            _ => Err(Failure::response("Claude 请求包含不支持的内容。")),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn invalid() -> Failure {
    Failure::response("Claude 返回了无效的回复。")
}

pub(super) fn response(mut message: Value) -> Result<Value, Failure> {
    if message["type"] == "error" {
        return Err(reported_error(&message["error"]));
    }
    let Value::Array(blocks) = message["content"].take() else {
        return Err(invalid());
    };
    let mut text = String::new();
    let mut calls = Vec::new();
    for block in &blocks {
        match block["type"].as_str() {
            Some("text") => {
                if let Some(piece) = block["text"].as_str() {
                    text.push_str(piece);
                }
            }
            Some("tool_use") => calls.push(json!({
                "id":block["id"],"type":"function","function":{
                    "name":block["name"],"arguments":block["input"].to_string()
                }
            })),
            _ => {}
        }
    }
    let mut assistant = json!({"role":"assistant","content":text});
    if !calls.is_empty() {
        assistant["tool_calls"] = json!(calls);
        assistant["anthropic_blocks"] = Value::Array(blocks);
    }
    Ok(json!({"id":message["id"],"model":message["model"],"choices":[{"message":assistant}]}))
}

fn reported_error(error: &Value) -> Failure {
    match error["type"].as_str() {
        Some("authentication_error") => Failure::http(401),
        Some("permission_error") => Failure::http(403),
        Some("rate_limit_error") => Failure::http(429),
        _ => Failure::new("provider", "Claude 服务报告本轮回复未完成。"),
    }
}

struct Block {
    content: Value,
    input: String,
}

impl Block {
    fn delta(
        &mut self,
        delta: &Value,
        live: &Reply,
        text: &mut stream::Redactor<'_>,
        thinking: &mut stream::Redactor<'_>,
    ) {
        match delta["type"].as_str() {
            Some("text_delta") => {
                if let Some(piece) = delta["text"].as_str() {
                    append(&mut self.content["text"], piece);
                    live.append(&text.feed(piece));
                }
            }
            Some("thinking_delta") => {
                if let Some(piece) = delta["thinking"].as_str() {
                    append(&mut self.content["thinking"], piece);
                    if live.reasoning_enabled() {
                        live.thinking(&thinking.feed(piece));
                    }
                }
            }
            Some("signature_delta") => {
                if let Some(signature) = delta["signature"].as_str() {
                    append(&mut self.content["signature"], signature);
                }
            }
            Some("input_json_delta") => {
                if let Some(piece) = delta["partial_json"].as_str() {
                    self.input.push_str(piece);
                }
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Result<Value, Failure> {
        if !self.input.is_empty() {
            self.content["input"] = serde_json::from_str(&self.input).map_err(|_| invalid())?;
        }
        Ok(self.content)
    }
}

fn append(value: &mut Value, chunk: &str) {
    if let Value::String(text) = value {
        text.push_str(chunk);
    } else {
        *value = json!(chunk);
    }
}

pub(super) fn stream(input: impl Read, secret: &str, live: &Reply) -> Result<Value, Failure> {
    let mut message = Value::Null;
    let mut blocks = BTreeMap::new();
    let mut text = stream::Redactor::new(secret);
    let mut thinking = stream::Redactor::new(secret);
    let mut stopped = false;
    stream::read_events(input, |mut event| {
        match event["type"].as_str() {
            Some("message_start") => message = event["message"].take(),
            Some("content_block_start") => {
                blocks.insert(
                    event["index"].as_u64().ok_or_else(invalid)?,
                    Block {
                        content: event["content_block"].take(),
                        input: String::new(),
                    },
                );
            }
            Some("content_block_delta") => {
                let block = event["index"]
                    .as_u64()
                    .and_then(|index| blocks.get_mut(&index))
                    .ok_or_else(invalid)?;
                block.delta(&event["delta"], live, &mut text, &mut thinking);
            }
            Some("error") => return Err(reported_error(&event["error"])),
            Some("message_stop") => stopped = true,
            _ => {}
        }
        Ok(stopped)
    })?;
    if !stopped || !message.is_object() {
        return Err(invalid());
    }
    live.append(&text.tail);
    message["content"] = Value::Array(
        blocks
            .into_values()
            .map(Block::finish)
            .collect::<Result<Vec<_>, _>>()?,
    );
    response(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_native_tool_blocks_with_images_and_multiple_results() {
        let events = [
            json!({"type":"message_start","message":{"id":"receipt","model":"claude-fixture"}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"核对资料"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"fixture-signature"}}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"a","name":"read_material","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":r#"{"id":"#}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":r#""sample"}"#}}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"b","name":"get_device_info","input":{}}}),
            json!({"type":"message_stop"}),
        ];
        let frames = events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
        let body = stream(frames.as_bytes(), "isolated-test-key", &Reply::default()).unwrap();
        let assistant = &body["choices"][0]["message"];
        assert_eq!(body["id"], "receipt");
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            r#"{"id":"sample"}"#
        );
        let converted = request(&json!({
            "model":"claude-fixture","stream":true,
            "messages":[
                {"role":"system","content":"隔离验收"},
                {"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,eA=="}}]},
                assistant,
                {"role":"tool","tool_call_id":"a","content":"资料正文"},
                {"role":"tool","tool_call_id":"b","content":"设备状态"}
            ],
            "tools":[{"type":"function","function":{"name":"read_material","description":"读资料","parameters":{"type":"object"}}}]
        })).unwrap();
        assert_eq!(converted["system"], "隔离验收");
        assert_eq!(converted["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(
            converted["messages"][0]["content"][0]["source"]["media_type"],
            "image/jpeg"
        );
        assert_eq!(
            converted["messages"][1]["content"][0]["signature"],
            "fixture-signature"
        );
        assert_eq!(converted["messages"][2]["content"][1]["tool_use_id"], "b");
        assert_eq!(converted["messages"].as_array().unwrap().len(), 3);
    }
}
