use std::collections::BTreeMap;

use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    error::{Problem, Result},
    model_catalog,
    model_providers::{self, PROVIDERS},
    storage::{Store, write_transaction},
    validate::bounded,
    vault::Vault,
};

#[derive(Serialize)]
pub(crate) struct Settings {
    pub(crate) models: BTreeMap<String, String>,
    pub(crate) default: String,
    pub(crate) model_efforts: BTreeMap<String, String>,
}

pub(crate) fn load(db: &Connection) -> Result<Settings> {
    let models: String =
        db.query_row("SELECT value FROM settings WHERE key='models'", [], |row| {
            row.get(0)
        })?;
    let default = current_default(db)?;
    let mut models: BTreeMap<String, String> = serde_json::from_str(&models)?;
    models.entry("codex".into()).or_default();
    let efforts: String = db.query_row(
        "SELECT value FROM settings WHERE key='model_efforts'",
        [],
        |row| row.get(0),
    )?;
    Ok(Settings {
        models,
        default,
        model_efforts: serde_json::from_str(&efforts)?,
    })
}

pub(crate) fn configure(store: &Store, db: &mut Connection, body: &Value) -> Result<Value> {
    let invalid = || Problem::bad("未知的 AI 连接。");
    let default = body
        .get("default")
        .map(|value| {
            value
                .as_str()
                .filter(|provider| model_providers::get(provider).is_some())
                .ok_or_else(invalid)
        })
        .transpose()?;
    let models = body["models"].as_object().ok_or_else(invalid)?;
    if models.is_empty()
        || models
            .keys()
            .any(|name| model_providers::get(name).is_none())
    {
        return Err(invalid());
    }
    let tx = write_transaction(db)?;
    let Settings {
        models: mut values,
        mut model_efforts,
        ..
    } = load(&tx)?;
    for (provider, model) in models {
        values.insert(provider.to_owned(), bounded(model, 120, true)?.to_owned());
    }
    if let Some(efforts) = body.get("model_efforts") {
        for (provider, effort) in efforts.as_object().ok_or_else(invalid)? {
            let model = values.get(provider).ok_or_else(invalid)?;
            let effort = bounded(effort, 12, true)?;
            if effort.is_empty() {
                model_efforts.remove(provider);
            } else if model_catalog::efforts(provider, model).contains(&effort) {
                model_efforts.insert(provider.to_owned(), effort.to_owned());
            } else {
                return Err(Problem::bad("所选模型不支持这个思考强度。"));
            }
        }
    }
    model_efforts.retain(|provider, effort| {
        values
            .get(provider)
            .is_some_and(|model| model_catalog::efforts(provider, model).contains(&effort.as_str()))
    });
    tx.execute(
        "UPDATE settings SET value=?1 WHERE key='models'",
        [serde_json::to_string(&values)?],
    )?;
    if let Some(provider) = default {
        set_default(&tx, provider)?;
    } else if current_default(&tx)?.is_empty() {
        let vault = Vault::read(store.provider_vault())?;
        ensure_default(
            &tx,
            &vault,
            &values,
            models.keys().next().map(String::as_str),
        )?;
    }
    tx.execute(
        "UPDATE settings SET value=?1 WHERE key='model_efforts'",
        [serde_json::to_string(&model_efforts)?],
    )?;
    tx.commit()?;
    Ok(json!({"ok": true}))
}

fn current_default(db: &Connection) -> Result<String> {
    Ok(db.query_row(
        "SELECT value FROM settings WHERE key='default'",
        [],
        |row| row.get(0),
    )?)
}

fn set_default(db: &Connection, provider: &str) -> Result<()> {
    db.execute(
        "UPDATE settings SET value=?1 WHERE key='default'",
        [provider],
    )?;
    Ok(())
}

pub(crate) fn initialize(store: &Store, db: &Connection) -> Result<()> {
    if db.execute(
        "INSERT OR IGNORE INTO settings VALUES ('chat_default_migrated','1')",
        [],
    )? == 0
    {
        return Ok(());
    }
    let settings = load(db)?;
    let vault = Vault::read(store.provider_vault())?;
    // 0.3.5 wrote MiniMax on a fresh database before any connection was configured.
    if settings.default == "minimax" && !configured(db, &vault, "minimax")? {
        set_default(db, "")?;
    }
    if current_default(db)?.is_empty() {
        ensure_default(db, &vault, &settings.models, None)?;
    }
    Ok(())
}

pub(crate) fn connection_changed(
    db: &Connection,
    vault: &Vault,
    provider: &str,
    clearing: bool,
) -> Result<()> {
    let current = current_default(db)?;
    if clearing && current == provider && !configured(db, vault, provider)? {
        set_default(db, "")?;
    } else if !current.is_empty() {
        return Ok(());
    }
    ensure_default(db, vault, &load(db)?.models, Some(provider))
}

fn ensure_default(
    db: &Connection,
    vault: &Vault,
    models: &BTreeMap<String, String>,
    preferred: Option<&str>,
) -> Result<()> {
    for provider in preferred
        .into_iter()
        .chain(PROVIDERS.iter().map(|provider| provider.id))
    {
        if (provider == "codex" || models.get(provider).is_some_and(|model| !model.is_empty()))
            && configured(db, vault, provider)?
        {
            return set_default(db, provider);
        }
    }
    Ok(())
}

fn configured(db: &Connection, vault: &Vault, provider: &str) -> Result<bool> {
    if vault.configured(provider) {
        return Ok(true);
    }
    if !matches!(provider, "codex" | "deepseek" | "minimax") {
        return Ok(false);
    }
    // A local API key or authenticated Codex is reported by the execution device.
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM devices, json_each(devices.caps) WHERE json_each.value=?1)",
        [provider],
        |row| row.get(0),
    )?)
}

pub(crate) fn device_ready(db: &Connection, advertised: &[String]) -> Result<()> {
    // A saved default survives temporary loss of a device, login or network.
    for provider in advertised
        .iter()
        .filter(|provider| matches!(provider.as_str(), "codex" | "deepseek" | "minimax"))
    {
        if db.execute(
            "UPDATE settings SET value=?1 WHERE key='default' AND value=''
             AND (?1='codex' OR (SELECT length(json_extract(value, '$.' || ?1))
                FROM settings WHERE key='models')>0)",
            [provider],
        )? != 0
        {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault;

    #[test]
    fn repairs_the_previous_unconfigured_minimax_default_on_open() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let key = serde_json::from_value(json!({"key":"isolated-test-key"})).unwrap();
        vault::edit(&store, &mut db, "deepseek", Some(key)).unwrap();
        assert_eq!(current_default(&db).unwrap(), "deepseek");

        set_default(&db, "minimax").unwrap();
        db.execute("DELETE FROM settings WHERE key='chat_default_migrated'", [])
            .unwrap();
        drop(db);
        drop(store);

        let store = Store::open(folder.path()).unwrap();
        assert_eq!(
            current_default(&store.connect().unwrap()).unwrap(),
            "deepseek"
        );
    }

    #[test]
    fn first_codex_login_becomes_default_and_a_later_claim_keeps_the_saved_choice() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        assert!(current_default(&db).unwrap().is_empty());

        device_ready(&db, &["codex".into()]).unwrap();
        assert_eq!(current_default(&db).unwrap(), "codex");

        configure(
            &store,
            &mut db,
            &json!({"models":{"deepseek":"deepseek-v4-pro"}}),
        )
        .unwrap();
        assert_eq!(current_default(&db).unwrap(), "codex");
        configure(
            &store,
            &mut db,
            &json!({
                "default":"deepseek","models":{"deepseek":"deepseek-v4-pro"}
            }),
        )
        .unwrap();
        device_ready(&db, &["codex".into()]).unwrap();
        assert_eq!(current_default(&db).unwrap(), "deepseek");
    }
}
