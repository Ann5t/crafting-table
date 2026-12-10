use std::{
    io::Cursor,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    auth::{self, Device},
    error::{Problem, Result},
    jobs::{self, ONLINE_FOR},
    storage::now,
    validate::{bounded, decode, identifier},
};

const MAX_JPEG: usize = 384 * 1024;
pub(crate) const MAX_BODY: usize = MAX_JPEG.div_ceil(3) * 4 + 4096;
const LIFETIME: Duration = Duration::from_secs(15 * 60);
const MAX_WINDOWS: usize = 48;
const VISIBLE_WINDOWS: usize = 12;

#[derive(Clone, Default)]
pub(crate) struct Activity(Arc<Mutex<Vec<Arc<Observation>>>>);

#[derive(Deserialize)]
pub(crate) struct Query {
    view: Option<String>,
    revision: Option<String>,
}

struct Observation {
    id: String,
    job: String,
    conversation: String,
    lease: [u8; 32],
    kind: String,
    title: String,
    action: String,
    revision: String,
    jpeg: String,
    pointer: Option<(u16, u16)>,
    seen: Instant,
}

impl Activity {
    pub(crate) fn publish(&self, db: &Connection, device: &Device, body: &Value) -> Result<()> {
        let job = jobs::live_job(db, device, body)?;
        if job.kind != "chat" || job.workspace_id.is_empty() {
            return Err(Problem::forbidden("本轮未开放执行画面。"));
        }
        let kind = bounded(&body["kind"], 24, false)?;
        if !matches!(kind, "browser" | "desktop" | "isolated_desktop") {
            return Err(Problem::bad("执行画面类型无效。"));
        }
        let window = bounded(&body["window"], 32, false)?;
        if !window
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(Problem::bad("执行窗口编号无效。"));
        }
        let title = bounded(&body["title"], 160, false)?.to_owned();
        let action = bounded(&body["action"], 32, false)?.to_owned();
        let lease = auth::hash(body["lease"].as_str().unwrap_or_default().as_bytes());
        let jpeg = decode(&body["jpeg"], MAX_JPEG)?;
        let (width, height) =
            image::ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg)
                .into_dimensions()
                .map_err(|_| Problem::bad("执行画面 JPEG 无效。"))?;
        if width == 0 || height == 0 || width > 2560 || height > 1440 {
            return Err(Problem::bad("执行画面尺寸超出限制。"));
        }
        let pointer = if body["pointer"].is_null() {
            None
        } else {
            let coordinate = |axis: &str| {
                body["pointer"][axis]
                    .as_u64()
                    .filter(|value| *value <= 999)
                    .map(|value| value as u16)
                    .ok_or_else(|| Problem::bad("执行画面指针位置无效。"))
            };
            Some((coordinate("x")?, coordinate("y")?))
        };
        let id = format!("{}/{kind}/{window}", job.id);
        let now = Instant::now();
        let mut observations = self.0.lock().unwrap_or_else(|locked| locked.into_inner());
        observations.retain(|entry| entry.id != id && now.duration_since(entry.seen) < LIFETIME);
        if observations.len() >= MAX_WINDOWS {
            observations.remove(0);
        }
        observations.push(Arc::new(Observation {
            id,
            job: job.id,
            conversation: job.conversation,
            lease,
            kind: kind.to_owned(),
            title,
            action,
            revision: Uuid::new_v4().to_string(),
            jpeg: body["jpeg"].as_str().unwrap_or_default().to_owned(),
            pointer,
            seen: now,
        }));
        Ok(())
    }

    pub(crate) fn read(&self, db: &Connection, conversation: &str, query: Query) -> Result<Value> {
        let conversation = identifier(conversation)?;
        let matching = {
            let mut observations = self.0.lock().unwrap_or_else(|locked| locked.into_inner());
            observations.retain(|entry| entry.seen.elapsed() < LIFETIME);
            observations
                .iter()
                .rev()
                .filter(|entry| entry.conversation == conversation)
                .take(VISIBLE_WINDOWS)
                .cloned()
                .collect::<Vec<_>>()
        };
        let mut statement = db.prepare_cached(
            "SELECT CASE WHEN j.status='running' AND j.touched<=?3 THEN 'uncertain' ELSE j.status END,
                    j.lease, coalesce(n.name,j.target)
             FROM jobs j LEFT JOIN executor_names n ON n.id=j.target
             WHERE j.id=?1 AND j.conversation=?2",
        )?;
        let expected = query.view.as_deref();
        let active_after = now() - ONLINE_FOR;
        let mut visible = Vec::with_capacity(matching.len());
        let mut selected = None;
        let mut first = None;
        for entry in &matching {
            let job = statement
                .query_row(params![entry.job, conversation, active_after], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .optional()?;
            let Some((status, Some(lease), device)) = job else {
                continue;
            };
            if entry.lease != auth::hash(lease.as_bytes()) {
                continue;
            }
            first.get_or_insert(entry);
            if expected == Some(entry.id.as_str()) {
                selected = Some(entry);
            }
            visible.push(json!({
                "id": entry.id, "job": entry.job, "title": entry.title, "kind": entry.kind,
                "action": entry.action, "status": status, "device": device,
                "revision": entry.revision,
                "pointer": entry.pointer.map(|(x,y)| json!({"x":x,"y":y})),
            }));
        }
        let selected = selected.or(first);
        let frame = selected
            .filter(|entry| query.revision.as_deref() != Some(entry.revision.as_str()))
            .map(|entry| entry.jpeg.as_str());
        Ok(json!({"windows":visible,"selected":selected.map(|entry| &entry.id),"jpeg":frame}))
    }
}
