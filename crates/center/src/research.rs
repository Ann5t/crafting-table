use crate::{
    error::{Problem, Result},
    library, project_history,
    storage::Store,
    validate::{bounded, identifier, uuid},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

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
            "SELECT device FROM codex_sessions WHERE conversation=?1",
            [conversation],
            |r| r.get(0),
        )
        .optional()?)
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
        crate::dot::learn(db, p, prompt)?;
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
    } else if provider == "codex"
        && let Some(session) = body
            .get("session")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    {
        let session = identifier(session)?;
        let conflict:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM codex_sessions c JOIN jobs j ON j.id=?1 WHERE c.session=?2 AND (c.conversation<>j.conversation OR c.device<>j.target))",params![job,session],|r|r.get(0))?;
        if conflict {
            return Err(Problem::conflict("此设备会话已经关联其他对话。"));
        }
        db.execute(
            "INSERT INTO research_jobs(job,operation,session) VALUES(?1,'codex',?2)",
            params![job, session],
        )?;
    }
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

pub(crate) fn input(store: &Store, db: &Connection, job: &str) -> Result<Value> {
    let (op,project,material,rev):(String,String,Option<String>,Option<i64>)=db.query_row(
        "SELECT r.operation,j.project,r.material,r.revision FROM research_jobs r JOIN jobs j ON j.id=r.job WHERE r.job=?1",
        [job],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let mut result = json!({"operation":op});
    if let (Some(material), Some(rev)) = (material, rev) {
        let file = project_history::version(store, db, &project, &material, rev)?;
        let sha: String = db.query_row(
            "SELECT sha FROM material_versions WHERE material=?1 AND revision=?2",
            params![material, rev],
            |r| r.get(0),
        )?;
        if file.length > crate::validate::MAX_INPUT as u64 {
            return Err(Problem::bad("此版本超出当前设备输入大小上限。"));
        }
        result["input"] = json!({"name":file.name,"material":material,"revision":rev,"sha":sha,"data":file.blob.encode()?});
        db.execute(
            "INSERT OR IGNORE INTO material_reads(job,material,name,sha) VALUES(?1,?2,?3,?4)",
            params![job, material, file.name, sha],
        )?;
    }
    Ok(result)
}

pub(crate) fn complete(store: &Store, db: &Connection, id: &str, body: &Value) -> Result<()> {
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
        let ok:bool=db.query_row("SELECT NOT EXISTS(SELECT 1 FROM codex_sessions WHERE (conversation=?1 AND (device<>?2 OR session<>?3)) OR (device=?2 AND session=?3 AND conversation<>?1))",
            params![conversation,target,session],|r|r.get(0))?;
        if !ok {
            return Err(Problem::conflict("回传会话与项目原会话不一致。"));
        }
        db.execute(
            "INSERT OR IGNORE INTO codex_sessions VALUES(?1,?2,?3)",
            params![conversation, target, session],
        )?;
        let workspace = crate::validate::optional_text(body, "workspace", 1200)?;
        let revision = crate::validate::optional_text(body, "workspace_revision", 128)?;
        db.execute(
            "INSERT OR IGNORE INTO session_receipts VALUES(?1,?2,?3,?4)",
            params![id, session, workspace, revision],
        )?;
    }
    if kind == "research" {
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
                },
            )?;
        }
        let output = &body["output"];
        let name = library::filename(&output["name"])?;
        let data = crate::validate::decode(&output["data"], crate::validate::MAX_INPUT)?;
        library::job_output(store, db, &project, id, name, &data, &target)?;
    }
    Ok(())
}

pub(crate) fn note(db: &Connection, project: &str, body: &Value) -> Result<Value> {
    let project = identifier(project)?;
    library::project_info(db, &project)?;
    let id = uuid(&body["id"])?;
    let title = bounded(&body["title"], 180, false)?;
    let detail = bounded(&body["detail"], 12000, false)?;
    db.execute("INSERT INTO project_notes(id,project,title,detail,created) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO NOTHING",
        params![id,project,title,detail,crate::storage::now()])?;
    let matches: bool = db.query_row(
        "SELECT project=?2 AND title=?3 AND detail=?4 FROM project_notes WHERE id=?1",
        params![id, project, title, detail],
        |r| r.get(0),
    )?;
    if !matches {
        return Err(Problem::conflict("记录编号已被使用。"));
    }
    Ok(json!({"id":id}))
}
