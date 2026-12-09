use std::{collections::BTreeMap, env, io::Read, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    error::{Problem, Result},
    model_providers::{self, Route},
    storage::Store,
    vault::{self, Vault},
};

#[derive(Serialize)]
pub(crate) struct Catalog {
    ids: Vec<String>,
    source: &'static str,
    efforts: BTreeMap<String, &'static [&'static str]>,
}

pub(crate) fn efforts(provider: &str, model: &str) -> &'static [&'static str] {
    match (provider, model) {
        ("deepseek", "deepseek-flash" | "deepseek-v4-pro") => &["none", "low", "high", "max"],
        ("minimax", "MiniMax-M4" | "MiniMax-M3.1-Flash") => {
            &["low", "medium", "high", "xhigh", "max"]
        }
        ("minimax", "MiniMax-M3") => &["none", "on"],
        // The client gets the model-specific subset from the authenticated Codex catalog.
        ("codex", _) => &[
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ],
        _ => &[],
    }
}

impl Catalog {
    fn new(provider: &str, ids: Vec<String>, source: &'static str, documented: &[&str]) -> Self {
        let efforts = ids
            .iter()
            .map(String::as_str)
            .chain(documented.iter().copied())
            .filter_map(|id| {
                let options = efforts(provider, id);
                (!options.is_empty()).then(|| (id.to_owned(), options))
            })
            .collect();
        Self {
            ids,
            source,
            efforts,
        }
    }
}

pub(crate) async fn list(store: &Store, provider: String) -> Result<Catalog> {
    let definition =
        model_providers::get(&provider).ok_or_else(|| Problem::missing("未找到此模型连接。"))?;
    let (native_url, documented): (&str, &[&str]) = match definition.id {
        "deepseek" => (
            "https://api.deepseek.com/models",
            &["deepseek-flash", "deepseek-v4-pro"],
        ),
        "minimax" => (
            "https://api.minimax.cn/v1/models",
            &["MiniMax-M4", "MiniMax-M3.1-Flash", "MiniMax-M3"],
        ),
        "anthropic" => ("https://api.anthropic.com/v1/models", &[]),
        "codex" => {
            return Ok(Catalog::new("codex", Vec::new(), "subscription", &[]));
        }
        _ => ("", &[]),
    };
    let (url, key) = store
        .run(move |store, _| {
            let vault = Vault::read(store.provider_vault())?;
            let url = if matches!(definition.route, Route::Compatible(_)) {
                vault
                    .base_url(definition)
                    .map(|base| format!("{base}/models"))
            } else {
                Some(native_url.to_owned())
            };
            Ok((url, vault.key(definition.id)))
        })
        .await?;
    let fallback_source = if let (Some(url), Some(key)) = (url, key) {
        match tokio::task::spawn_blocking(move || fetch(&url, &key, definition.route))
            .await
            .map_err(Problem::internal)?
        {
            Ok(Some(ids)) => return Ok(Catalog::new(&provider, ids, "provider", documented)),
            Err(401 | 403)
                if matches!(definition.route, Route::Anthropic | Route::Compatible(_)) =>
            {
                "rejected"
            }
            _ => "fallback",
        }
    } else if matches!(definition.route, Route::Anthropic | Route::Compatible(_)) {
        "unconfigured"
    } else {
        "official"
    };
    Ok(Catalog::new(
        &provider,
        documented.iter().map(|id| (*id).to_owned()).collect(),
        fallback_source,
        documented,
    ))
}

fn fetch(url: &str, key: &str, route: Route) -> std::result::Result<Option<Vec<String>>, u16> {
    let mut builder = ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout(Duration::from_secs(8));
    if !vault::loopback(url)
        && let Some(proxy) = env::var_os("CRAFTING_TABLE_OUTBOUND_PROXY")
            .or_else(|| env::var_os("ANTOU_OUTBOUND_PROXY"))
            .filter(|value| !value.is_empty())
    {
        let Some(proxy) = proxy
            .to_str()
            .and_then(|value| ureq::Proxy::new(value).ok())
        else {
            return Ok(None);
        };
        builder = builder.proxy(proxy);
    }
    let request = builder.build().get(url).set("Accept", "application/json");
    let reply = match if route == Route::Anthropic {
        request
            .set("x-api-key", key)
            .set("anthropic-version", "2023-06-01")
            .call()
    } else {
        let bearer = zeroize::Zeroizing::new(format!("Bearer {key}"));
        request.set("Authorization", &bearer).call()
    } {
        Ok(reply) if reply.status() == 200 => reply,
        Err(ureq::Error::Status(status, _)) => return Err(status),
        _ => return Ok(None),
    };
    let Some(mut ids) = parse(reply.into_reader()) else {
        return Ok(None);
    };
    ids.retain(|id| !id.contains(key));
    Ok((!ids.is_empty()).then_some(ids))
}

fn parse(reader: impl Read) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct List {
        data: Vec<Model>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
        #[serde(default)]
        architecture: serde_json::Value,
    }

    const MAX_BODY: u64 = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    reader.take(MAX_BODY + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BODY {
        return None;
    }
    let list: List = serde_json::from_slice(&bytes).ok()?;
    let mut ids = Vec::new();
    for model in list.data {
        let has_text = model.architecture["output_modalities"]
            .as_array()
            .is_none_or(|modalities| modalities.iter().any(|mode| mode == "text"));
        if has_text
            && !model.id.is_empty()
            && model.id.len() <= 120
            && model
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:".contains(&byte))
            && !ids.contains(&model.id)
        {
            ids.push(model.id);
            if ids.len() == 256 {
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
        crate::model_settings::configure(
            &store,
            &mut db,
            &json!({
                "default":"deepseek",
                "models":{"deepseek":"legacy-deepseek","minimax":"legacy-minimax"}
            }),
        )
        .unwrap();
        crate::model_settings::configure(
            &store,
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

    #[test]
    fn existing_known_model_keeps_its_efforts_when_the_provider_list_omits_it() {
        let catalog = Catalog::new(
            "deepseek",
            vec!["deepseek-v4-pro".into()],
            "provider",
            &["deepseek-flash", "deepseek-v4-pro"],
        );
        assert_eq!(catalog.ids, ["deepseek-v4-pro"]);
        assert_eq!(
            catalog.efforts["deepseek-flash"],
            ["none", "low", "high", "max"]
        );
    }
}
