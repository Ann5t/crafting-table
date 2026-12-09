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
const TRACK_FOR: f64 = 4.0 * DAY;
const MAX_RECHECKS: u8 = 3;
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
             WHERE j.kind='followup' AND j.status IN ('queued','running') AND source.created>?1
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
        &[&(clock - TRACK_FOR)],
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
                params![id, clock - TRACK_FOR],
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    None,
    Continue,
    Review,
}

fn contains_any(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| text.contains(phrase))
}

fn starts_with_any(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| text.starts_with(phrase))
}

fn signal(prompt: &str) -> Signal {
    let prompt = prompt.trim().to_ascii_lowercase();
    if contains_any(
        &prompt,
        &[
            "不用跟进",
            "不用再跟进",
            "不用再查",
            "别再跟进",
            "已经买了",
            "买好了",
            "已经下单",
            "已用上券",
            "买到了",
            "已买",
            "已解决",
            "决定不买了",
            "确定不买了",
            "这事已经定了",
            "不用盯了",
            "i bought it",
            "already bought",
            "no need to follow",
            "don't follow up",
        ],
    ) {
        return Signal::None;
    }

    let instruction = prompt
        .split(['：', ':', '“', '「'])
        .next()
        .unwrap_or_default();
    let instruction = ["请", "帮我", "please "]
        .into_iter()
        .fold(instruction, |text, prefix| {
            text.strip_prefix(prefix).unwrap_or(text).trim_start()
        });
    if starts_with_any(
        instruction,
        &[
            "翻译",
            "润色",
            "改写",
            "校对",
            "写一",
            "写点",
            "写个",
            "直接写",
            "生成一",
            "编一",
            "编个",
            "假设这是",
            "translate ",
            "rewrite ",
            "proofread ",
            "write a ",
            "draft a ",
        ],
    ) || (instruction.starts_with('把')
        && contains_any(
            instruction,
            &["译成", "译为", "翻译", "润色", "改写", "校对"],
        ))
    {
        return Signal::None;
    }
    if starts_with_any(
        instruction,
        &[
            "跟进",
            "留意",
            "有变化告诉我",
            "有更新提醒我",
            "有消息告诉我",
            "到时提醒我",
            "到时候提醒我",
            "follow up",
            "keep me posted",
            "let me know when",
        ],
    ) {
        return Signal::Review;
    }

    // This gate only limits background model calls. The worker decides whether the user's
    // pending choice is real, still open and can benefit from verifiable public information.
    let awaiting = contains_any(
        &prompt,
        &[
            "我先等",
            "我再等",
            "那我等",
            "先不买",
            "再等等",
            "等等再",
            "再观望",
            "再拍板",
            "再决定",
            "才决定",
            "等确定",
            "等门店",
            "等通知",
            "等结果",
            "等消息",
            "等报价",
            "等他们回",
            "要等",
            "还拿不准",
            "还在比较",
            "还在考虑",
            "还在观望",
            "我在纠结",
            "我想等",
            "打算等",
            "先不定",
            "waiting for",
            "still deciding",
            "hold off",
            "i'll wait",
            "wait and see",
        ],
    );
    let uncertain = contains_any(
        &prompt,
        &[
            "什么时候",
            "啥时候",
            "何时",
            "哪家",
            "哪里",
            "有没有",
            "是否",
            "多少",
            "还剩",
            "能不能",
            "可不可以",
            "用得上吗",
            "还会变",
            "还会有变化",
            "出了吗",
            "有没有新消息",
            "会不会",
            "有吗",
            "了吗",
            "还没",
            "还在",
            "还未",
            "尚未",
            "待定",
            "待确认",
            "确认一下",
            "想确认",
            "请确认",
            "才知道",
            "才有准话",
            "没个准",
            "not yet confirmed",
            "is it still",
            "will the ",
            "will it ",
            "when does ",
            "when will ",
            "does the ",
            "is there ",
            "how much ",
            "can i use ",
        ],
    );
    let public_change = contains_any(
        &prompt,
        &[
            "价格",
            "优惠",
            "报价",
            "折扣",
            "用券",
            "领券",
            "补贴",
            "库存",
            "现货",
            "到货",
            "开售",
            "上市",
            "发布",
            "公布",
            "公告",
            "官方确认",
            "补丁",
            "准信",
            "档期",
            "报名",
            "名额",
            "截止",
            "开放",
            "到期",
            "price",
            "discount",
            "coupon",
            "in stock",
            "availability",
            "deadline",
            "announc",
            "release date",
            "patch release",
        ],
    );
    let later = contains_any(
        &prompt,
        &[
            "今天晚",
            "晚一点",
            "晚点",
            "傍晚",
            "明天",
            "后天",
            "这两天",
            "过几天",
            "过两天",
            "下周",
            "周末",
            "过段时间",
            "这几天",
            "月底",
            "later this week",
            "到时候",
            "到时再",
            "才知道",
            "才有准话",
            "tomorrow",
            "next week",
            "later today",
            "next month",
        ],
    );

    if public_change && (uncertain || awaiting) || later && awaiting {
        return Signal::Review;
    }

    let ack = prompt.trim_end_matches(['。', '！', '!', '，', ',', '.', '～', '~']);
    if awaiting
        || later && uncertain
        || uncertain
            && starts_with_any(
                &prompt,
                &["那", "这事", "这个", "它", "他们", "then ", "will it "],
            )
        || matches!(
            ack,
            "嗯" | "好"
                | "好的"
                | "行"
                | "行吧"
                | "明白了"
                | "知道了"
                | "谢谢"
                | "ok"
                | "okay"
                | "thanks"
        )
    {
        Signal::Continue
    } else {
        Signal::None
    }
}

fn continues_review<'a>(prompts_newest_first: impl Iterator<Item = &'a str>) -> bool {
    prompts_newest_first
        .map(signal)
        .find(|signal| *signal != Signal::Continue)
        == Some(Signal::Review)
}

#[derive(serde::Serialize)]
struct PreviousUpdate {
    answer: String,
    quote: String,
}

fn previous_updates(db: &Connection, conversation: &str) -> Result<Vec<PreviousUpdate>> {
    select(
        db,
        "SELECT j.message,coalesce(json_extract(r.snapshot,'$.excerpt'),'')
         FROM jobs j JOIN dot_updates u ON u.job=j.id
         LEFT JOIN job_references r ON r.job=j.id AND r.position=0
         WHERE j.conversation=?1 AND j.followup_from IS NOT NULL
         ORDER BY u.seq DESC LIMIT 8",
        &[&conversation],
        |row| {
            Ok(PreviousUpdate {
                answer: row.get(0)?,
                quote: row.get(1)?,
            })
        },
    )
}

pub(crate) fn schedule(db: &Connection, job: &str, clock: f64) -> Result<()> {
    let origin = db
        .query_row(
            "SELECT j.conversation,j.provider,j.model,substr(j.prompt,1,1600),j.created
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
                    row.get::<_, f64>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((conversation, provider, model, prompt, created)) = origin else {
        return Ok(());
    };
    let current = signal(&prompt);
    if current == Signal::None || !matches!(provider.as_str(), "deepseek" | "minimax" | "codex") {
        return Ok(());
    }
    let turns = select(
        db,
        "SELECT substr(prompt,1,1600),substr(message,1,2600),strftime('%Y-%m-%dT%H:%M:%SZ',created,'unixepoch')
         FROM jobs WHERE conversation=?1 AND status='done' AND (id=?3 OR created>?2)
           AND (kind='chat' OR (kind='dot' AND followup_from IS NOT NULL))
         ORDER BY created DESC,id DESC LIMIT 4",
        &[&conversation, &(created - MAX_AGE), &job],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?)),
    )?;
    if current == Signal::Continue
        && !continues_review(
            turns
                .iter()
                .map(|(user, _, _)| user.as_str())
                .filter(|user| !user.trim().is_empty())
                .skip(1),
        )
    {
        return Ok(());
    }
    let turns: Vec<_> = turns
        .into_iter()
        .rev()
        .map(|(user, answer, sent)| json!({"user":user,"answer":answer,"sent_utc":sent}))
        .collect();
    let delivered = previous_updates(db, &conversation)?;
    db.execute(
        "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,
                          followup_from,not_before)
         SELECT ?1,'automatic-followup',?2,?3,?4,'followup','center',?5,?6,'[]',?7,?8
         WHERE NOT EXISTS(SELECT 1 FROM jobs WHERE kind='followup' AND conversation=?2
                          AND status IN ('queued','running'))",
        params![
            Uuid::new_v4().to_string(),
            conversation,
            clock,
            json!({"recent_turns":turns,"previous_updates":delivered}).to_string(),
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
    let oldest = clock - TRACK_FOR;
    db.execute(
        "UPDATE jobs SET status='error',prompt='' WHERE target='center' AND kind='followup'
            AND status='queued' AND followup_from IN (SELECT id FROM jobs WHERE created<=?1)",
        [oldest],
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
                              followup_from,not_before,followup_round)
             SELECT ?2,j.fingerprint,j.conversation,j.created,j.prompt,j.kind,j.target,j.provider,j.model,
                    j.context,j.followup_from,j.not_before,j.followup_round
             FROM jobs j JOIN jobs source ON source.id=j.followup_from WHERE j.id=?1 AND source.created>?3
             AND NOT EXISTS(SELECT 1 FROM jobs n WHERE n.followup_from=j.followup_from AND n.id<>j.id
                            AND n.followup_round=j.followup_round AND n.touched IS NOT NULL)",
            params![id, Uuid::new_v4().to_string(), oldest],
        )?;
        db.execute("UPDATE jobs SET status='error',prompt='' WHERE id=?1", [id])?;
    }
    Ok(db
        .query_row(
            "SELECT j.id FROM jobs j JOIN jobs source ON source.id=j.followup_from
             WHERE j.target='center' AND j.kind='followup' AND j.status='queued'
               AND j.not_before<=?1 AND source.created>?2 AND j.provider IN (SELECT value FROM json_each(?3))
             ORDER BY j.not_before,j.created,j.id LIMIT 1",
            params![clock, oldest, caps],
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
    fact: Option<String>,
    #[serde(default)]
    keep_open: bool,
}

fn finding(value: &Value) -> Option<Finding> {
    let url = bounded(&value["url"], 2048, false).ok()?;
    let url = public_https_url(url).ok()?;
    let mut result: Finding = serde_json::from_value(value.clone()).ok()?;
    result.url = url.into();
    result.answer = bounded(&value["answer"], 480, false).ok()?.to_owned();
    result.title = bounded(&value["title"], 200, false).ok()?.to_owned();
    result.quote = bounded(&value["quote"], references::MAX_EXCERPT, false)
        .ok()?
        .to_owned();
    result.fact = bounded(&value["fact"], 200, false)
        .ok()
        .filter(|fact| fact.chars().filter(|ch| ch.is_alphanumeric()).count() >= 4)
        .map(str::to_owned);
    if result.quote.chars().count() < 8 {
        return None;
    }
    Some(result)
}

fn publish(
    db: &Connection,
    id: &str,
    conversation: &str,
    finding: &Finding,
    clock: f64,
) -> Result<bool> {
    let fact = finding
        .fact
        .as_deref()
        .map(evidence_key)
        .unwrap_or_default();
    let quote = evidence_key(&finding.quote);
    let duplicate: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM dot_updates u JOIN jobs j ON j.id=u.job
         WHERE u.question=?1 AND j.conversation=?1 AND j.followup_from IS NOT NULL
         AND (u.evidence_key=?2 OR (?3<>'' AND j.followup_fact_key=?3)))",
        params![conversation, quote, fact],
        |row| row.get(0),
    )?;
    let answer = evidence_key(&finding.answer);
    if duplicate
        || previous_updates(db, conversation)?
            .iter()
            .any(|prior| evidence_key(&prior.answer) == answer)
    {
        return Ok(false);
    }

    let project = search::conversation_project(db, conversation)?.flatten();
    if db.execute(
        "INSERT OR IGNORE INTO dot_updates(job,project,question,evidence_key) VALUES(?1,?2,?3,?4)",
        params![
            id,
            project.as_deref().unwrap_or_default(),
            conversation,
            quote
        ],
    )? == 0
    {
        return Ok(false);
    }
    db.execute(
        "UPDATE jobs SET kind='dot',created=?2,touched=?2,project=?3,prompt='',message=?4,
         status='done',followup_fact_key=?5 WHERE id=?1",
        params![id, clock, project, finding.answer, fact],
    )?;
    references::capture_web(db, id, &finding.title, &finding.url, &finding.quote)?;
    Ok(true)
}

fn recheck(db: &Connection, id: &str, clock: f64, prompt: Option<&str>) -> Result<()> {
    let due = clock + DAY;
    db.execute(
        "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,
                          followup_from,not_before,followup_round)
         SELECT ?2,j.fingerprint,j.conversation,?3,coalesce(?7,j.prompt),'followup',j.target,j.provider,j.model,j.context,
                j.followup_from,?4,j.followup_round+1
         FROM jobs j JOIN jobs source ON source.id=j.followup_from
         WHERE j.id=?1 AND j.followup_round<?5 AND source.created>?6",
        params![id, Uuid::new_v4().to_string(), clock, due, MAX_RECHECKS, due - TRACK_FOR, prompt],
    )?;
    Ok(())
}

pub(crate) fn finish(db: &Connection, id: &str, body: &Value, clock: f64) -> Result<()> {
    let active = db
        .query_row(
            "SELECT j.conversation,j.prompt FROM jobs j JOIN jobs s ON s.id=j.followup_from
             WHERE j.id=?1 AND j.kind='followup' AND j.status='running' AND s.created>?2
               AND NOT EXISTS (SELECT 1 FROM conversation_archives WHERE id=j.conversation)
               AND NOT EXISTS (SELECT 1 FROM assistant_pauses WHERE conversation=j.conversation)
               AND NOT EXISTS (
                 SELECT 1 FROM jobs n WHERE n.kind='chat' AND n.conversation=j.conversation
                 AND (n.created,n.id)>(s.created,s.id))",
            params![id, clock - TRACK_FOR],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    let review = &body["followup"];
    let mut checked = false;
    if let Some((conversation, prompt)) = active {
        if let Some(finding) = finding(review) {
            if publish(db, id, &conversation, &finding, clock)? {
                if finding.keep_open
                    && let Ok(Value::Object(mut snapshot)) = serde_json::from_str(&prompt)
                {
                    snapshot.insert(
                        "previous_updates".into(),
                        json!(previous_updates(db, &conversation)?),
                    );
                    recheck(db, id, clock, Some(&Value::Object(snapshot).to_string()))?;
                }
                return Ok(());
            }
            checked = true;
        } else if review.as_object().is_some_and(|value| value.len() == 1)
            && review["pending"] == true
        {
            checked = true;
        }
        if checked {
            recheck(db, id, clock, None)?;
        }
    }
    db.execute(
        "UPDATE jobs SET status=?3,touched=?2,prompt='' WHERE id=?1 AND kind='followup' AND status='running'",
        params![id, clock, if checked { "done" } else { "error" }],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Store;

    fn answered(db: &Connection, conversation: &str, prompt: &str, clock: f64) -> String {
        let id = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,status)
             VALUES(?1,?1,?2,?3,?4,'chat','center','deepseek','fixture','[]','done')",
            params![id, conversation, clock, prompt],
        )
        .unwrap();
        cancel(db, conversation).unwrap();
        schedule(db, &id, clock).unwrap();
        id
    }

    fn claim_due(db: &Connection, clock: f64) -> String {
        let id = next_due(db, r#"["deepseek"]"#, clock, clock - 30.0)
            .unwrap()
            .expect("a follow-up should be due");
        db.execute(
            "UPDATE jobs SET status='running',touched=?2 WHERE id=?1",
            params![id, clock],
        )
        .unwrap();
        id
    }

    #[test]
    fn recheck_survives_restart_and_ignores_mirrors_and_closed_topics() {
        let folder = tempfile::tempdir().unwrap();
        let mut db = Store::open(folder.path()).unwrap().connect().unwrap();
        let conversation = Uuid::new_v4().to_string();
        let clock = now();
        let conversation_origin = answered(
            &db,
            &conversation,
            "门店说这两天公布新价格，我先等报价再决定。",
            clock,
        );
        let first_at = clock + DELAY;
        let first = claim_due(&db, first_at);
        finish(&db, &first, &json!({"followup":{"pending":true}}), first_at).unwrap();
        assert!(json!(super::super::assistant::status(&db).unwrap())["unread"].is_null());
        assert!(
            next_due(&db, r#"["deepseek"]"#, first_at + 60.0, first_at)
                .unwrap()
                .is_none()
        );

        drop(db);
        db = Store::open(folder.path()).unwrap().connect().unwrap();
        let second_at = first_at + DAY;
        let second = claim_due(&db, second_at);
        let fresh = json!({"followup":{
            "answer":"店方公布北门店周五起每部减 500 元，符合条件时可以用券。",
            "title":"门店直发公告","url":"https://example.org/new-notice",
            "quote":"北门店周五起标准版用券每部减 500 元。","fact":"北门店 周五起 标准版优惠券 每部减 500 元",
            "keep_open":true
        }});
        finish(&db, &second, &fresh, second_at).unwrap();
        finish(&db, &second, &fresh, second_at + 1.0).unwrap();
        let status = json!(super::super::assistant::status(&db).unwrap());
        assert_eq!(status["unread"], second);
        assert_eq!(status["unread_conversation"], conversation);
        let refs = json!(references::for_job(&db, &second).unwrap());
        assert_eq!(refs[0]["url"], "https://example.org/new-notice");
        let pending: (String, String) = db.query_row(
            "SELECT kind,prompt FROM jobs WHERE followup_from=?1 AND status='queued' AND followup_round=2",
            [&conversation_origin], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(pending.0, "followup");
        let pending: Value = serde_json::from_str(&pending.1).unwrap();
        assert!(
            pending["recent_turns"][0]["sent_utc"]
                .as_str()
                .unwrap()
                .ends_with('Z')
        );
        assert_eq!(
            pending["previous_updates"][0]["answer"],
            fresh["followup"]["answer"]
        );

        let new_turn = second_at + 2.0;
        answered(
            &db,
            &conversation,
            "北门店这档价格什么时候截止？我想等截止时间确定再决定。",
            new_turn,
        );
        let mirror_at = new_turn + DELAY;
        let mirror = claim_due(&db, mirror_at);
        let prompt: String = db
            .query_row("SELECT prompt FROM jobs WHERE id=?1", [&mirror], |row| {
                row.get(0)
            })
            .unwrap();
        let prompt: Value = serde_json::from_str(&prompt).unwrap();
        assert_eq!(
            prompt["previous_updates"][0]["answer"],
            fresh["followup"]["answer"]
        );
        let mirror_report = json!({"followup":{
            "answer":"另一家媒体也说周五有五百元减免。",
            "title":"媒体转述","url":"https://example.net/reprint",
            "quote":"到周五北门门店的标准版就少付五百元。","fact":"北门店，周五起，标准版优惠券每部减500元"
        }});
        finish(&db, &mirror, &mirror_report, mirror_at).unwrap();
        assert_eq!(
            json!(super::super::assistant::status(&db).unwrap())["unread"],
            second
        );

        let late_at = mirror_at + DAY;
        let late = claim_due(&db, late_at);
        cancel(&db, &conversation).unwrap();
        answered(
            &db,
            &conversation,
            "我已经买了，不用再跟进。",
            late_at + 1.0,
        );
        finish(&db, &late, &fresh, late_at + 2.0).unwrap();
        assert!(
            next_due(&db, r#"["deepseek"]"#, late_at + DELAY + 2.0, late_at)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM dot_updates", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn keeps_a_verified_quote_up_to_the_reference_limit() {
        let quote = "支持该更新的公开原文。".repeat(33);
        assert!(quote.chars().count() > 320);
        let mut source = json!({
            "answer": "补丁已发布。",
            "title": "发布说明",
            "url": "https://releases.example.org/patch",
            "quote": quote,
        });
        assert_eq!(finding(&source).unwrap().quote, quote);
        source["quote"] = json!("原".repeat(references::MAX_EXCERPT + 1));
        assert!(finding(&source).is_none());
    }

    #[test]
    fn schedules_unresolved_changes_instead_of_static_requests() {
        for (prompt, expected) in [
            (
                "我还在比较两台样机的价格，晚点等门店给准信再决定。你觉得先等等好吗？",
                true,
            ),
            (
                "两台样机我都相中了，店员说傍晚才给我个准信，我拿到纸条再拍板。你说我现在怎么安排？",
                true,
            ),
            ("门店说明天才知道能不能用券，我先等等。", true),
            ("这款标准版价格还在考虑，我要等到有优惠再入手。", true),
            ("那边说后天才有准话，我先等他们回我再决定。", true),
            (
                "The amount could move by tomorrow, so I'll wait and see.",
                true,
            ),
            (
                "Will the Northgate shop accept the Winter Phone coupon?",
                true,
            ),
            ("这次活动什么时候公布报名价格？", true),
            ("这本书的翻译版什么时候上市？", true),
            ("等官方确认影响范围后再决定要不要升级，我先等等。", true),
            ("我先等等，等补丁修好类型推断问题再切工具链。", true),
            (
                "We will hold off until the patch release fixes type inference.",
                true,
            ),
            ("帮我跟进这件事，有消息告诉我。", true),
            ("Please keep me posted about this.", true),
            ("把以下文案译成英文：库存、价格和优惠以订单为准。", false),
            ("翻译：我先等等，等官方确认补丁修复后再决定。", false),
            ("请直接写一段描写荷花等待开放的文字。", false),
            ("写一个店员说「报价还没出来？」的场景。", false),
            ("帮我用优惠两个字编一句押韵的话可以吗？", false),
            ("I already bought it, no need to follow the price.", false),
            ("我已经买到了，不用再查优惠。", false),
        ] {
            assert_eq!(signal(prompt) == Signal::Review, expected, "{prompt}");
        }
    }

    #[test]
    fn tentative_short_replies_carry_only_a_recent_relevant_user_decision() {
        let open = "门店说明天才知道能不能用券，我先等等。";
        let waiting = "那我再等等。";
        let closure = "我已经买了。";
        let other = "请翻译这句话：有优惠再买。";
        assert_eq!(signal(waiting), Signal::Continue);
        assert_eq!(signal("好的。"), Signal::Continue);
        assert!(continues_review([waiting, open].into_iter()));
        assert!(!continues_review([waiting, closure, open].into_iter()));
        assert!(!continues_review([other, open].into_iter()));
        assert!(!continues_review([waiting, "你好"].into_iter()));
    }
}
