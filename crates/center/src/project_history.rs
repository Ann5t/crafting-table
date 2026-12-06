use crate::{
    error::{Problem, Result},
    jobs::Artifact,
    library,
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
        "SELECT j.id,j.conversation,j.prompt,r.sha FROM material_reads r JOIN jobs j ON j.id=r.job
         WHERE r.material=?1 AND j.project=?2 ORDER BY j.created DESC",
        &[&id, &project],
        |r| {
            Ok(json!({
         "job":r.get::<_,String>(0)?,"conversation":r.get::<_,String>(1)?,"prompt":r.get::<_,String>(2)?,"sha":r.get::<_,String>(3)?}))
        },
    )?;
    let produced = select(
        db,
        "SELECT j.id,j.conversation,j.prompt FROM job_outputs o JOIN jobs j ON j.id=o.job
         WHERE o.material=?1 AND j.project=?2 ORDER BY j.created",
        &[&id, &project],
        |r| {
            Ok(json!({
         "job":r.get::<_,String>(0)?,"conversation":r.get::<_,String>(1)?,"prompt":r.get::<_,String>(2)?}))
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
        WHERE v.material=?1 AND v.project=?2 AND v.revision=?3 AND m.status='active'",
        params![material,project,revision],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<Vec<u8>>>(2)?))).optional()?
        .ok_or_else(||Problem::missing("指定版本目前不可读取。"))?;
    let blob = store
        .blob(Some(&row.1), row.2)?
        .ok_or_else(|| Problem::missing("指定版本原件不存在。"))?;
    Artifact::whole(blob, row.0, "application/octet-stream")
}

pub(crate) fn timeline(db: &Connection, project: &str, before: f64, offset: u32) -> Result<Value> {
    let project = identifier(project)?;
    library::project_info(db, &project)?;
    let mut events=select(db,"SELECT kind,id,conversation,title,detail,created FROM (
        SELECT 'question' kind,id,conversation,prompt title,target detail,created FROM jobs WHERE project=?1
        UNION ALL SELECT 'result',id,conversation,prompt,message,coalesce(touched,created) FROM jobs WHERE project=?1 AND status IN ('done','error')
        UNION ALL SELECT 'material',material,NULL,name,actor || ' · v' || revision,created FROM material_versions WHERE project=?1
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

pub(crate) fn associate(db: &mut Connection, conversation: &str, body: &Value) -> Result<Value> {
    let id = identifier(conversation)?;
    let project = super::validate::uuid(&body["project"])?;
    let tx = write_transaction(db)?;
    library::project_info(&tx, &project)?;
    let previous: Option<Option<String>> = tx
        .query_row(
            "SELECT project FROM jobs WHERE conversation=?1 LIMIT 1",
            [&id],
            |r| r.get(0),
        )
        .optional()?;
    match previous {
        None => return Err(Problem::missing("未找到这段对话。")),
        Some(Some(existing)) if existing != project => {
            return Err(Problem::conflict("这段对话已经属于其他项目。"));
        }
        _ => {}
    }
    tx.execute(
        "UPDATE jobs SET project=?1 WHERE conversation=?2 AND project IS NULL",
        params![project, id],
    )?;
    tx.commit()?;
    Ok(json!({"conversation":id,"project":project}))
}
