use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read},
};

use serde_json::{Value, json};

use super::{Failure, provider_status};
use crate::replies::Reply;

const MAX_RESPONSE: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct Completion {
    id: String,
    model: String,
    content: String,
    reasoning: String,
    reasoning_details: Vec<Value>,
    calls: BTreeMap<u8, Call>,
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

fn invalid() -> Failure {
    Failure::response("模型服务返回了无效的流式回复。")
}

pub(super) fn completion(input: impl Read, secret: &str, reply: &Reply) -> Result<Value, Failure> {
    let mut answer = Completion::default();
    let mut redactor = Redactor::new(secret);
    let mut reasoning_redactor = Redactor::new(secret);
    read_events(input, |event| {
        answer.add(event, reply, &mut redactor, &mut reasoning_redactor)
    })?;
    reply.append(&redactor.tail);
    Ok(answer.body())
}

pub(super) fn read_events(
    input: impl Read,
    mut accept: impl FnMut(Value) -> Result<bool, Failure>,
) -> Result<(), Failure> {
    let mut input = BufReader::new(input.take(MAX_RESPONSE + 1));
    let mut line = String::new();
    let mut data = String::new();
    let mut consumed = 0;
    loop {
        line.clear();
        let read = input
            .read_line(&mut line)
            .map_err(|_| Failure::response("模型回复在结束前中断。"))?;
        consumed += read as u64;
        if consumed > MAX_RESPONSE {
            return Err(Failure::response("模型流式回复超出大小限制。"));
        }
        if let Some(text) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(
                text.strip_prefix(' ')
                    .unwrap_or(text)
                    .trim_end_matches(['\r', '\n']),
            );
        } else if line.trim().is_empty() && !data.is_empty() {
            if data.trim() == "[DONE]" {
                break;
            }
            let event: Value = serde_json::from_str(&data).map_err(|_| invalid())?;
            data.clear();
            if accept(event)? {
                break;
            }
        }
        if read == 0 {
            return Err(Failure::response("模型回复在结束前中断。"));
        }
    }
    Ok(())
}

impl Completion {
    fn add(
        &mut self,
        event: Value,
        reply: &Reply,
        redactor: &mut Redactor<'_>,
        reasoning_redactor: &mut Redactor<'_>,
    ) -> Result<bool, Failure> {
        provider_status(&event)?;
        if event.get("error").is_some_and(|error| !error.is_null()) {
            return Err(Failure::new("provider", "模型服务报告本轮回复未完成。"));
        }
        if let Some(id) = event["id"].as_str() {
            self.id = id.to_owned();
        }
        if let Some(model) = event["model"].as_str() {
            self.model = model.to_owned();
        }
        let choice = event["choices"].as_array().and_then(|choices| {
            choices
                .iter()
                .find(|choice| choice["index"].as_u64().unwrap_or(0) == 0)
        });
        let Some(choice) = choice else {
            return Ok(false);
        };
        if choice["finish_reason"] == "content_filter" {
            return Err(Failure::response("模型服务限制了本轮回复。"));
        }
        let delta = &choice["delta"];
        if let Some(content) = delta["content"].as_str() {
            self.content.push_str(content);
            reply.append(&redactor.feed(content));
        }
        if reply.reasoning_enabled()
            && self.content.is_empty()
            && let Some(thought) = delta["reasoning_content"].as_str()
            && !thought.is_empty()
        {
            reply.thinking(&reasoning_redactor.feed(thought));
        }
        append(&mut self.reasoning, &delta["reasoning_content"]);
        if let Some(details) = delta["reasoning_details"].as_array() {
            self.reasoning_details.extend(details.iter().cloned());
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for next in calls {
                let index = next["index"]
                    .as_u64()
                    .filter(|index| *index < 12)
                    .ok_or_else(invalid)?;
                let call = self.calls.entry(index as u8).or_default();
                append(&mut call.id, &next["id"]);
                append(&mut call.name, &next["function"]["name"]);
                append(&mut call.arguments, &next["function"]["arguments"]);
            }
        }
        Ok(choice["finish_reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()))
    }

    fn body(self) -> Value {
        let mut message = json!({"role":"assistant","content":self.content});
        if !self.reasoning.is_empty() {
            message["reasoning_content"] = json!(self.reasoning);
        }
        if !self.reasoning_details.is_empty() {
            message["reasoning_details"] = json!(self.reasoning_details);
        }
        if !self.calls.is_empty() {
            message["tool_calls"] = json!(
                self.calls
                    .into_values()
                    .map(|call| {
                        json!({"id":call.id,"type":"function",
                       "function":{"name":call.name,"arguments":call.arguments}})
                    })
                    .collect::<Vec<_>>()
            );
        }
        json!({"id":self.id,"model":self.model,"choices":[{"message":message}]})
    }
}

fn append(text: &mut String, piece: &Value) {
    if let Some(piece) = piece.as_str() {
        text.push_str(piece);
    }
}

pub(super) struct Redactor<'a> {
    pub(super) tail: String,
    secret: &'a str,
}

impl<'a> Redactor<'a> {
    pub(super) fn new(secret: &'a str) -> Self {
        Self {
            tail: String::new(),
            secret,
        }
    }

    pub(super) fn feed(&mut self, chunk: &str) -> String {
        self.tail.push_str(chunk);
        let safe = self.tail.replace(self.secret, "[凭据已隐藏]");
        // Keep a possible credential prefix until its next bytes arrive.
        let keep = (1..self.secret.len().min(safe.len() + 1))
            .rev()
            .find(|&size| safe.as_bytes().ends_with(&self.secret.as_bytes()[..size]))
            .unwrap_or(0);
        let split = safe.len() - keep;
        self.tail = safe[split..].to_owned();
        safe[..split].replace('\0', "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_text_and_fragmented_tools_from_sse() {
        let stream = concat!(
            ": keep-alive\r\n\r\n",
            "data: {\"id\":\"fixture\",\"model\":\"example\",\r\n",
            "data: \"choices\":[{\"index\":0,\"delta\":{\"content\":\"先\",\"reasoning_content\":\"private\"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"查询\",\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"find_materials\",\"arguments\":\"{\\\"query\\\":\"}}]}}]}\r\n\r\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\r\n\r\n",
        );
        let body = completion(stream.as_bytes(), "token-abc", &Reply::default()).unwrap();
        let message = &body["choices"][0]["message"];
        assert_eq!(body["id"], "fixture");
        assert_eq!(message["content"], "先查询");
        assert_eq!(message["reasoning_content"], "private");
        assert_eq!(
            message["tool_calls"][0]["function"]["arguments"],
            r#"{"query":"a"}"#
        );
    }

    #[test]
    fn credential_redaction_crosses_delta_boundaries() {
        let mut redactor = Redactor {
            secret: "token-abc",
            tail: String::new(),
        };
        assert_eq!(redactor.feed("前文 token-"), "前文 ");
        assert_eq!(redactor.feed("abc 后文"), "[凭据已隐藏] 后文");
        assert_eq!(redactor.feed("to"), "");
        assert_eq!(redactor.feed("p"), "top");
    }

    #[test]
    fn premature_eof_does_not_complete_a_turn() {
        let input = b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        assert!(completion(&input[..], "token-abc", &Reply::default()).is_err());
    }
}
