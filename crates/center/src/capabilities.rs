use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    auth::device_id,
    error::{Problem, Result},
    jobs::ONLINE_FOR,
    storage::{now, select, write_transaction},
};

const OPERATIONS: [(&str, &str); 8] = [
    ("node-info", "设备信息"),
    ("pdf", "PDF 转图"),
    ("thermal-sim", "MATLAB 热仿真"),
    ("thermal-test", "板载温度测量"),
    ("gpu-info", "GPU 信息"),
    ("gpu-compute", "MATLAB GPU 计算"),
    ("storage-store", "保存至设备存储"),
    ("storage-fetch", "从设备存储读取"),
];

fn is_operation(id: &str) -> bool {
    OPERATIONS.iter().any(|(operation, _)| *operation == id)
}

#[derive(Deserialize, Serialize)]
struct Probe {
    probe: String,
    platform: String,
    architecture: String,
    #[serde(default)]
    hardware_model: String,
    cpu_threads: u32,
    capabilities: Vec<Observation>,
}

#[derive(Deserialize, Serialize)]
struct Observation {
    id: String,
    verified: bool,
    detail: String,
}

#[derive(Serialize)]
pub(crate) struct Inventory {
    device: String,
    online: bool,
    checked_at: Option<f64>,
    platform: String,
    architecture: String,
    hardware_model: String,
    cpu_threads: u32,
    capabilities: Vec<Entry>,
}

#[derive(Serialize)]
struct Entry {
    id: &'static str,
    label: &'static str,
    alias: String,
    enabled: bool,
    available: bool,
    verified: bool,
    detail: String,
}

pub(crate) fn record(
    db: &Connection,
    device: &str,
    report: Option<&Value>,
    clock: f64,
) -> Result<()> {
    let Some(report) = report.filter(|report| !report.is_null()) else {
        // A legacy worker may reconnect after a newer worker using the same pairing.
        // Keep its capability flags, but never attribute another executable's probe to it.
        db.execute(
            "DELETE FROM executor_capability_reports WHERE device=?1",
            [device],
        )?;
        return Ok(());
    };
    fn clean(text: &str, limit: usize) -> bool {
        text.chars().count() <= limit && !text.chars().any(char::is_control)
    }
    let invalid = || Problem::bad("设备能力检测报告无效。");
    let report: Probe = Probe::deserialize(report).map_err(|_| invalid())?;
    if !Uuid::parse_str(&report.probe).is_ok_and(|id| !id.is_nil())
        || !clean(&report.platform, 24)
        || !clean(&report.architecture, 24)
        || !clean(&report.hardware_model, 128)
        || report.cpu_threads > 65_536
        || report.capabilities.len() > OPERATIONS.len()
        || report.capabilities.iter().enumerate().any(|(pos, entry)| {
            !is_operation(&entry.id)
                || !clean(&entry.detail, 160)
                || report.capabilities[..pos]
                    .iter()
                    .any(|previous| previous.id == entry.id)
        })
    {
        return Err(invalid());
    }
    let payload = serde_json::to_string(&report)?;
    db.execute(
        "INSERT INTO executor_capability_reports(device,probe,checked,payload) VALUES(?1,?2,?3,?4)
         ON CONFLICT(device) DO UPDATE SET probe=excluded.probe,checked=excluded.checked,payload=excluded.payload
         WHERE executor_capability_reports.probe<>excluded.probe",
        params![device, report.probe, clock, payload],
    )?;
    Ok(())
}

pub(crate) fn view(db: &Connection, device: &str) -> Result<Inventory> {
    let (seen, caps, checked_at, payload): (f64, String, Option<f64>, Option<String>) = db
        .query_row(
            "SELECT d.seen,d.caps,r.checked,r.payload FROM devices d
             LEFT JOIN executor_capability_reports r ON r.device=d.id
             WHERE d.id=?1",
            [device_id(device)?],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
        .ok_or_else(|| Problem::missing("执行设备未登记。"))?;
    let caps: Vec<String> = serde_json::from_str(&caps)?;
    let probe: Option<Probe> = payload.as_deref().map(serde_json::from_str).transpose()?;
    let settings = select(
        db,
        "SELECT operation,alias,enabled FROM executor_capability_settings WHERE device=?1",
        &[&device],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
            ))
        },
    )?;
    let online = seen > now() - ONLINE_FOR;
    let mut capabilities = Vec::new();
    for (id, label) in OPERATIONS {
        let advertised = caps.iter().any(|cap| cap == id);
        let observation = probe
            .as_ref()
            .and_then(|probe| probe.capabilities.iter().find(|entry| entry.id == id));
        let setting = settings.iter().find(|setting| setting.0 == id);
        if !advertised && observation.is_none() && setting.is_none() {
            continue;
        }
        capabilities.push(Entry {
            id,
            label,
            alias: setting.map(|setting| setting.1.clone()).unwrap_or_default(),
            enabled: setting.is_none_or(|setting| setting.2),
            available: online && advertised,
            verified: advertised && observation.is_some_and(|entry| entry.verified),
            detail: observation
                .map(|entry| entry.detail.clone())
                .unwrap_or_default(),
        });
    }
    let (platform, architecture, hardware_model, cpu_threads) = probe
        .map(|probe| {
            (
                probe.platform,
                probe.architecture,
                probe.hardware_model,
                probe.cpu_threads,
            )
        })
        .unwrap_or_default();
    Ok(Inventory {
        device: device.to_owned(),
        online,
        checked_at,
        platform,
        architecture,
        hardware_model,
        cpu_threads,
        capabilities,
    })
}

pub(crate) fn edit(db: &mut Connection, device: &str, body: &Value) -> Result<Inventory> {
    let device = device_id(device)?;
    let operation = body["capability"]
        .as_str()
        .filter(|value| is_operation(value))
        .ok_or_else(|| Problem::bad("未识别的设备能力。"))?;
    let alias = body
        .get("alias")
        .map(|value| {
            value
                .as_str()
                .map(str::trim)
                .filter(|alias| alias.chars().count() <= 48 && !alias.chars().any(char::is_control))
                .ok_or_else(|| Problem::bad("能力别名最多 48 个字符。"))
        })
        .transpose()?;
    let enabled = body
        .get("enabled")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| Problem::bad("能力启用状态无效。"))
        })
        .transpose()?;
    if alias.is_none() && enabled.is_none() {
        return Err(Problem::bad("请选择要修改的能力设置。"));
    }

    let tx = write_transaction(db)?;
    if tx.execute(
        "INSERT INTO executor_capability_settings(device,operation,alias,enabled)
         SELECT ?1,?2,COALESCE(?3,''),COALESCE(?4,1) WHERE EXISTS(SELECT 1 FROM devices WHERE id=?1)
         ON CONFLICT(device,operation) DO UPDATE SET
             alias=COALESCE(?3,executor_capability_settings.alias),
             enabled=COALESCE(?4,executor_capability_settings.enabled)",
        params![device, operation, alias, enabled],
    )? == 0
    {
        return Err(Problem::missing("执行设备未登记。"));
    }
    tx.execute(
        "DELETE FROM executor_capability_settings WHERE device=?1 AND operation=?2 AND alias='' AND enabled=1",
        params![device, operation],
    )?;
    let inventory = view(&tx, device)?;
    tx.commit()?;
    Ok(inventory)
}

pub(crate) fn allows_operation(db: &Connection, id: &str, operation: &str) -> Result<bool> {
    if !is_operation(operation) {
        return Ok(true);
    }
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM executor_capability_settings
            WHERE device=?1 AND operation=?2 AND NOT enabled)",
        params![id, operation],
        |row| row.get(0),
    )?)
}

pub(crate) fn filter_disabled(db: &Connection, id: &str, caps: &mut Vec<String>) -> Result<()> {
    let disabled = select(
        db,
        "SELECT operation FROM executor_capability_settings WHERE device=?1 AND NOT enabled",
        &[&id],
        |row| row.get::<_, String>(0),
    )?;
    caps.retain(|cap| !disabled.contains(cap));
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum DeviceFamily {
    Windows,
    RaspberryPi,
}

pub(crate) fn match_device(
    db: &Connection,
    requirements: &[&str],
    cutoff: f64,
    requested: Option<&str>,
    family: Option<DeviceFamily>,
) -> Result<Option<String>> {
    if requirements.is_empty()
        || requirements
            .iter()
            .any(|operation| !is_operation(operation))
    {
        return Err(Problem::bad("任务要求未识别的设备能力。"));
    }
    let required = serde_json::to_string(requirements)?;
    let family = family.map(|family| match family {
        DeviceFamily::Windows => "windows",
        DeviceFamily::RaspberryPi => "raspberry-pi",
    });
    Ok(db
        .query_row(
            "SELECT d.id FROM devices d
             LEFT JOIN executor_capability_reports r ON r.device=d.id
             WHERE d.seen>?1 AND (?2 IS NULL OR d.id=?2)
               AND (?4 IS NULL OR CASE ?4
                   WHEN 'windows' THEN json_extract(r.payload,'$.platform')='windows'
                   WHEN 'raspberry-pi' THEN
                       json_extract(r.payload,'$.platform')='linux'
                       AND json_extract(r.payload,'$.architecture') IN ('arm','aarch64')
                       AND json_extract(r.payload,'$.hardware_model') LIKE 'Raspberry Pi %'
                   ELSE 0 END)
               AND NOT EXISTS(
                 SELECT 1 FROM json_each(?3) wanted
                 WHERE NOT EXISTS(SELECT 1 FROM json_each(d.caps) cap WHERE cap.value=wanted.value)
                    OR EXISTS(SELECT 1 FROM executor_capability_settings s
                              WHERE s.device=d.id AND s.operation=wanted.value AND NOT s.enabled)
               )
             ORDER BY d.id='center' DESC,d.seen DESC,d.id LIMIT 1",
            params![cutoff, requested, required, family],
            |row| row.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Store;
    use serde_json::json;

    fn device(db: &Connection, name: &str, caps: &[&str], seen: f64) {
        db.execute(
            "INSERT INTO devices(id,hash,seen,caps) VALUES(?1,?1,?2,?3)",
            params![name, seen, serde_json::to_string(caps).unwrap()],
        )
        .unwrap();
    }

    #[test]
    fn matches_all_requirements_and_preserves_operator_settings_across_probes() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let clock = now();
        let cutoff = clock - ONLINE_FOR;
        let both = ["thermal-sim", "gpu-compute"];
        device(&db, "offline", &both, cutoff - 1.0);
        device(&db, "matlab-only", &["thermal-sim"], clock);
        device(&db, "workstation", &both, clock);
        assert_eq!(
            match_device(&db, &both, cutoff, None, None)
                .unwrap()
                .as_deref(),
            Some("workstation")
        );
        assert!(
            match_device(&db, &both, cutoff, Some("matlab-only"), None)
                .unwrap()
                .is_none()
        );

        let report = json!({
            "probe": Uuid::new_v4().to_string(), "platform":"windows", "architecture":"x86_64", "cpu_threads":16,
            "capabilities":[{"id":"gpu-compute","verified":true,"detail":"测试卡"}]
        });
        record(&db, "workstation", Some(&report), clock).unwrap();
        record(&db, "workstation", Some(&report), clock + 5.0).unwrap();
        assert_eq!(view(&db, "workstation").unwrap().checked_at, Some(clock));

        edit(
            &mut db,
            "workstation",
            &json!({
                "capability":"gpu-compute", "enabled":false, "alias":"专用显卡"
            }),
        )
        .unwrap();
        edit(
            &mut db,
            "workstation",
            &json!({
                "capability":"gpu-compute", "alias":"仿真显卡"
            }),
        )
        .unwrap();
        assert!(!allows_operation(&db, "workstation", "gpu-compute").unwrap());
        let mut advertised = both.map(str::to_owned).to_vec();
        filter_disabled(&db, "workstation", &mut advertised).unwrap();
        assert_eq!(advertised, ["thermal-sim"]);
        assert!(
            match_device(&db, &both, cutoff, None, None)
                .unwrap()
                .is_none()
        );

        let mut next = report;
        next["probe"] = json!(Uuid::new_v4().to_string());
        record(&db, "workstation", Some(&next), clock + 10.0).unwrap();
        let inventory = edit(
            &mut db,
            "workstation",
            &json!({
                "capability":"gpu-compute", "enabled":true
            }),
        )
        .unwrap();
        let gpu = inventory
            .capabilities
            .iter()
            .find(|entry| entry.id == "gpu-compute")
            .unwrap();
        assert_eq!(inventory.checked_at, Some(clock + 10.0));
        assert_eq!(gpu.alias, "仿真显卡");
        assert!(gpu.available && gpu.verified && gpu.enabled);
        assert_eq!(
            match_device(&db, &both, cutoff, None, None)
                .unwrap()
                .as_deref(),
            Some("workstation")
        );

        store.revoke("workstation").unwrap();
        store.pair("workstation", "new token").unwrap();
        let inventory = view(&db, "workstation").unwrap();
        assert!(!inventory.online);
        assert!(inventory.checked_at.is_none() && inventory.capabilities.is_empty());
    }

    #[test]
    fn named_machine_families_require_reported_hardware() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let db = store.connect().unwrap();
        let clock = now();
        let cutoff = clock - ONLINE_FOR;
        let sensor = ["thermal-test"];
        device(&db, "advertised-only", &sensor, clock);
        device(&db, "other-arm", &sensor, clock);
        let mut report = json!({
            "probe": Uuid::new_v4().to_string(), "platform":"linux", "architecture":"aarch64",
            "hardware_model":"Orange Pi 5", "cpu_threads":8, "capabilities":[]
        });
        record(&db, "other-arm", Some(&report), clock).unwrap();
        assert!(
            match_device(&db, &sensor, cutoff, None, Some(DeviceFamily::RaspberryPi))
                .unwrap()
                .is_none()
        );
        device(&db, "sensor", &sensor, clock);
        report["hardware_model"] = json!("Raspberry Pi 4 Model B");
        record(&db, "sensor", Some(&report), clock).unwrap();
        assert_eq!(
            match_device(&db, &sensor, cutoff, None, Some(DeviceFamily::RaspberryPi))
                .unwrap()
                .as_deref(),
            Some("sensor")
        );
        assert!(
            match_device(&db, &sensor, cutoff, None, Some(DeviceFamily::Windows))
                .unwrap()
                .is_none()
        );
        record(&db, "sensor", None, clock + 1.0).unwrap();
        assert!(
            match_device(&db, &sensor, cutoff, None, Some(DeviceFamily::RaspberryPi))
                .unwrap()
                .is_none()
        );
        assert!(
            match_device(&db, &sensor, cutoff, Some("sensor"), None)
                .unwrap()
                .is_some()
        );
    }
}
