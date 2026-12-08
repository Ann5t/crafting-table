use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    discovery::public_https_url,
    error::{Problem, Result},
    references, search,
    storage::{now, select, write_transaction},
    validate::{bounded, identifier},
};

use super::evidence_key;

const DELAY: f64 = 45.0 * 60.0;
const MAX_AGE: f64 = 12.0 * 3600.0;
const DAY: f64 = 86_400.0;
const DAILY_LIMIT: u32 = 8;

pub(crate) fn cancel(db: &Connection, conversation: &str) -> Result<()> {
    db.execute(
        "UPDATE jobs SET status='error',prompt='' WHERE conversation=?1 AND kind='followup'
         AND status IN ('queued','running')",
        [conversation],
    )?;
    Ok(())
}

#[derive(serde::Serialize)]
pub(crate) struct Check {
    conversation: String,
    title: String,
    project: Option<String>,
    status: &'static str,
    next_check: Option<f64>,
}

pub(crate) fn checks(db: &Connection, clock: f64, online_for: f64) -> Result<Vec<Check>> {
    select(
        db,
        "WITH visible AS (
             SELECT j.conversation,j.created,substr(source.prompt,1,120) AS title,
                    source.project,j.status,j.not_before,j.touched
             FROM jobs j JOIN jobs source ON source.id=j.followup_from
             WHERE j.kind='followup' AND j.status IN ('queued','running') AND j.not_before>?1
             UNION ALL
             SELECT p.conversation,p.created,substr(source.prompt,1,120),source.project,'paused',NULL,NULL
             FROM assistant_pauses p JOIN jobs source ON source.id=(
                 SELECT j.id FROM jobs j WHERE j.conversation=p.conversation AND j.kind='chat'
                 ORDER BY j.created DESC,j.id DESC LIMIT 1)
         )
         SELECT v.conversation,v.title,CASE WHEN p.id IS NULL THEN v.project ELSE p.project END,
                v.status,v.not_before,v.touched
         FROM visible v LEFT JOIN conversation_projects p ON p.id=v.conversation
         WHERE NOT EXISTS (SELECT 1 FROM conversation_archives WHERE id=v.conversation)
         ORDER BY (v.status='paused'),v.not_before,v.created DESC,v.conversation LIMIT 100",
        &[&(clock - MAX_AGE)],
        |row| {
            let status: String = row.get(3)?;
            let due: Option<f64> = row.get(4)?;
            let touched: Option<f64> = row.get(5)?;
            let status = match status.as_str() {
                "paused" => "paused",
                "running" if touched.is_some_and(|time| time > clock - online_for) => "checking",
                _ if due.is_some_and(|time| time > clock) => "scheduled",
                _ => "waiting",
            };
            Ok(Check {
                conversation: row.get(0)?,
                title: row.get(1)?,
                project: row.get(2)?,
                status,
                next_check: due.filter(|_| status == "scheduled"),
            })
        },
    )
}

pub(crate) fn set_paused(db: &mut Connection, conversation: &str, body: &Value) -> Result<Value> {
    let id = identifier(conversation)?;
    let paused = body["paused"]
        .as_bool()
        .ok_or_else(|| Problem::bad("请选择暂停或恢复跟进。"))?;
    let tx = write_transaction(db)?;
    if search::conversation_project(&tx, &id)?.is_none() {
        return Err(Problem::missing("未找到可跟进的对话。"));
    }
    let clock = now();
    if paused {
        tx.execute(
            "INSERT OR IGNORE INTO assistant_pauses(conversation,created) VALUES(?1,?2)",
            params![id, clock],
        )?;
        cancel(&tx, &id)?;
    } else if tx.execute("DELETE FROM assistant_pauses WHERE conversation=?1", [&id])? != 0 {
        let latest = tx
            .query_row(
                "SELECT id FROM jobs WHERE conversation=?1 AND kind='chat' AND status='done' AND created>?2
                 ORDER BY created DESC,id DESC LIMIT 1",
                params![id, clock - MAX_AGE],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(latest) = latest {
            schedule(&tx, &latest, clock)?;
        }
    }
    tx.commit()?;
    Ok(json!({"id":id,"paused":paused}))
}

fn could_change(prompt: &str, answer: &str) -> bool {
    let latest = prompt.to_ascii_lowercase();
    let substantive = latest.chars().count() >= 8;
    if [
        "不用跟进",
        "不用再跟进",
        "不用再查",
        "别再跟进",
        "已经买了",
        "已经下单",
        "买到了",
        "已买",
        "已解决",
        "不买了",
        "i bought it",
        "already bought",
        "no need to follow",
        "don't follow up",
    ]
    .iter()
    .any(|end| latest.contains(end))
    {
        return false;
    }
    let answer = answer.to_ascii_lowercase();
    [
        "什么时候",
        "还没",
        "有没有",
        "接下来",
        "截止",
        "开放",
        "公布",
        "哪家",
        "发布",
        "库存",
        "现货",
        "价格",
        "活动",
        "优惠",
        "报价",
        "报名",
        "等待",
        "后续",
        "上市",
        "预算",
        "划算",
        "查到",
        "有变化",
        "price",
        "discount",
        "in stock",
        "availability",
        "deadline",
        "announcement",
        "waiting for",
        "release date",
        "not yet confirmed",
    ]
    .iter()
    .any(|cue| latest.contains(cue) || (substantive && answer.contains(cue)))
}

pub(crate) fn schedule(db: &Connection, job: &str, clock: f64) -> Result<()> {
    let origin = db
        .query_row(
            "SELECT j.conversation,j.provider,j.model,substr(j.prompt,1,1600),substr(j.message,1,2600)
             FROM jobs j WHERE j.id=?1 AND j.kind='chat' AND j.status='done'
               AND NOT EXISTS (
                 SELECT 1 FROM conversation_archives WHERE id=j.conversation)
               AND NOT EXISTS (
                 SELECT 1 FROM assistant_pauses WHERE conversation=j.conversation)
               AND NOT EXISTS (
                 SELECT 1 FROM jobs n WHERE n.kind='chat' AND n.conversation=j.conversation
                 AND (n.created,n.id)>(j.created,j.id))",
            [job],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((conversation, provider, model, prompt, answer)) = origin else {
        return Ok(());
    };
    if !matches!(provider.as_str(), "deepseek" | "minimax" | "codex")
        || !could_change(&prompt, &answer)
    {
        return Ok(());
    }
    let mut turns = select(
        db,
        "SELECT substr(prompt,1,1600),substr(message,1,2600) FROM jobs
         WHERE conversation=?1 AND status='done'
           AND (kind='chat' OR (kind='dot' AND followup_from IS NOT NULL))
         ORDER BY created DESC,id DESC LIMIT 4",
        &[&conversation],
        |row| Ok(json!({"user":row.get::<_, String>(0)?,"answer":row.get::<_, String>(1)?})),
    )?;
    turns.reverse();
    db.execute(
        "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,
                          followup_from,not_before)
         VALUES(?1,'automatic-followup',?2,?3,?4,'followup','center',?5,?6,'[]',?7,?8)",
        params![
            Uuid::new_v4().to_string(),
            conversation,
            clock,
            json!({"recent_turns":turns}).to_string(),
            provider,
            model,
            job,
            clock + DELAY
        ],
    )?;
    Ok(())
}

pub(crate) fn next_due(
    db: &Connection,
    caps: &str,
    clock: f64,
    stale_before: f64,
) -> Result<Option<String>> {
    let used: u32 = db.query_row(
        "SELECT count(*) FROM jobs WHERE followup_from IS NOT NULL AND touched>?1",
        [clock - DAY],
        |row| row.get(0),
    )?;
    if used >= DAILY_LIMIT {
        return Ok(None);
    }
    db.execute(
        "UPDATE jobs SET status='error',prompt='' WHERE target='center' AND kind='followup'
            AND status='queued' AND not_before<=?1",
        [clock - MAX_AGE],
    )?;
    let interrupted = db
        .query_row(
            "SELECT id FROM jobs WHERE kind='followup' AND target='center' AND status='running'
           AND touched<=?1 AND provider IN (SELECT value FROM json_each(?2))
         ORDER BY touched,id LIMIT 1",
            params![stale_before, caps],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(id) = interrupted {
        db.execute(
            "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,
                              followup_from,not_before)
             SELECT ?2,fingerprint,conversation,created,prompt,kind,target,provider,model,context,
                    followup_from,not_before FROM jobs j WHERE j.id=?1 AND j.not_before>?3
             AND NOT EXISTS(SELECT 1 FROM jobs n WHERE n.followup_from=j.followup_from AND n.id<>j.id)",
            params![id, Uuid::new_v4().to_string(), clock - MAX_AGE],
        )?;
        db.execute("UPDATE jobs SET status='error',prompt='' WHERE id=?1", [id])?;
    }
    Ok(db
        .query_row(
            "SELECT id FROM jobs WHERE target='center' AND kind='followup' AND status='queued'
           AND not_before<=?1 AND not_before>?2 AND provider IN (SELECT value FROM json_each(?3))
         ORDER BY not_before,created,id LIMIT 1",
            params![clock, clock - MAX_AGE, caps],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn context_for_codex(db: &Connection, conversation: &str) -> Result<Option<String>> {
    let update = db.query_row(
        "SELECT id,message FROM jobs WHERE conversation=?1 AND kind='dot' AND followup_from IS NOT NULL
         AND created>coalesce((SELECT max(touched) FROM jobs
            WHERE conversation=?1 AND kind='chat' AND status='done'),0)
         ORDER BY created DESC,id DESC LIMIT 1",
        [conversation],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ).optional()?;
    let Some((id, mut note)) = update else {
        return Ok(None);
    };
    references::append_prompt(&mut note, &references::for_job(db, &id)?);
    Ok(Some(note))
}

#[derive(serde::Deserialize)]
struct Finding {
    answer: String,
    title: String,
    url: String,
    quote: String,
}

fn finding(value: &Value) -> Option<Finding> {
    let url = bounded(&value["url"], 2048, false).ok()?;
    let url = public_https_url(url).ok()?;
    let mut result: Finding = serde_json::from_value(value.clone()).ok()?;
    result.url = url.into();
    result.answer = bounded(&value["answer"], 480, false).ok()?.to_owned();
    result.title = bounded(&value["title"], 200, false).ok()?.to_owned();
    result.quote = bounded(&value["quote"], 320, false).ok()?.to_owned();
    if result.quote.chars().count() < 8 {
        return None;
    }
    Some(result)
}

pub(crate) fn finish(db: &Connection, id: &str, body: &Value, clock: f64) -> Result<()> {
    let active = db
        .query_row(
            "SELECT j.conversation FROM jobs j JOIN jobs s ON s.id=j.followup_from
             WHERE j.id=?1 AND j.not_before>?2
               AND NOT EXISTS (SELECT 1 FROM conversation_archives WHERE id=j.conversation)
               AND NOT EXISTS (SELECT 1 FROM assistant_pauses WHERE conversation=j.conversation)
               AND NOT EXISTS (
                 SELECT 1 FROM jobs n WHERE n.kind='chat' AND n.conversation=j.conversation
                 AND (n.created,n.id)>(s.created,s.id))",
            params![id, clock - MAX_AGE],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let (Some(conversation), Some(finding)) = (active, finding(&body["followup"])) {
        let project = search::conversation_project(db, &conversation)?.flatten();
        let changed = db.execute(
            "INSERT OR IGNORE INTO dot_updates(job,project,question,evidence_key) VALUES(?1,?2,?3,?4)",
            params![id, project.as_deref().unwrap_or_default(), conversation, evidence_key(&finding.quote)],
        )?;
        if changed != 0 {
            db.execute(
                "UPDATE jobs SET kind='dot',created=?2,touched=?2,project=?3,
                 prompt='',message=?4,status='done' WHERE id=?1",
                params![id, clock, project, finding.answer],
            )?;
            references::capture_web(db, id, &finding.title, &finding.url, &finding.quote)?;
            return Ok(());
        }
    }
    db.execute(
        "UPDATE jobs SET status='error',touched=?2,prompt='' WHERE id=?1",
        params![id, clock],
    )?;
    Ok(())
}
