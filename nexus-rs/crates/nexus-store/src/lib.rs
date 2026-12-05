//! 本地持久化：任务、对话、设备。
//!
//! 用 redb（纯 Rust 的嵌入式 KV），一个文件、无外部服务、无 C 依赖——
//! 这样交叉编译到树莓派时不用为每个目标平台准备 C 工具链。
//!
//! 记忆正文不进这里，走 `~/nexus/memory/*.md`：可读、可 diff、可 git。

use std::sync::atomic::{AtomicU64, Ordering};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

const JOBS: TableDefinition<&str, &str> = TableDefinition::new("jobs");
const THREAD: TableDefinition<u64, &str> = TableDefinition::new("thread");
const DEVICES: TableDefinition<&str, &str> = TableDefinition::new("devices");

pub type Result<T> = std::result::Result<T, String>;

fn default_timeout() -> f64 {
    600.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub expr: String,
    pub cmd: String,
    pub node: String,
    pub status: String,
    pub lines: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default = "default_timeout")]
    pub timeout: f64,
    pub duration: Option<f64>,
    pub started: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub os: String,
    pub arch: String,
    pub tags: Vec<String>,
    pub last_seen: f64,
}

pub struct Store {
    db: Database,
    next_thread: AtomicU64,
}

impl Store {
    pub fn open(path: &str) -> Result<Self> {
        let db = Database::create(path).map_err(|e| e.to_string())?;

        // 建表（redb 只在写入时创建）
        {
            let w = db.begin_write().map_err(|e| e.to_string())?;
            {
                let _ = w.open_table(JOBS).map_err(|e| e.to_string())?;
                let _ = w.open_table(THREAD).map_err(|e| e.to_string())?;
                let _ = w.open_table(DEVICES).map_err(|e| e.to_string())?;
            }
            w.commit().map_err(|e| e.to_string())?;
        }

        let next = {
            let r = db.begin_read().map_err(|e| e.to_string())?;
            let t = r.open_table(THREAD).map_err(|e| e.to_string())?;
            let mut max = 0u64;
            let iter = t.iter().map_err(|e| e.to_string())?;
            for row in iter {
                let (k, _) = row.map_err(|e| e.to_string())?;
                max = max.max(k.value());
            }
            max + 1
        };

        Ok(Self {
            db,
            next_thread: AtomicU64::new(next),
        })
    }

    pub fn save_job(&self, j: &JobRecord) -> Result<()> {
        let json = serde_json::to_string(j).map_err(|e| e.to_string())?;
        let w = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut t = w.open_table(JOBS).map_err(|e| e.to_string())?;
            t.insert(j.id.as_str(), json.as_str())
                .map_err(|e| e.to_string())?;
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_jobs(&self) -> Vec<JobRecord> {
        let mut out = Vec::new();
        let Ok(r) = self.db.begin_read() else {
            return out;
        };
        let Ok(t) = r.open_table(JOBS) else {
            return out;
        };
        if let Ok(iter) = t.iter() {
            for row in iter.flatten() {
                let (_, v) = row;
                if let Ok(j) = serde_json::from_str::<JobRecord>(v.value()) {
                    out.push(j);
                }
            }
        }
        out.sort_by(|a, b| a.started.partial_cmp(&b.started).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    pub fn add_thread(&self, item: &str, _ts: f64) -> Result<()> {
        let key = self.next_thread.fetch_add(1, Ordering::SeqCst);
        let w = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut t = w.open_table(THREAD).map_err(|e| e.to_string())?;
            t.insert(key, item).map_err(|e| e.to_string())?;
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_thread(&self, limit: i64) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        let Ok(r) = self.db.begin_read() else {
            return all;
        };
        let Ok(t) = r.open_table(THREAD) else {
            return all;
        };
        if let Ok(iter) = t.iter() {
            for row in iter.flatten() {
                let (_, v) = row;
                all.push(v.value().to_string());
            }
        }
        let n = limit.max(0) as usize;
        if all.len() > n {
            all.split_off(all.len() - n)
        } else {
            all
        }
    }

    pub fn upsert_device(&self, d: &DeviceRecord) -> Result<()> {
        let json = serde_json::to_string(d).map_err(|e| e.to_string())?;
        let w = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut t = w.open_table(DEVICES).map_err(|e| e.to_string())?;
            t.insert(d.id.as_str(), json.as_str())
                .map_err(|e| e.to_string())?;
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_devices(&self) -> Vec<DeviceRecord> {
        let mut out = Vec::new();
        let Ok(r) = self.db.begin_read() else {
            return out;
        };
        let Ok(t) = r.open_table(DEVICES) else {
            return out;
        };
        if let Ok(iter) = t.iter() {
            for row in iter.flatten() {
                let (_, v) = row;
                if let Ok(d) = serde_json::from_str::<DeviceRecord>(v.value()) {
                    out.push(d);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db() -> String {
        let mut dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        dir.push("target");
        dir.push("testdb");
        let _ = std::fs::create_dir_all(&dir);
        dir.push(format!("t-{}-{}.db", std::process::id(), rand_suffix()));
        let s = dir.to_string_lossy().to_string();
        let _ = std::fs::remove_file(&s);
        s
    }

    fn rand_suffix() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }

    fn sample() -> JobRecord {
        JobRecord {
            id: "J-001".into(),
            expr: "tag:rpi".into(),
            cmd: "uname -m".into(),
            node: "RPI-02".into(),
            status: "ok".into(),
            lines: vec!["aarch64".into()],
            artifacts: vec![],
            timeout: 600.0,
            duration: Some(0.02),
            started: 1000.0,
        }
    }

    #[test]
    fn job_roundtrip_and_update() {
        let path = tmp_db();
        let s = Store::open(&path).unwrap();
        s.save_job(&sample()).unwrap();

        let mut j = sample();
        j.status = "failed".into();
        j.lines.push("boom".into());
        s.save_job(&j).unwrap();

        let all = s.load_jobs();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, "failed");
        assert_eq!(all[0].lines, vec!["aarch64".to_string(), "boom".to_string()]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn thread_keeps_order_and_limit() {
        let path = tmp_db();
        let s = Store::open(&path).unwrap();
        for i in 0..5 {
            s.add_thread(&format!("m{i}"), i as f64).unwrap();
        }
        let last3 = s.load_thread(3);
        assert_eq!(
            last3,
            vec!["m2".to_string(), "m3".to_string(), "m4".to_string()]
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn thread_survives_reopen() {
        let path = tmp_db();
        {
            let s = Store::open(&path).unwrap();
            s.add_thread("before", 0.0).unwrap();
        }
        {
            let s = Store::open(&path).unwrap();
            s.add_thread("after", 1.0).unwrap();
            assert_eq!(s.load_thread(10), vec!["before".to_string(), "after".to_string()]);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn device_upsert_is_idempotent() {
        let path = tmp_db();
        let s = Store::open(&path).unwrap();
        let mut d = DeviceRecord {
            id: "RPI-02".into(),
            os: "linux".into(),
            arch: "aarch64".into(),
            tags: vec!["rpi".into()],
            last_seen: 1.0,
        };
        s.upsert_device(&d).unwrap();
        d.tags.push("arm".into());
        d.last_seen = 2.0;
        s.upsert_device(&d).unwrap();
        let all = s.load_devices();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].tags, vec!["rpi".to_string(), "arm".to_string()]);
        let _ = std::fs::remove_file(path);
    }
}




