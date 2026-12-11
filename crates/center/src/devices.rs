use crate::{
    auth::device_id,
    error::{Problem, Result},
    storage::{now, select, write_transaction},
    validate::{bounded, uuid},
};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

const PRESENCE_INTERVAL: f64 = 30.0;
const CLIENT_ONLINE_FOR: f64 = 90.0;

pub(crate) fn touch(db: &Connection, id: &str, platform: &str) -> Result<()> {
    let id = uuid(&json!(id))?;
    if !matches!(platform, "windows" | "android" | "desktop") {
        return Err(Problem::bad("客户端类型无效。"));
    }
    let clock = now();
    db.execute(
        "INSERT INTO client_devices(id,platform,seen) VALUES(?1,?2,?3)
         ON CONFLICT(id) DO UPDATE SET seen=excluded.seen,platform=excluded.platform
         WHERE client_devices.seen<=?4 OR client_devices.platform<>excluded.platform",
        params![id, platform, clock, clock - PRESENCE_INTERVAL],
    )?;
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct ClientStatus {
    id: String,
    platform: String,
    name: String,
    online: bool,
}

pub(crate) fn clients(db: &Connection, clock: f64) -> Result<Vec<ClientStatus>> {
    select(
        db,
        "SELECT id,platform,name,seen FROM client_devices ORDER BY platform,id",
        &[],
        |row| {
            Ok(ClientStatus {
                id: row.get(0)?,
                platform: row.get(1)?,
                name: row.get(2)?,
                online: row.get::<_, f64>(3)? > clock - CLIENT_ONLINE_FOR,
            })
        },
    )
}

pub(crate) fn pair_windows(db: &mut Connection, body: &Value) -> Result<Value> {
    let id = format!("windows-{}", uuid(&body["installation"])?);
    let hash = body["credential_hash"]
        .as_str()
        .filter(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(|| Problem::bad("执行设备凭据校验值无效。"))?;
    let machine = bounded(&body["computer_name"], 36, true)?;
    if machine.chars().any(char::is_control) {
        return Err(Problem::bad("Windows 设备名称无效。"));
    }
    let name = if machine.is_empty() {
        "Windows 执行端".to_owned()
    } else {
        format!("Windows · {machine}")
    };
    let transaction = write_transaction(db)?;
    // Retrying after a lost response can only confirm the same credential.
    let changed = transaction.execute(
        "INSERT INTO devices(id,hash) VALUES(?1,?2)
         ON CONFLICT(id) DO UPDATE SET hash=excluded.hash WHERE devices.hash=excluded.hash",
        params![id, hash],
    )?;
    if changed == 0 {
        return Err(Problem::conflict("此执行设备已有不同的配对凭据。"));
    }
    transaction.execute(
        "INSERT OR IGNORE INTO executor_names(id,name) VALUES(?1,?2)",
        params![id, name],
    )?;
    transaction.commit()?;
    Ok(json!({"id":id}))
}

pub(crate) fn rename(db: &Connection, kind: &str, id: &str, body: &Value) -> Result<Value> {
    let name = body["name"]
        .as_str()
        .map(str::trim)
        .filter(|name| {
            !name.is_empty() && name.chars().count() <= 48 && !name.chars().any(char::is_control)
        })
        .ok_or_else(|| Problem::bad("设备名称需为 1 到 48 个字符。"))?;
    let changed = match kind {
        "client" => db.execute(
            "UPDATE client_devices SET name=?1 WHERE id=?2",
            params![name, uuid(&json!(id))?],
        )?,
        "executor" => db.execute(
            "INSERT INTO executor_names(id,name) SELECT ?1,?2
             WHERE ?1='center' OR EXISTS(SELECT 1 FROM devices WHERE id=?1)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name",
            params![device_id(id)?, name],
        )?,
        _ => return Err(Problem::bad("设备类型无效。")),
    };
    if changed == 0 {
        return Err(Problem::missing("未找到这台设备。"));
    }
    Ok(json!({"id":id,"name":name}))
}

pub(crate) fn set_icon(db: &Connection, kind: &str, id: &str, body: &Value) -> Result<()> {
    let choices = match kind {
        "executor" => {
            let id = device_id(id)?;
            if id != "center"
                && !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1)",
                    [id],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Err(Problem::missing("未找到这台执行设备。"));
            }
            crate::display_icons::DEVICES
        }
        "provider" if crate::model_providers::get(id).is_some() => {
            crate::display_icons::CONNECTIONS
        }
        _ => return Err(Problem::bad("无法更改此图标。")),
    };
    let icon = body["icon"]
        .as_str()
        .filter(|value| value.is_empty() || choices.iter().any(|(id, _)| value == id))
        .ok_or_else(|| Problem::bad("请选择列表中的图标。"))?;
    if icon.is_empty() {
        db.execute(
            "DELETE FROM display_icons WHERE kind=?1 AND id=?2",
            params![kind, id],
        )?;
    } else {
        db.execute(
            "INSERT INTO display_icons(kind,id,icon) VALUES (?1,?2,?3)
             ON CONFLICT(kind,id) DO UPDATE SET icon=excluded.icon",
            params![kind, id, icon],
        )?;
    }
    Ok(())
}
