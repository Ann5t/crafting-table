use crate::{
    error::{Problem, Result},
    jobs::{Artifact, LiveJob},
    library, project_history,
    storage::Store,
    validate::{bounded, identifier, uuid},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

#[path = "handoff.rs"]
pub(crate) mod handoff;

pub(crate) const OPS: [&str; 7] = [
    "thermal-sim",
    "thermal-test",
    "node-info",
    "gpu-info",
    "gpu-compute",
    "storage-store",
    "storage-fetch",
];

pub(crate) fn operation(body: &Value) -> Result<&str> {
    body["operation"]
        .as_str()
        .filter(|op| OPS.contains(op))
        .ok_or_else(|| Problem::bad("请选择设备支持的科研任务。"))
}

pub(crate) fn previous_device(db: &Connection, conversation: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT device FROM codex_sessions WHERE conversation=?1
             UNION ALL SELECT target FROM (SELECT target FROM jobs WHERE conversation=?1 AND kind='chat' AND provider='codex'
             AND (status IN ('queued','running') OR NOT EXISTS (SELECT 1 FROM conversation_projects WHERE id=?1))
             ORDER BY created,id LIMIT 1)
             LIMIT 1",
            [conversation],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn retire_conversation_session(db: &Connection, conversation: &str) -> Result<()> {
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs j WHERE j.conversation=?1 AND j.provider='codex'
         AND j.status IN ('queued','running')
         AND NOT EXISTS(SELECT 1 FROM job_retries r WHERE r.original=j.id))",
        [conversation],
        |row| row.get(0),
    )?;
    if pending {
        return Err(Problem::conflict("请等这段对话的 Codex 任务完成后再移动。"));
    }
    db.execute(
        "INSERT OR IGNORE INTO retired_codex_sessions(session)
         SELECT session FROM codex_sessions WHERE conversation=?1
         UNION SELECT s.session FROM session_receipts s JOIN jobs j ON j.id=s.job WHERE j.conversation=?1
         UNION SELECT r.session FROM research_jobs r JOIN jobs j ON j.id=r.job
         WHERE j.conversation=?1 AND j.provider='codex' AND r.session IS NOT NULL",
        [conversation],
    )?;
    db.execute(
        "DELETE FROM codex_sessions WHERE conversation=?1",
        [conversation],
    )?;
    Ok(())
}

pub(crate) fn attach(
    db: &Connection,
    job: &str,
    project: Option<&str>,
    body: &Value,
    kind: &str,
    provider: &str,
) -> Result<()> {
    if let Some(p) = project
        && let Some(prompt) = body["prompt"].as_str()
    {
        crate::dot::learn(db, p, prompt, "")?;
    }
    if kind == "research" {
        let project = project.ok_or_else(|| Problem::bad("请在项目中交办设备研究任务。"))?;
        let op = operation(body)?;
        let material = if matches!(op, "thermal-test" | "storage-store" | "storage-fetch") {
            let id = uuid(&body["material"])?;
            let revision = body["revision"]
                .as_i64()
                .filter(|n| *n > 0)
                .ok_or_else(|| Problem::bad("请选择输入资料的版本。"))?;
            let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM material_versions v JOIN materials m ON m.id=v.material
                WHERE v.project=?1 AND v.material=?2 AND v.revision=?3 AND m.status='active')",params![project,id,revision],|r|r.get(0))?;
            if !exists {
                return Err(Problem::missing("当前项目无法使用所选输入版本。"));
            }
            Some((id, revision))
        } else {
            None
        };
        db.execute(
            "INSERT INTO research_jobs(job,operation,material,revision) VALUES(?1,?2,?3,?4)",
            params![
                job,
                op,
                material.as_ref().map(|v| &v.0),
                material.as_ref().map(|v| v.1)
            ],
        )?;
    } else if provider == "codex" {
        let session = match &body["session"] {
            Value::Null => None,
            Value::String(value) if value.is_empty() => None,
            value => Some(uuid(value)?),
        };
        if let Some(session) = session {
            let (conversation, target): (String, String) = db.query_row(
                "SELECT conversation,target FROM jobs WHERE id=?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            bind_session(db, &conversation, &target, &session)?;
        }
    }
    Ok(())
}

fn bind_session(db: &Connection, conversation: &str, target: &str, session: &str) -> Result<()> {
    let conflict: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM codex_sessions WHERE (conversation=?1 AND (device<>?2 OR session<>?3))
         OR (device=?2 AND session=?3 AND conversation<>?1))
         OR EXISTS(SELECT 1 FROM retired_codex_sessions WHERE session=?3)",
        params![conversation,target,session], |row| row.get(0),
    )?;
    if conflict {
        return Err(Problem::conflict("设备会话与工作台原对话的关联不一致。"));
    }
    db.execute(
        "INSERT OR IGNORE INTO codex_sessions VALUES(?1,?2,?3)",
        params![conversation, target, session],
    )?;
    Ok(())
}

pub(crate) fn session_for_job(db: &Connection, job: &str) -> Result<Value> {
    let session: Option<String> = db
        .query_row(
            "SELECT COALESCE(c.session,r.session) FROM jobs j
        LEFT JOIN codex_sessions c ON c.conversation=j.conversation AND c.device=j.target
        LEFT JOIN research_jobs r ON r.job=j.id WHERE j.id=?1 AND j.provider='codex'",
            [job],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(json!(session))
}

struct InputVersion {
    material: String,
    revision: i64,
    name: String,
    sha: String,
    bytes: u64,
}

fn input_version(db: &Connection, project: &str, job: &str) -> Result<Option<InputVersion>> {
    let selected = db.query_row(
        "SELECT material,revision FROM research_jobs WHERE job=?1",
        [job],
        |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<i64>>(1)?,
            ))
        },
    )?;
    let (Some(material), Some(revision)) = selected else {
        return Ok(None);
    };
    let (name, sha, bytes) = db.query_row(
        "SELECT v.name,v.sha,v.bytes FROM material_versions v JOIN materials m ON m.id=v.material AND m.project=v.project
         WHERE v.material=?1 AND v.revision=?2 AND v.project=?3 AND (m.status='active' OR (
           m.status='pending' AND v.revision=1 AND EXISTS(
              SELECT 1 FROM thermal_handoffs h JOIN job_outputs o ON o.job=h.simulation
              WHERE h.measurement=?4 AND o.material=v.material
           )))",
        params![material, revision, project, job],
        |row| Ok((row.get(0)?,row.get(1)?,row.get::<_,i64>(2)?)),
    ).optional()?.ok_or_else(|| Problem::missing("当前项目无法使用所选输入版本。"))?;
    let bytes = u64::try_from(bytes).map_err(Problem::internal)?;
    Ok(Some(InputVersion {
        material,
        revision,
        name,
        sha,
        bytes,
    }))
}

fn serve_input(
    store: &Store,
    db: &Connection,
    project: &str,
    job: &str,
    input: &InputVersion,
) -> Result<Artifact> {
    let file = project_history::version(store, db, project, &input.material, input.revision)?;
    if file.length != input.bytes {
        return Err(Problem::conflict("输入原件与所选版本的长度不一致。"));
    }
    library::record_read(
        db,
        job,
        &input.material,
        &input.name,
        &input.sha,
        input.revision,
    )?;
    Ok(file)
}

pub(crate) fn input(store: &Store, db: &Connection, job: &str, streamed: bool) -> Result<Value> {
    let (op,project):(String,String)=db.query_row(
        "SELECT r.operation,j.project FROM research_jobs r JOIN jobs j ON j.id=r.job WHERE r.job=?1",
        [job],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let mut result = json!({"operation":op,"streamed":streamed});
    if let Some(input) = input_version(db, &project, job)? {
        if input.bytes > crate::validate::MAX_MATERIAL
            || (!streamed && input.bytes > crate::validate::MAX_INPUT as u64)
        {
            return Err(Problem::bad("此版本超出当前执行端支持的输入大小。"));
        }
        let mut info = json!({"name":input.name,"material":input.material,"revision":input.revision,"sha":input.sha,"bytes":input.bytes});
        if !streamed {
            let file = serve_input(store, db, &project, job, &input)?;
            info["data"] = json!(file.blob.encode()?);
        }
        result["input"] = info;
    }
    Ok(result)
}

pub(crate) fn leased_input(store: &Store, db: &Connection, job: &LiveJob) -> Result<Artifact> {
    let project = job
        .project
        .as_deref()
        .ok_or_else(|| Problem::forbidden("当前任务无权读取科研输入。"))?;
    let input = input_version(db, project, &job.id)?
        .ok_or_else(|| Problem::missing("任务没有指定输入资料。"))?;
    if input.bytes > crate::validate::MAX_MATERIAL {
        return Err(Problem::bad("输入原件超出大小限制。"));
    }
    serve_input(store, db, project, &job.id, &input)
}

pub(crate) fn complete(
    store: &Store,
    db: &Connection,
    id: &str,
    body: &Value,
    succeeded: bool,
) -> Result<()> {
    let (kind, provider, target, project, conversation): (
        String,
        String,
        String,
        Option<String>,
        String,
    ) = db.query_row(
        "SELECT kind,provider,target,project,conversation FROM jobs WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    if provider == "codex"
        && let Some(session) = body.get("session").and_then(Value::as_str)
    {
        let session = identifier(session)?;
        bind_session(db, &conversation, &target, &session)?;
        let workspace = crate::validate::optional_text(body, "workspace", 1200)?;
        let revision = crate::validate::optional_text(body, "workspace_revision", 128)?;
        db.execute(
            "INSERT OR IGNORE INTO session_receipts VALUES(?1,?2,?3,?4)",
            params![id, session, workspace, revision],
        )?;
    }
    if kind == "research" && succeeded {
        let project = project.ok_or_else(|| Problem::bad("科研任务缺少项目。"))?;
        if let Some(text) = body["message"].as_str() {
            crate::dot::evidence(
                db,
                &project,
                crate::dot::Evidence {
                    kind: "result",
                    material: "",
                    name: "设备执行结果",
                    sha: &crate::auth::digest(text.as_bytes()),
                    text,
                    url: &format!("job:{id}"),
                    revision: None,
                },
            )?;
        }
        let output = &body["output"];
        let name = library::filename(&output["name"])?;
        if output["data"].is_null() {
            let (sha, bytes) = db
                .query_row(
                    "SELECT sha,bytes FROM staged_job_outputs WHERE job=?1",
                    [id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?
                .ok_or_else(|| Problem::conflict("设备产物原件尚未上传。"))?;
            if output["sha"].as_str() != Some(&sha) || output["bytes"].as_i64() != Some(bytes) {
                return Err(Problem::conflict("设备产物摘要或长度与已上传内容不一致。"));
            }
            library::streamed_job_output(store, db, &project, id, name, &target, (&sha, bytes))?;
        } else {
            let data = crate::validate::decode(&output["data"], crate::validate::MAX_INPUT)?;
            library::job_output(store, db, &project, id, name, &data, &target)?;
        }
    }
    Ok(())
}

pub(crate) fn note(db: &mut Connection, project: &str, body: &Value) -> Result<Value> {
    let project = identifier(project)?;
    let id = uuid(&body["id"])?;
    let title = bounded(&body["title"], 180, false)?;
    let detail = bounded(&body["detail"], 12000, false)?;
    let tx = crate::storage::write_transaction(db)?;
    library::project_info(&tx, &project)?;
    tx.execute("INSERT INTO project_notes(id,project,title,detail,created) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO NOTHING",
        params![id,project,title,detail,crate::storage::now()])?;
    let matches: bool = tx.query_row(
        "SELECT project=?2 AND title=?3 AND detail=?4 FROM project_notes WHERE id=?1",
        params![id, project, title, detail],
        |r| r.get(0),
    )?;
    if !matches {
        return Err(Problem::conflict("记录编号已被使用。"));
    }
    tx.commit()?;
    Ok(json!({"id":id}))
}
