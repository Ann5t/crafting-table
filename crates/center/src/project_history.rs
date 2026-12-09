use crate::{
    error::{Problem, Result},
    jobs::Artifact,
    library, research,
    search::conversation_project,
    storage::{Store, select, write_transaction},
    validate::identifier,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub(crate) fn history(db: &Connection, project: &str, material: &str) -> Result<Value> {
    let project = identifier(project)?;
    let id = identifier(material)?;
    let versions=select(db,"SELECT v.revision,v.name,v.sha,v.bytes,v.actor,v.created FROM material_versions v
        JOIN materials m ON m.id=v.material WHERE v.project=?1 AND v.material=?2 AND m.status<>'purged' ORDER BY v.revision DESC",
        &[&project,&id], |r| Ok(json!({"revision":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"sha":r.get::<_,String>(2)?,
        "bytes":r.get::<_,i64>(3)?,"actor":r.get::<_,String>(4)?,"created":r.get::<_,f64>(5)?})))?;
    if versions.is_empty() {
        return Err(Problem::missing("未找到此项目的资料历史。"));
    }
    let uses = select(
        db,
        "SELECT j.id,j.conversation,j.prompt,r.sha,nullif(r.revision,0) revision,j.project,j.created
         FROM material_reads r JOIN jobs j ON j.id=r.job WHERE r.material=?1 AND j.project=?2
         UNION SELECT j.id,j.conversation,j.prompt,json_extract(r.snapshot,'$.sha'),json_extract(r.snapshot,'$.revision'),j.project,j.created
         FROM job_references r JOIN jobs j ON j.id=r.job WHERE json_extract(r.snapshot,'$.kind')='material'
         AND json_extract(r.snapshot,'$.id')=?1 AND json_extract(r.snapshot,'$.project')=?2
         ORDER BY 7 DESC",
        &[&id, &project],
        |r| {
            Ok(json!({
         "job":r.get::<_,String>(0)?,"conversation":r.get::<_,String>(1)?,"prompt":r.get::<_,String>(2)?,"sha":r.get::<_,String>(3)?,
         "revision":r.get::<_,Option<i64>>(4)?,"project":r.get::<_,Option<String>>(5)?}))
        },
    )?;
    let produced = select(
        db,
        "SELECT j.id,j.conversation,j.prompt,v.revision,v.sha,j.created FROM job_outputs o JOIN jobs j ON j.id=o.job
         LEFT JOIN material_versions v ON v.material=o.material AND v.revision=1
         WHERE o.material=?1 AND v.project=?2
         UNION SELECT j.id,j.conversation,j.prompt,v.revision,v.sha,j.created
         FROM chat_material_saves s JOIN jobs j ON j.id=s.job
         JOIN material_versions v ON v.material=s.material AND v.revision=1
         WHERE s.material=?1 AND s.project=?2 ORDER BY 6",
        &[&id, &project],
        |r| {
            Ok(json!({
         "job":r.get::<_,String>(0)?,"conversation":r.get::<_,String>(1)?,"prompt":r.get::<_,String>(2)?,
         "revision":r.get::<_,Option<i64>>(3)?,"sha":r.get::<_,Option<String>>(4)?}))
        },
    )?;
    Ok(json!({"versions":versions,"uses":uses,"produced_by":produced}))
}

pub(crate) fn version(
    store: &Store,
    db: &Connection,
    project: &str,
    material: &str,
    revision: i64,
) -> Result<Artifact> {
    let material = identifier(material)?;
    let project = identifier(project)?;
    let row=db.query_row("SELECT v.name,v.sha,v.legacy FROM material_versions v JOIN materials m ON m.id=v.material
        WHERE v.material=?1 AND v.project=?2 AND v.revision=?3 AND m.status<>'purged'",
        params![material,project,revision],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<Vec<u8>>>(2)?))).optional()?
        .ok_or_else(||Problem::missing("指定版本目前不可读取。"))?;
    let blob = store
        .blob(Some(&row.1), row.2)?
        .ok_or_else(|| Problem::missing("指定版本原件不存在。"))?;
    Artifact::whole(blob, row.0, "application/octet-stream")
}

pub(crate) fn version_text(
    db: &Connection,
    project: &str,
    material: &str,
    revision: i64,
) -> Result<String> {
    const PREVIEW_CHARS: usize = 32_000;
    let project = identifier(project)?;
    let material = identifier(material)?;
    let (name, mut text): (String, String) = db
        .query_row(
            "SELECT v.name,substr(v.extracted,1,?4) FROM material_versions v
             JOIN materials m ON m.id=v.material
             WHERE v.material=?1 AND v.project=?2 AND v.revision=?3 AND m.status<>'purged'",
            params![material, project, revision, PREVIEW_CHARS as i64 + 1],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| Problem::missing("指定版本目前不可读取。"))?;
    let office = name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["docx", "xlsx", "pptx"]
            .iter()
            .any(|format| ext.eq_ignore_ascii_case(format))
    });
    if !office || text.trim().is_empty() {
        return Err(Problem::missing("该版本没有可预览的文字。可下载原件查看。"));
    }
    if let Some((boundary, _)) = text.char_indices().nth(PREVIEW_CHARS) {
        text.truncate(boundary);
        text.push_str("\n\n… 下载可查看完整文件。");
    }
    Ok(text)
}

pub(crate) fn timeline(db: &Connection, project: &str, before: f64, offset: u32) -> Result<Value> {
    let project = identifier(project)?;
    library::project_info(db, &project)?;
    let mut events=select(db,"SELECT kind,id,conversation,title,detail,created FROM (
        SELECT 'question' kind,id,conversation,prompt title,target detail,created FROM jobs WHERE project=?1
        UNION ALL SELECT 'result',id,conversation,prompt,message,coalesce(touched,created) FROM jobs WHERE project=?1 AND status IN ('done','error')
        UNION ALL SELECT 'material',v.material,NULL,v.name,v.actor || ' · v' || v.revision,v.created
          FROM material_versions v JOIN materials m ON m.id=v.material
          WHERE v.project=?1 AND m.status<>'pending'
        UNION ALL SELECT 'notice',n.id,NULL,n.name,n.excerpt,n.created FROM dot_notices n JOIN project_watches w ON w.id=n.watch WHERE w.project=?1
        UNION ALL SELECT 'decision',id,NULL,title,detail,created FROM project_notes WHERE project=?1)
        WHERE created<=?2 ORDER BY created DESC,kind,id LIMIT 101 OFFSET ?3",
        &[&project,&before,&offset],|r|Ok(json!({"kind":r.get::<_,String>(0)?,"id":r.get::<_,String>(1)?,
        "conversation":r.get::<_,Option<String>>(2)?,"title":r.get::<_,String>(3)?,"detail":r.get::<_,String>(4)?,"created":r.get::<_,f64>(5)?})))?;
    let next = if events.len() > 100 {
        events.truncate(100);
        offset.checked_add(100)
    } else {
        None
    };
    Ok(json!({"events":events,"before":before,"next_offset":next}))
}

pub(crate) fn decision(db: &Connection, project: &str, note: &str) -> Result<Value> {
    let project = identifier(project)?;
    let id = identifier(note)?;
    let event = db.query_row("SELECT title,detail,created FROM project_notes WHERE id=?1 AND project=?2",
        params![id,project], |r|Ok(json!({"kind":"decision","id":id,"conversation":null,
            "title":r.get::<_,String>(0)?,"detail":r.get::<_,String>(1)?,"created":r.get::<_,f64>(2)?})))
        .optional()?.ok_or_else(|| Problem::missing("未找到此项目决定。"))?;
    Ok(json!({"events":[event],"next_offset":null}))
}

/// Read turns in the project's current conversations, including turns sent while independent.
pub(crate) fn conversation_context(db: &Connection, project: &str, args: &Value) -> Result<Value> {
    let offset = args.get("offset").map_or(Ok(0i64), |value| {
        value
            .as_i64()
            .filter(|value| *value >= 0)
            .ok_or_else(|| Problem::bad("起始位置无效。"))
    })?;
    if let Some(raw) = args.get("conversation") {
        let conversation = crate::validate::uuid(raw)?;
        if conversation_project(db, &conversation)?
            .flatten()
            .as_deref()
            != Some(project)
        {
            return Ok(json!({"error":"本轮无法读取这段对话。"}));
        }
        let archived: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_archives WHERE id=?1)",
            [&conversation],
            |row| row.get(0),
        )?;
        let mut turns = select(
            db,
            "SELECT id,substr(prompt,1,800),substr(coalesce(message,''),1,2200),filename,
                    (length(prompt)>800 OR coalesce(length(message),0)>2200)
             FROM jobs WHERE (project=?1 OR project IS NULL) AND conversation=?2 AND kind='chat' AND status='done'
             ORDER BY created DESC,id DESC LIMIT 7 OFFSET ?3",
            &[&project, &conversation, &offset],
            |row| {
                Ok(json!({
                    "id":row.get::<_,String>(0)?,"prompt":row.get::<_,String>(1)?,
                    "reply":row.get::<_,String>(2)?,"attachment":row.get::<_,Option<String>>(3)?,
                    "truncated":row.get::<_,bool>(4)?,
                }))
            },
        )?;
        let next = (turns.len() > 6).then(|| offset.saturating_add(6));
        turns.truncate(6);
        return Ok(
            json!({"conversation":conversation,"archived":archived,"turns":turns,"next_offset":next}),
        );
    }

    let query = crate::validate::optional_text(args, "query", 200)?;
    let archived = args
        .get("archived")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| Problem::bad("归档筛选需要布尔值。"))
        })
        .transpose()?;
    let mut chats = select(
        db,
        "WITH matched AS (
            SELECT j.id,j.conversation,j.created, a.id IS NOT NULL AS archived,
                   CASE
                       WHEN ?2<>'' AND instr(lower(j.message),lower(?2))>0
                         THEN substr(j.message,max(1,instr(lower(j.message),lower(?2))-80),320)
                       WHEN ?2<>'' AND instr(lower(j.prompt),lower(?2))>0
                         THEN substr(j.prompt,max(1,instr(lower(j.prompt),lower(?2))-80),320)
                       ELSE substr(coalesce(nullif(j.message,''),nullif(j.prompt,''),j.filename,''),1,320)
                   END AS excerpt,
                   row_number() OVER (PARTITION BY j.conversation ORDER BY j.created DESC,j.id DESC) AS rank
            FROM jobs j LEFT JOIN conversation_projects p ON p.id=j.conversation
            LEFT JOIN conversation_archives a ON a.id=j.conversation
            WHERE (j.project=?1 AND p.id IS NULL OR p.project=?1 AND (j.project=?1 OR j.project IS NULL))
              AND j.status='done' AND j.kind='chat'
              AND (?2='' OR instr(lower(j.prompt),lower(?2))>0 OR instr(lower(j.message),lower(?2))>0
                   OR instr(lower(j.filename),lower(?2))>0)
              AND (?3 IS NULL OR (a.id IS NOT NULL)=?3)
         )
         SELECT id,conversation,
            (SELECT substr(coalesce(nullif(trim(h.prompt),''),h.filename,'对话'),1,140)
             FROM jobs h WHERE (h.project=?1 OR h.project IS NULL) AND h.conversation=m.conversation
               AND h.status='done' AND h.kind='chat'
             ORDER BY h.created,h.id LIMIT 1),
            excerpt,archived FROM matched m WHERE rank=1
         ORDER BY created DESC,id DESC LIMIT 13 OFFSET ?4",
        &[&project, &query, &archived, &offset],
        |row| {
            Ok(json!({
                "id":row.get::<_,String>(0)?,"conversation":row.get::<_,String>(1)?,
                "title":row.get::<_,String>(2)?,"excerpt":row.get::<_,String>(3)?,
                "archived":row.get::<_,bool>(4)?,
            }))
        },
    )?;
    let next = (chats.len() > 12).then(|| offset.saturating_add(12));
    chats.truncate(12);
    Ok(json!({"conversations":chats,"next_offset":next}))
}

pub(crate) fn associate(db: &mut Connection, conversation: &str, body: &Value) -> Result<Value> {
    let id = identifier(conversation)?;
    if id == crate::dot::assistant::CONVERSATION {
        return Err(Problem::bad("助手对话是工作台的固定入口。"));
    }
    let project = match body.get("project") {
        Some(Value::Null) => None,
        Some(value) => Some(crate::validate::uuid(value)?),
        None => return Err(Problem::bad("请选择目标项目或独立对话。")),
    };
    let tx = write_transaction(db)?;
    if let Some(project) = &project {
        library::project_info(&tx, project)?;
    }
    let current =
        conversation_project(&tx, &id)?.ok_or_else(|| Problem::missing("未找到这段对话。"))?;
    if current != project {
        research::retire_conversation_session(&tx, &id)?;
        // Old jobs keep the project where they ran, including their leases and material history.
        tx.execute(
            "INSERT INTO conversation_projects(id,project) VALUES(?1,?2)
             ON CONFLICT(id) DO UPDATE SET project=excluded.project",
            params![id, project],
        )?;
    }
    tx.commit()?;
    Ok(json!({"conversation":id,"project":project}))
}
