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
            "已经下单",
            "已用上券",
            "买到了",
            "已买",
            "已解决",
            "不买了",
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

pub(crate) fn schedule(db: &Connection, job: &str, clock: f64) -> Result<()> {
    let origin = db
        .query_row(
            "SELECT j.conversation,j.provider,j.model,substr(j.prompt,1,1600)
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
                ))
            },
        )
        .optional()?;
    let Some((conversation, provider, model, prompt)) = origin else {
        return Ok(());
    };
    let current = signal(&prompt);
    if current == Signal::None || !matches!(provider.as_str(), "deepseek" | "minimax" | "codex") {
        return Ok(());
    }
    let turns = select(
        db,
        "SELECT substr(prompt,1,1600),substr(message,1,2600) FROM jobs
         WHERE conversation=?1 AND status='done' AND (id=?3 OR created>?2)
           AND (kind='chat' OR (kind='dot' AND followup_from IS NOT NULL))
         ORDER BY created DESC,id DESC LIMIT 4",
        &[&conversation, &(clock - MAX_AGE), &job],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    if current == Signal::Continue
        && !continues_review(
            turns
                .iter()
                .map(|(user, _)| user.as_str())
                .filter(|user| !user.trim().is_empty())
                .skip(1),
        )
    {
        return Ok(());
    }
    let turns: Vec<_> = turns
        .into_iter()
        .rev()
        .map(|(user, answer)| json!({"user":user,"answer":answer}))
        .collect();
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

#[cfg(test)]
mod tests {
    use super::{Signal, continues_review, signal};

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
            ("帮我跟进这件事，有消息告诉我。", true),
            ("Please keep me posted about this.", true),
            ("把以下文案译成英文：库存、价格和优惠以订单为准。", false),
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
