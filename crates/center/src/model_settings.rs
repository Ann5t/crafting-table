use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    error::{Problem, Result},
    model_catalog,
    model_providers::{self, PROVIDERS},
    storage::{Store, select, write_transaction},
    validate::{bounded, uuid},
    vault::Vault,
};

#[derive(Serialize)]
pub(crate) struct Settings {
    pub(crate) models: BTreeMap<String, String>,
    pub(crate) default: String,
    pub(crate) model_efforts: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub(crate) struct Preset {
    id: String,
    name: String,
    provider: String,
    model: String,
    effort: String,
}

impl Preset {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            name: row.get(1)?,
            provider: row.get(2)?,
            model: row.get(3)?,
            effort: row.get(4)?,
        })
    }
}

#[derive(Serialize)]
pub(crate) struct Presets {
    pub(crate) default: String,
    pub(crate) items: Vec<Preset>,
}

pub(crate) fn presets(db: &Connection) -> Result<Presets> {
    Ok(Presets {
        default: preset_default(db)?,
        items: select(
            db,
            "SELECT id,name,provider,model,effort FROM model_presets ORDER BY rowid",
            &[],
            Preset::read,
        )?,
    })
}

fn preset_default(db: &Connection) -> Result<String> {
    Ok(db.query_row(
        "SELECT value FROM settings WHERE key='default_model_preset'",
        [],
        |row| row.get(0),
    )?)
}

fn set_preset_id(db: &Connection, id: &str) -> Result<()> {
    db.execute(
        "UPDATE settings SET value=?1 WHERE key='default_model_preset'",
        [id],
    )?;
    Ok(())
}

fn find_preset(db: &Connection, id: &str) -> Result<Preset> {
    db.query_row(
        "SELECT id,name,provider,model,effort FROM model_presets WHERE id=?1",
        [id],
        Preset::read,
    )
    .optional()?
    .ok_or_else(|| Problem::missing("这套模型方案已不存在。"))
}

fn write_preset(db: &Connection, preset: &Preset) -> Result<()> {
    db.execute(
        "INSERT INTO model_presets(id,name,provider,model,effort) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, provider=excluded.provider,
             model=excluded.model, effort=excluded.effort",
        params![
            preset.id,
            preset.name,
            preset.provider,
            preset.model,
            preset.effort
        ],
    )?;
    Ok(())
}

/// Project the selected preset onto the fields older clients and workers already understand.
fn apply_preset(db: &Connection, preset: &Preset) -> Result<()> {
    project_connection(db, preset)?;
    set_default(db, &preset.provider)?;
    set_preset_id(db, &preset.id)
}

fn project_connection(db: &Connection, preset: &Preset) -> Result<()> {
    let mut settings = load(db)?;
    settings
        .models
        .insert(preset.provider.clone(), preset.model.clone());
    if preset.effort.is_empty() {
        settings.model_efforts.remove(&preset.provider);
    } else {
        settings
            .model_efforts
            .insert(preset.provider.clone(), preset.effort.clone());
    }
    db.execute(
        "UPDATE settings SET value=?1 WHERE key='models'",
        [serde_json::to_string(&settings.models)?],
    )?;
    db.execute(
        "UPDATE settings SET value=?1 WHERE key='model_efforts'",
        [serde_json::to_string(&settings.model_efforts)?],
    )?;
    Ok(())
}

pub(crate) fn edit_presets(store: &Store, db: &mut Connection, body: &Value) -> Result<Value> {
    let id = uuid(&body["id"])?;
    let transaction = write_transaction(db)?;
    let default = preset_default(&transaction)?;
    match body["action"].as_str() {
        Some("save") => {
            let name = bounded(&body["name"], 40, false)?;
            if name.chars().any(char::is_control) {
                return Err(Problem::bad("方案名称不能包含换行或控制字符。"));
            }
            let provider = bounded(&body["provider"], 30, false)?;
            let definition =
                model_providers::get(provider).ok_or_else(|| Problem::bad("未知的 AI 连接。"))?;
            let model = bounded(&body["model"], 120, provider == "codex")?;
            let effort = bounded(&body["effort"], 12, true)?;
            if !effort.is_empty() && !model_catalog::efforts(provider, model).contains(&effort) {
                return Err(Problem::bad("所选模型不支持这个思考强度。"));
            }
            let preset = Preset {
                id: id.clone(),
                name: name.to_owned(),
                provider: definition.id.to_owned(),
                model: model.to_owned(),
                effort: effort.to_owned(),
            };
            let vault = Vault::read(store.provider_vault())?;
            write_preset(&transaction, &preset)?;
            let settings = load(&transaction)?;
            if default == id
                || (settings.default.is_empty() && configured(&transaction, &vault, provider)?)
            {
                apply_preset(&transaction, &preset)?;
            } else if settings.default.is_empty() || !settings.models.contains_key(provider) {
                // A user may choose their model before completing the provider's authentication.
                project_connection(&transaction, &preset)?;
            }
        }
        Some("default") => {
            let preset = find_preset(&transaction, &id)?;
            apply_preset(&transaction, &preset)?;
        }
        Some("remove") if id == default => {
            return Err(Problem::conflict("请先选择另一个新对话默认方案。"));
        }
        Some("remove") => {
            if transaction.execute("DELETE FROM model_presets WHERE id=?1", [&id])? == 0 {
                return Err(Problem::missing("这套模型方案已不存在。"));
            }
        }
        _ => return Err(Problem::bad("未知的模型方案操作。")),
    }
    transaction.commit()?;
    Ok(json!({"id":id}))
}

fn snapshot_preset(db: &Connection, settings: &Settings, provider: &str) -> Result<Option<String>> {
    let Some(definition) = model_providers::get(provider) else {
        return Ok(None);
    };
    let model = settings.models.get(provider).map_or("", String::as_str);
    if provider != "codex" && model.is_empty() {
        return Ok(None);
    }
    let effort = settings
        .model_efforts
        .get(provider)
        .map_or("", String::as_str);
    let id = preset_default(db)?;
    let existing = db
        .query_row(
            "SELECT id FROM model_presets WHERE provider=?1 AND model=?2 AND effort=?3
         ORDER BY id=?4 DESC, rowid LIMIT 1",
            params![provider, model, effort, id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        return Ok(Some(id));
    }
    let preset = Preset {
        id: ::uuid::Uuid::new_v4().to_string(),
        name: definition.name.to_owned(),
        provider: provider.to_owned(),
        model: model.to_owned(),
        effort: effort.to_owned(),
    };
    write_preset(db, &preset)?;
    Ok(Some(preset.id))
}

fn sync_default_preset(db: &Connection) -> Result<()> {
    let settings = load(db)?;
    let id = snapshot_preset(db, &settings, &settings.default)?.unwrap_or_default();
    set_preset_id(db, &id)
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
    sync_default_preset(&tx)?;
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
    let first_default_migration = db.execute(
        "INSERT OR IGNORE INTO settings VALUES ('chat_default_migrated','1')",
        [],
    )? != 0;
    let first_presets_migration = db.execute(
        "INSERT OR IGNORE INTO settings VALUES ('model_presets_migrated','1')",
        [],
    )? != 0;
    if !first_default_migration && !first_presets_migration {
        return Ok(());
    }
    let mut settings = load(db)?;
    let vault = Vault::read(store.provider_vault())?;
    // 0.3.5 wrote MiniMax on a fresh database before any connection was configured.
    if first_default_migration
        && settings.default == "minimax"
        && !configured(db, &vault, "minimax")?
    {
        set_default(db, "")?;
    }
    if current_default(db)?.is_empty() {
        ensure_default(db, &vault, &settings.models, None)?;
    }
    if first_presets_migration {
        settings.default = current_default(db)?;
        for provider in PROVIDERS {
            if provider.id == settings.default || configured(db, &vault, provider.id)? {
                snapshot_preset(db, &settings, provider.id)?;
            }
        }
    }
    sync_default_preset(db)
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
    ensure_default(db, vault, &load(db)?.models, Some(provider))?;
    sync_default_preset(db)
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
            sync_default_preset(db)?;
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

    #[test]
    fn named_presets_keep_the_full_route_and_a_second_connection_keeps_the_default() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        assert!(presets(&db).unwrap().items.is_empty());
        let first = ::uuid::Uuid::new_v4().to_string();
        edit_presets(
            &store,
            &mut db,
            &json!({"action":"save","id":first,"name":"首选",
                    "provider":"deepseek","model":"deepseek-v4-pro","effort":"low"}),
        )
        .unwrap();
        assert!(current_default(&db).unwrap().is_empty());

        for provider in ["deepseek", "minimax"] {
            let credential = serde_json::from_value(json!({"key":"isolated-test-key"})).unwrap();
            vault::edit(&store, &mut db, provider, Some(credential)).unwrap();
            assert_eq!(current_default(&db).unwrap(), "deepseek");
            assert_eq!(presets(&db).unwrap().default, first);
        }

        let named = ::uuid::Uuid::new_v4().to_string();
        edit_presets(
            &store,
            &mut db,
            &json!({"action":"save","id":named,"name":"深入思考",
                    "provider":"deepseek","model":"deepseek-flash","effort":"max"}),
        )
        .unwrap();
        assert_eq!(presets(&db).unwrap().items.len(), 2);
        assert_eq!(load(&db).unwrap().models["deepseek"], "deepseek-v4-pro");
        edit_presets(&store, &mut db, &json!({"action":"default","id":named})).unwrap();
        assert_eq!(load(&db).unwrap().models["deepseek"], "deepseek-flash");
        assert_eq!(load(&db).unwrap().model_efforts["deepseek"], "max");
        assert_eq!(presets(&db).unwrap().default, named);

        drop(db);
        drop(store);
        let store = Store::open(folder.path()).unwrap();
        let db = store.connect().unwrap();
        assert_eq!(presets(&db).unwrap().default, named);
        assert_eq!(load(&db).unwrap().models["minimax"], "MiniMax-M4");
        assert_eq!(load(&db).unwrap().model_efforts["deepseek"], "max");
    }

    #[test]
    fn legacy_configured_minimax_survives_both_migrations() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let credential = serde_json::from_value(json!({"key":"isolated-legacy-key"})).unwrap();
        vault::edit(&store, &mut db, "minimax", Some(credential)).unwrap();
        db.execute_batch(
            "DELETE FROM model_presets;
             DELETE FROM settings WHERE key IN ('chat_default_migrated','model_presets_migrated','default_model_preset');",
        ).unwrap();
        drop(db);
        drop(store);

        let store = Store::open(folder.path()).unwrap();
        let db = store.connect().unwrap();
        assert_eq!(current_default(&db).unwrap(), "minimax");
        let imported = presets(&db).unwrap();
        assert_eq!(imported.items.len(), 1);
        assert_eq!(imported.items[0].id, imported.default);
        assert_eq!(imported.items[0].model, "MiniMax-M4");
    }
}
