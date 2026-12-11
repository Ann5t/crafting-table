use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::{
    auth::{self, Device},
    error::{Problem, Result},
    jobs::{self, ONLINE_FOR},
    storage::now,
    validate::{bounded, identifier, uuid},
};

pub(crate) const MAX_RESULT: usize = 6 * 1024;
const MAX_PER_TURN: i64 = 12;

pub(crate) fn report(db: &Connection, device: &Device, body: &Value) -> Result<Value> {
    let parent = jobs::live_job(db, device, body)?;
    if parent.kind != "chat" {
        return Err(Problem::forbidden("只有当前对话任务可以委派子代理。"));
    }
    let id = uuid(&body["agent"])?;
    let lease = auth::hash(body["lease"].as_str().unwrap_or_default().as_bytes());
    let action = bounded(&body["action"], 12, false)?;
    if action == "start" {
        let title = bounded(&body["title"], 80, false)?;
        let created = db.execute(
            "INSERT INTO chat_subagents(id,job,lease_hash,title,status,created)
             SELECT ?1,?2,?3,?4,'running',?5
             WHERE (SELECT count(*) FROM chat_subagents WHERE job=?2 AND lease_hash=?3)<?6
             ON CONFLICT(id) DO NOTHING",
            params![id, parent.id, lease, title, now(), MAX_PER_TURN],
        )?;
        if created != 1 {
            let status = db.query_row(
                "SELECT status FROM chat_subagents WHERE id=?1 AND job=?2 AND lease_hash=?3 AND title=?4",
                params![id, parent.id, lease, title],
                |row| row.get::<_, String>(0),
            ).optional()?.ok_or_else(|| Problem::conflict("本轮可委派的子任务已满，或编号已使用。"))?;
            return Ok(json!({"id":id,"status":status}));
        }
        return Ok(json!({"id":id,"status":"running"}));
    }
    let status = db
        .query_row(
            "SELECT status FROM chat_subagents WHERE id=?1 AND job=?2 AND lease_hash=?3",
            params![id, parent.id, lease],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .ok_or_else(|| Problem::forbidden("此子代理不属于本轮。"))?;
    match action {
        "status" => Ok(json!({"status":status})),
        "stop" => {
            db.execute(
                "UPDATE chat_subagents SET status='stopping' WHERE id=?1 AND status='running'",
                [&id],
            )?;
            Ok(json!({"ok":true}))
        }
        "finish" => {
            if !matches!(status.as_str(), "running" | "stopping") {
                return Ok(json!({"status":status}));
            }
            let requested = bounded(&body["status"], 12, false)?;
            if !matches!(requested, "done" | "error" | "stopped") {
                return Err(Problem::bad("子代理完成状态无效。"));
            }
            let result = bounded(&body["result"], MAX_RESULT, true)?;
            if result.len() > MAX_RESULT {
                return Err(Problem::bad("子代理结果超出长度限制。"));
            }
            let (status, result) = if status == "stopping" || requested == "stopped" {
                ("stopped", "")
            } else {
                (requested, result)
            };
            db.execute(
                "UPDATE chat_subagents SET status=?2,result=?3
                 WHERE id=?1 AND status IN ('running','stopping')",
                params![id, status, result],
            )?;
            Ok(json!({"status":status}))
        }
        _ => Err(Problem::bad("未知的子代理操作。")),
    }
}

pub(crate) fn stop(db: &Connection, id: &str) -> Result<()> {
    let id = identifier(id)?;
    let found = db.execute(
        "UPDATE chat_subagents SET status='stopping'
         WHERE id=?1 AND status IN ('running','stopping') AND EXISTS(
            SELECT 1 FROM jobs WHERE id=chat_subagents.job AND status='running' AND touched>?2)",
        params![id, now() - ONLINE_FOR],
    )?;
    if found == 0 {
        return Err(Problem::conflict("此子代理已经结束。"));
    }
    Ok(())
}

pub(crate) fn recent(
    db: &Connection,
    conversation: &str,
    only: Option<&str>,
) -> Result<Vec<Value>> {
    let conversation = identifier(conversation)?;
    let mut select = db.prepare_cached(
        "SELECT a.id,a.title,a.status,a.result,a.lease_hash,j.status,j.lease,
                coalesce(j.touched,0)>?2
         FROM jobs j JOIN chat_subagents a ON a.job=j.id
         WHERE j.conversation=?1 AND (?3 IS NULL OR a.job=?3)
         ORDER BY a.created DESC,a.id DESC LIMIT 24",
    )?;
    let records = select.query_map(params![conversation, now() - ONLINE_FOR, only], |row| {
        let status: String = row.get(2)?;
        let job_status: String = row.get(5)?;
        let job_lease: Option<String> = row.get(6)?;
        let lease: Vec<u8> = row.get(4)?;
        let online: bool = row.get(7)?;
        let active = job_status == "running"
            && online
            && job_lease.is_some_and(|value| auth::hash(value.as_bytes()).as_slice() == lease);
        let status = if matches!(status.as_str(), "running" | "stopping") && !active {
            if job_status == "stopped" {
                "stopped"
            } else {
                "interrupted"
            }
        } else {
            status.as_str()
        };
        Ok(
            json!({"id":row.get::<_,String>(0)?,"title":row.get::<_,String>(1)?,
            "status":status,"result":row.get::<_,String>(3)?}),
        )
    })?;
    Ok(records.collect::<rusqlite::Result<_>>()?)
}
