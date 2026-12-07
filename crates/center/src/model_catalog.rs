use std::{env, io::Read, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    error::{Problem, Result},
    storage::Store,
    vault::Vault,
};

#[derive(Serialize)]
pub(crate) struct Catalog {
    ids: Vec<String>,
    source: &'static str,
}

pub(crate) async fn list(store: &Store, provider: String) -> Result<Catalog> {
    let (url, documented): (&str, &[&str]) = match provider.as_str() {
        "deepseek" => (
            "https://api.deepseek.com/models",
            &["deepseek-flash", "deepseek-v4-pro"],
        ),
        "minimax" => (
            "https://api.minimax.cn/v1/models",
            &["MiniMax-M4", "MiniMax-M3.1-Flash", "MiniMax-M3"],
        ),
        "codex" => {
            return Ok(Catalog {
                ids: Vec::new(),
                source: "subscription",
            });
        }
        _ => return Err(Problem::missing("未找到此模型连接。")),
    };
    let key = store
        .run(move |store, _| Ok(Vault::read(store.provider_vault())?.key(&provider)))
        .await?;
    let fallback_source = if let Some(key) = key {
        if let Some(ids) = tokio::task::spawn_blocking(move || fetch(url, &key))
            .await
            .map_err(Problem::internal)?
        {
            return Ok(Catalog {
                ids,
                source: "provider",
            });
        }
        "fallback"
    } else {
        "official"
    };
    Ok(Catalog {
        ids: documented.iter().map(|id| (*id).to_owned()).collect(),
        source: fallback_source,
    })
}

fn fetch(url: &str, key: &str) -> Option<Vec<String>> {
    let mut builder = ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout(Duration::from_secs(8));
    if let Some(proxy) = env::var_os("CRAFTING_TABLE_OUTBOUND_PROXY")
        .or_else(|| env::var_os("ANTOU_OUTBOUND_PROXY"))
        .filter(|value| !value.is_empty())
    {
        builder = builder.proxy(ureq::Proxy::new(proxy.to_str()?).ok()?);
    }
    let bearer = zeroize::Zeroizing::new(format!("Bearer {key}"));
    let reply = builder
        .build()
        .get(url)
        .set("Accept", "application/json")
        .set("Authorization", &bearer)
        .call()
        .ok()?;
    (reply.status() == 200).then_some(())?;
    let mut ids = parse(reply.into_reader())?;
    ids.retain(|id| !id.contains(key));
    (!ids.is_empty()).then_some(ids)
}

fn parse(reader: impl Read) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct List {
        data: Vec<Model>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
    }

    const MAX_BODY: u64 = 256 * 1024;
    let mut bytes = Vec::new();
    reader.take(MAX_BODY + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BODY {
        return None;
    }
    let list: List = serde_json::from_slice(&bytes).ok()?;
    let mut ids = Vec::new();
    for model in list.data {
        if !model.id.is_empty()
            && model.id.len() <= 120
            && model
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:".contains(&byte))
            && !ids.contains(&model.id)
        {
            ids.push(model.id);
            if ids.len() == 64 {
                break;
            }
        }
    }
    (!ids.is_empty()).then_some(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changing_the_default_updates_only_the_supplied_model() {
        let storage = tempfile::tempdir().unwrap();
        let store = Store::open(storage.path()).unwrap();
        let mut db = store.connect().unwrap();
        crate::jobs::configure(
            &mut db,
            &json!({
                "default":"deepseek",
                "models":{"deepseek":"legacy-deepseek","minimax":"legacy-minimax"}
            }),
        )
        .unwrap();
        crate::jobs::configure(
            &mut db,
            &json!({
                "default":"minimax","models":{"minimax":"MiniMax-M4"}
            }),
        )
        .unwrap();
        let saved = db
            .query_row("SELECT value FROM settings WHERE key='models'", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&saved).unwrap(),
            json!({"deepseek":"legacy-deepseek","minimax":"MiniMax-M4","codex":""})
        );
    }

    #[test]
    fn provider_model_ids_are_ordered_and_bounded() {
        let reply = br#"{"data":[{"id":"MiniMax-M4"},{"id":"MiniMax-M3.1-Flash"},
            {"id":"MiniMax-M4"},{"id":"bad\nkey"},{"id":""},{"id":"deepseek-v4-pro"}]}"#;
        assert_eq!(
            parse(reply.as_slice()).unwrap(),
            ["MiniMax-M4", "MiniMax-M3.1-Flash", "deepseek-v4-pro"]
        );
        assert!(parse(br#"{"data":[]}"#.as_slice()).is_none());
        assert!(parse(br#"{"error":"invalid key"}"#.as_slice()).is_none());
        assert!(parse(std::io::repeat(b' ').take(262_145)).is_none());
    }
}
