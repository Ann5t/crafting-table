use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) mod assistant;
mod evidence;
pub(crate) mod followup;

use crate::{
    error::{Problem, Result},
    library,
    storage::{now, select, write_transaction},
    validate::{bounded, identifier},
};

#[derive(Serialize)]
pub(crate) struct Watch {
    id: String,
    project: String,
    phrase: String,
}

pub(crate) fn watches(db: &Connection) -> Result<Vec<Watch>> {
    select(
        db,
        "SELECT id,project,phrase FROM project_watches ORDER BY created,id",
        &[],
        |row| {
            Ok(Watch {
                id: row.get(0)?,
                project: row.get(1)?,
                phrase: row.get(2)?,
            })
        },
    )
}

pub(crate) fn create_watch(db: &mut Connection, project: &str, body: &Value) -> Result<Value> {
    let project = identifier(project)?;
    let phrase = bounded(&body["phrase"], 200, false)?;
    let tx = write_transaction(db)?;
    library::project_info(&tx, &project)?;
    tx.execute(
        "INSERT INTO project_watches(id,project,phrase,created) VALUES (?1,?2,?3,?4)
        ON CONFLICT(project,phrase) DO NOTHING",
        params![Uuid::new_v4().to_string(), project, phrase, now()],
    )?;
    let id: String = tx.query_row(
        "SELECT id FROM project_watches WHERE project=?1 AND phrase=?2",
        params![project, phrase],
        |row| row.get(0),
    )?;
    tx.commit()?;
    Ok(json!({"id":id,"project":project,"phrase":phrase}))
}

#[derive(Serialize)]
pub(crate) struct Notice {
    id: String,
    project: String,
    phrase: String,
    material: String,
    name: String,
    sha: String,
    excerpt: String,
    archived: bool,
    source_kind: String,
    source_url: String,
    reason: String,
    next_step: String,
    created: f64,
    source_offset: Option<u32>,
    source_revision: Option<i64>,
}

pub(crate) fn notices(db: &Connection) -> Result<Vec<Notice>> {
    select(db, "SELECT n.id,w.project,w.phrase,n.material,n.name,n.sha,n.excerpt,n.archived,
        COALESCE(s.kind,'material'),COALESCE(s.url,''),COALESCE(s.reason,'新资料包含项目的关注词。'),COALESCE(s.next_step,'打开原文，核对是否能回答这个问题。'),
        n.created,s.source_offset,s.source_revision
        FROM dot_notices AS n JOIN project_watches AS w ON n.watch=w.id LEFT JOIN notice_sources s ON s.notice=n.id ORDER BY n.created DESC,n.id",
        &[], |row| {
        Ok(Notice { id: row.get(0)?, project: row.get(1)?, phrase: row.get(2)?, material: row.get(3)?,
            name: row.get(4)?, sha: row.get(5)?, excerpt: row.get(6)?, archived: row.get(7)?,
            source_kind:row.get(8)?,source_url:row.get(9)?,reason:row.get(10)?,next_step:row.get(11)?,
            created:row.get(12)?,source_offset:row.get(13)?,source_revision:row.get(14)? })
    })
}

pub(crate) fn set_archive(db: &Connection, notice: &str, body: &Value) -> Result<Value> {
    let notice = identifier(notice)?;
    let archived = body["archived"]
        .as_bool()
        .ok_or_else(|| Problem::bad("请选择消息归档状态。"))?;
    if db.execute(
        "UPDATE dot_notices SET archived=?1 WHERE id=?2",
        params![archived, notice],
    )? == 0
    {
        return Err(Problem::missing("未找到这条助手消息。"));
    }
    Ok(json!({"id":notice,"archived":archived}))
}

pub(crate) fn index_material(
    db: &Connection,
    project: &str,
    material: &str,
    name: &str,
    sha: &str,
    text: &str,
    revision: i64,
) -> Result<()> {
    evidence(
        db,
        project,
        Evidence {
            kind: "material",
            material,
            name,
            sha,
            text,
            url: "",
            revision: Some(revision),
        },
    )?;
    learn(db, project, text, sha)
}

pub(crate) struct Evidence<'a> {
    pub kind: &'a str,
    pub material: &'a str,
    pub name: &'a str,
    pub sha: &'a str,
    pub text: &'a str,
    pub url: &'a str,
    pub revision: Option<i64>,
}
pub(crate) fn evidence(db: &Connection, project: &str, source: Evidence<'_>) -> Result<()> {
    if source.text.is_empty() {
        return Ok(());
    }
    assistant::observe(db, project, &source)?;
    let watches = select(
        db,
        "SELECT id,phrase FROM project_watches WHERE project=?1 AND seed_sha<>?2",
        &[&project, &source.sha],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    for (watch, phrase) in watches {
        review(db, &watch, &evidence::Topic::new(&phrase), &source)?;
    }
    Ok(())
}

fn review(
    db: &Connection,
    watch: &str,
    topic: &evidence::Topic<'_>,
    source: &Evidence<'_>,
) -> Result<()> {
    let Some(hit) = topic.find(source.text) else {
        return Ok(());
    };
    let key = evidence_key(hit.excerpt);
    if key.starts_with("numeric:") {
        let old = db
            .query_row(
                "SELECT excerpt FROM dot_notices WHERE watch=?1 AND evidence_key=?2",
                params![watch, legacy_key(hit.excerpt)],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if old.is_some_and(|excerpt| evidence_key(&excerpt) == key) {
            return Ok(());
        }
    }
    let id = Uuid::new_v4().to_string();
    let added = db.execute("INSERT INTO dot_notices(id,watch,material,name,sha,excerpt,created,evidence_key) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT DO NOTHING", params![id,watch,source.material,source.name,source.sha,hit.excerpt,now(),key])?;
    if added == 1 {
        let (origin, next) = match source.kind {
            "feed" => ("订阅的新文章", "打开出处，把相关结论与项目资料对照。"),
            "result" => (
                "刚完成的设备结果",
                "查看执行记录，比较本次结果和先前的判断。",
            ),
            _ => ("项目资料", "打开引用的原文，核对它怎样回答这个问题。"),
        };
        let evidence = if hit.measurement {
            "报告了相关测量结果"
        } else {
            "给出了相关内容"
        };
        let phrase = topic.phrase;
        db.execute("INSERT INTO notice_sources(notice,kind,url,reason,next_step,source_offset,source_revision) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![id,source.kind,source.url,format!("{origin}为你关注的「{phrase}」{evidence}。"),next,hit.offset,source.revision])?;
    }
    Ok(())
}

pub(crate) fn evidence_key(excerpt: &str) -> String {
    let bytes = excerpt.as_bytes();
    if !bytes.iter().any(u8::is_ascii_digit) {
        return legacy_key(excerpt);
    }
    let normalized: String = excerpt
        .char_indices()
        .filter_map(|(index, ch)| {
            let next_is_digit = bytes.get(index + 1).is_some_and(u8::is_ascii_digit);
            let numeric_punctuation = next_is_digit
                && (matches!(ch, '+' | '-')
                    || ch == '.' && index > 0 && bytes[index - 1].is_ascii_digit());
            (numeric_punctuation || keeps_evidence_character(ch)).then_some(ch)
        })
        .flat_map(char::to_lowercase)
        .collect();
    format!("numeric:{}", crate::auth::digest(normalized.as_bytes()))
}

fn legacy_key(excerpt: &str) -> String {
    let normalized: String = excerpt
        .chars()
        .filter(|ch| keeps_evidence_character(*ch))
        .flat_map(char::to_lowercase)
        .collect();
    crate::auth::digest(normalized.as_bytes())
}

fn keeps_evidence_character(ch: char) -> bool {
    !ch.is_whitespace() && !ch.is_ascii_punctuation() && !"，。！？；：「」“”".contains(ch)
}

pub(crate) fn learn(db: &Connection, project: &str, text: &str, seed_sha: &str) -> Result<()> {
    // Keep project watches explainable. Only a stated interest or an explicit research question creates one.
    for line in text.lines().take(16) {
        let s = line.trim().trim_start_matches(['#', '-', ' ']);
        let explicit = [
            "长期关注",
            "跟进问题",
            "待确认",
            "待研究",
            "关注",
            "未决问题",
            "Open question:",
            "Watch:",
        ]
        .iter()
        .find_map(|p| s.strip_prefix(p));
        let question = s
            .strip_suffix(['？', '?'])
            .map(|q| {
                q.trim_start_matches("我想了解")
                    .trim_start_matches("请问")
                    .trim_start_matches(['，', ',', '：', ':', ' '])
                    .trim()
            })
            .and_then(|q| {
                ["是否", "如何", "怎样"]
                    .iter()
                    .find_map(|marker| q.split_once(marker))
            })
            .map(|(subject, rest)| {
                if subject.is_empty() {
                    [
                        "降低", "减少", "提高", "判断", "确认", "解释", "测量", "计算", "解决",
                        "优化", "验证",
                    ]
                    .iter()
                    .find_map(|verb| rest.strip_prefix(verb))
                    .unwrap_or(rest)
                } else {
                    subject
                }
            });
        let Some(raw) = explicit.or(question) else {
            continue;
        };
        let term = raw
            .trim_matches(['：', ':', ' ', '「', '」', '“', '”', '。', '？', '?'])
            .split(['，', '。', '；', '、', '\n'])
            .next()
            .unwrap_or("")
            .trim();
        let len = term.chars().count();
        if !(2..=60).contains(&len)
            || term.contains("://")
            || term.contains("sk-")
            || term == "这个"
        {
            continue;
        }
        db.execute("INSERT INTO project_watches(id,project,phrase,created,seed_sha) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(project,phrase) DO NOTHING",
            params![Uuid::new_v4().to_string(),project,term,now(),seed_sha])?;
    }
    Ok(())
}

pub(crate) fn review_project(db: &mut Connection) -> Result<()> {
    let clock = now();
    let tx = write_transaction(db)?;
    let due = tx
        .query_row(
            "SELECT id,project,phrase,seed_sha FROM project_watches
        WHERE last_reviewed<?1 ORDER BY last_reviewed,created,id LIMIT 1",
            [clock - 3600.0],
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
    if let Some((watch, project, phrase, seed)) = due {
        let topic = evidence::Topic::new(&phrase);
        let anchors = serde_json::to_string(topic.alternate_anchors())?;
        let evidence = select(
            &tx,
            "SELECT m.id,m.name,m.sha,m.extracted,m.revision FROM materials m
            WHERE m.project=?1 AND m.status='active' AND m.sha<>?2
            AND (instr(lower(m.extracted),lower(?3))>0 OR EXISTS(
                SELECT 1 FROM json_each(?4) anchor WHERE instr(m.extracted,anchor.value)>0
            ))
            AND NOT EXISTS(SELECT 1 FROM dot_notices n WHERE n.watch=?5 AND n.sha=m.sha)
            ORDER BY m.created DESC,m.id LIMIT 40",
            &[&project, &seed, &phrase, &anchors, &watch],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )?;
        for (material, name, sha, text, revision) in evidence {
            review(
                &tx,
                &watch,
                &topic,
                &Evidence {
                    kind: "material",
                    material: &material,
                    name: &name,
                    sha: &sha,
                    text: &text,
                    url: "",
                    revision: Some(revision),
                },
            )?;
        }
        tx.execute(
            "UPDATE project_watches SET last_reviewed=?1 WHERE id=?2",
            params![clock, watch],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{evidence_key, legacy_key};

    #[test]
    fn evidence_keys_keep_decimal_points_and_signs() {
        let measured = "星点移动了 1.3 像素。";
        let whole = "星点移动了 13 像素。";
        assert_eq!(legacy_key(measured), legacy_key(whole));
        assert_eq!(evidence_key(measured), evidence_key("星点移动了1.3像素！"));
        assert_ne!(evidence_key(measured), evidence_key(whole));
        assert_ne!(
            evidence_key(measured),
            evidence_key("星点移动了 -1.3 像素。")
        );
    }
}
