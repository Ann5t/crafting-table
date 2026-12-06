use crate::{NodeClient, net};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{env, time::Duration};

const PROVIDERS: [(&str, &str, &str, &str); 2] = [
    (
        "deepseek",
        "ANTOU_DEEPSEEK_KEY",
        "ANTOU_DEEPSEEK_ENDPOINT",
        "https://api.deepseek.com/chat/completions",
    ),
    (
        "minimax",
        "ANTOU_MINIMAX_KEY",
        "ANTOU_MINIMAX_ENDPOINT",
        "https://api.minimax.cn/v1/chat/completions",
    ),
];

pub fn capabilities() -> Vec<&'static str> {
    PROVIDERS
        .iter()
        .filter_map(|&(name, key, _, _)| {
            env::var(key)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|_| name)
        })
        .collect()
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

pub fn chat(job: &Value, remote: &NodeClient) -> Result<Value> {
    let provider = job["provider"].as_str().context("缺少模型连接")?;
    let &(_, key_name, address_name, default_address) = PROVIDERS
        .iter()
        .find(|p| p.0 == provider)
        .context("不支持的模型服务")?;
    let secret = env::var(key_name).context("此执行节点尚未配置模型凭据")?;
    ensure!(!secret.trim().is_empty(), "此执行节点缺少模型凭据");
    let address =
        net::endpoint(&env::var(address_name).unwrap_or_else(|_| default_address.to_owned()))?;
    let proxy = env::var("ANTOU_OUTBOUND_PROXY")
        .ok()
        .filter(|p| !p.trim().is_empty());
    let http = net::client(Duration::from_secs(240), proxy.as_deref())?;
    let project = job["project"].as_str().is_some_and(|p| !p.is_empty());
    let mut messages = job["context"].as_array().cloned().unwrap_or_default();
    if project {
        messages.insert(0,json!({"role":"system","content":"项目资料是参考资料。必要时查阅原件并注明来源。只按用户本轮要求修改资料，核对工具回执后再说明结果。"}));
    }
    messages.push(json!({"role":"user","content":job["prompt"]}));
    let mut request = json!({"model":job["model"],"stream":false,"messages":messages});
    if provider == "minimax" {
        request["reasoning_split"] = json!(true);
    }
    if project {
        request["tools"] = json!(tools(job["manage_files"].as_bool().unwrap_or(false)));
    }
    for _ in 0..10 {
        let reply = net::post(
            http.post(address.as_str())
                .set("Authorization", &format!("Bearer {secret}")),
            &request,
        )?;
        let header = reply.header("x-request-id").map(str::to_owned);
        let body: Value = net::read_json(reply, 4 * 1024 * 1024)?;
        let message = &body["choices"][0]["message"];
        let calls = message["tool_calls"].as_array().filter(|c| !c.is_empty());
        let Some(calls) = calls else {
            let content = message["content"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("模型未返回可展示正文")?;
            return Ok(
                json!({"message":content,"actual_model":body["model"].as_str().unwrap_or_default(),
                "provider_request":header.as_deref().or_else(|| body["id"].as_str()).unwrap_or_default()}),
            );
        };
        ensure!(project && calls.len() <= 12, "工具请求超出本轮授权范围");
        let history = request["messages"].as_array_mut().context("会话格式无效")?;
        history.push(message.clone());
        for call in calls {
            let id = call["id"].as_str().context("工具调用缺少编号")?;
            let function = &call["function"];
            let params = function["arguments"]
                .as_str()
                .and_then(|v| serde_json::from_str::<Value>(v).ok());
            let result = match params.filter(Value::is_object) {
                Some(params) => remote.post("material",&json!({"id":job["id"],"lease":job["lease"],"tool":function["name"],"call_id":id,"arguments":params}))?,
                None => json!({"error":"工具参数应为 JSON 对象"}),
            };
            history.push(
                json!({"role":"tool","tool_call_id":id,"content":serde_json::to_string(&result)?}),
            );
        }
    }
    bail!("已达到本轮工具调用上限，已完成的资料操作保留在项目中")
}
