use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    capabilities::{DeviceFamily, match_device},
    error::{Problem, Result},
    storage::now,
    validate::bounded,
};

const SIMULATION: &str = "thermal-sim";
const MEASUREMENT: &str = "thermal-test";

pub(crate) fn requested(body: &Value, prompt: &str) -> bool {
    if !body["attachment"].is_null()
        || !body["references"].is_null()
            && !body["references"].as_array().is_some_and(Vec::is_empty)
        || !body["workspace_id"].is_null() && body["workspace_id"] != ""
        || !body["session"].is_null() && body["session"] != ""
    {
        return false;
    }
    let prompt = prompt.trim().to_ascii_lowercase();
    // Only explicit requests for the built-in case belong on this route.
    let commands = [
        "请用",
        "请先",
        "请运行",
        "请执行",
        "请让",
        "帮我",
        "先",
        "用",
        "让",
        "执行",
        "运行",
        "在",
        "run ",
        "please run ",
        "please use ",
        "use ",
        "first ",
    ];
    let questions = [
        "不要",
        "别执行",
        "别跑",
        "如何",
        "怎么做",
        "能否",
        "可不可以",
        "能不能",
        "是什么意思",
        "给我解释",
        "示例代码",
        "只解释",
        "不执行",
        "不运行",
        "仅说明",
        "how to",
        "don't ",
        "do not ",
        "explain ",
        "example code",
    ];
    let custom_inputs = [
        "按我",
        "按照",
        "基于",
        "根据",
        "参数",
        "附件",
        "上传",
        "图纸",
        "原有模型",
        "脚本",
        "我的模型",
        "℃",
        "°c",
        "摄氏",
        "custom",
        "parameter",
        "from file",
        "using data",
        "my model",
    ];
    if !commands.iter().any(|prefix| prompt.starts_with(prefix))
        || prompt.contains(['?', '？'])
        || questions.iter().any(|phrase| prompt.contains(phrase))
        || custom_inputs.iter().any(|phrase| prompt.contains(phrase))
    {
        return false;
    }
    ["然后", "之后", "再", "接着", "随后", "then "]
        .iter()
        .any(|separator| {
            prompt.match_indices(separator).any(|(index, marker)| {
                let first = &prompt[..index];
                let second = &prompt[index + marker.len()..];
                first.contains("matlab")
                    && !first.chars().any(|c| c.is_ascii_digit())
                    && [
                        "热仿真",
                        "热衰减",
                        "温度仿真",
                        "温度模拟",
                        "热模拟",
                        "thermal",
                    ]
                    .iter()
                    .any(|phrase| first.contains(phrase))
                    && ["树莓派", "raspberry pi", "rpi"]
                        .iter()
                        .any(|board| second.contains(board))
                    && ![
                        "每隔", "间隔", "分钟", "秒", "次数", "samples", "interval", "seconds",
                        "minutes",
                    ]
                    .iter()
                    .any(|word| second.contains(word) && second.chars().any(|c| c.is_ascii_digit()))
                    && ["测温", "温度", "temperature"]
                        .iter()
                        .any(|sensor| second.contains(sensor))
            })
        })
}

pub(crate) fn submit(
    db: &Connection,
    id: &str,
    fingerprint: &str,
    conversation: &str,
    project: &str,
    prompt: &str,
    target: Option<&Value>,
) -> Result<()> {
    let requested = match target {
        None => "",
        Some(value) => bounded(value, 80, false)?,
    };
    let requested = if requested == "auto" { "" } else { requested };
    if !requested.is_empty()
        && !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1)",
            [requested],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(Problem::missing("指定的仿真执行设备未登记。"));
    }
    db.execute(
        "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,project)
         VALUES(?1,?2,?3,?4,?5,'research','','','','[]',?6)",
        params![id, fingerprint, conversation, now(), prompt, project],
    )?;
    db.execute(
        "INSERT INTO research_jobs(job,operation) VALUES(?1,?2)",
        params![id, SIMULATION],
    )?;
    db.execute(
        "INSERT INTO thermal_handoffs(id,simulation,simulation_target) VALUES(?1,?1,?2)",
        params![id, requested],
    )?;
    Ok(())
}

pub(crate) fn next_jobs(
    db: &Connection,
    device: &str,
    capabilities: &[String],
    cutoff: f64,
) -> Result<[Option<String>; 2]> {
    Ok([
        next_job(db, device, capabilities, cutoff, SIMULATION, true)?,
        next_job(db, device, capabilities, cutoff, MEASUREMENT, false)?,
    ])
}

fn next_job(
    db: &Connection,
    device: &str,
    capabilities: &[String],
    cutoff: f64,
    operation: &str,
    simulation: bool,
) -> Result<Option<String>> {
    if !capabilities
        .iter()
        .any(|capability| capability == operation)
    {
        return Ok(None);
    }
    let pending = |automatic: bool| -> Result<Option<(String, String)>> {
        let read = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?));
        if simulation {
            Ok(db.query_row(
                "SELECT q.id,h.simulation_target FROM jobs q JOIN thermal_handoffs h ON h.simulation=q.id
                 WHERE q.status='queued' AND q.target=''
                   AND ((?1 AND h.simulation_target='') OR h.simulation_target=?2)
                 ORDER BY q.created,q.id LIMIT 1",
                params![automatic, device],
                read,
            ).optional()?)
        } else {
            Ok(db
                .query_row(
                    "SELECT q.id,'' FROM jobs q JOIN thermal_handoffs h ON h.measurement=q.id
                 WHERE q.status='queued' AND q.target='' ORDER BY q.created,q.id LIMIT 1",
                    [],
                    read,
                )
                .optional()?)
        }
    };
    let Some((job, requested)) = pending(true)? else {
        return Ok(None);
    };
    let family = Some(if simulation {
        DeviceFamily::Windows
    } else {
        DeviceFamily::RaspberryPi
    });
    let requested = (!requested.is_empty()).then_some(requested.as_str());
    if match_device(db, &[operation], cutoff, requested, family)?.as_deref() == Some(device) {
        return Ok(Some(job));
    }
    if simulation
        && requested.is_none()
        && match_device(db, &[operation], cutoff, Some(device), family)?.is_some()
    {
        return Ok(pending(false)?.map(|(id, _)| id));
    }
    Ok(None)
}

pub(crate) fn advance(db: &Connection, simulation: &str, clock: f64) -> Result<()> {
    let next = db
        .query_row(
            "SELECT h.id,j.conversation,j.project
         FROM thermal_handoffs h JOIN jobs j ON j.id=h.simulation
         WHERE h.simulation=?1 AND h.measurement IS NULL AND j.status='done'",
            [simulation],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((handoff, conversation, project)) = next else {
        return Ok(());
    };
    let material = db
        .query_row(
            "SELECT o.material FROM job_outputs o
         JOIN material_versions v ON v.material=o.material AND v.revision=1 AND v.project=?2
         WHERE o.job=?1 AND v.name='thermal-prediction.json'",
            params![simulation, project],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .ok_or_else(|| Problem::conflict("仿真步骤没有提交接力所需的预测原件。"))?;
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,project)
         VALUES(?1,?2,?3,?4,'','research','','','','[]',?5)",
        params![id, format!("handoff:{handoff}:2"), conversation, clock, project],
    )?;
    db.execute(
        "INSERT INTO research_jobs(job,operation,material,revision) VALUES(?1,?2,?3,1)",
        params![id, MEASUREMENT, material],
    )?;
    db.execute(
        "UPDATE thermal_handoffs SET measurement=?1 WHERE id=?2",
        params![id, handoff],
    )?;
    Ok(())
}

pub(crate) fn retry(db: &Connection, original: &str, retry: &str) -> Result<()> {
    let updated = db.execute(
        "UPDATE thermal_handoffs SET simulation=?1 WHERE simulation=?2 AND measurement IS NULL",
        params![retry, original],
    )? + db.execute(
        "UPDATE thermal_handoffs SET measurement=?1 WHERE measurement=?2",
        params![retry, original],
    )?;
    if updated != 0 {
        db.execute("UPDATE jobs SET target='' WHERE id=?1", [retry])?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
