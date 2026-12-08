use crate::{
    auth::device_id,
    error::{Problem, Result},
    storage::{now, select},
    validate::uuid,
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
