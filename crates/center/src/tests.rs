use std::io::{Cursor, Read, Seek, SeekFrom, Write};

use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::TempDir;
use uuid::Uuid;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::{
    auth::{Device, digest},
    dot, jobs, library, search,
    storage::{Blob, Store},
};

fn fixture() -> (TempDir, Store, Connection) {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let mut db = store.connect().unwrap();
    crate::model_settings::configure(
        &store,
        &mut db,
        &json!({"default":"minimax","models":{"minimax":"MiniMax-M4"}}),
    )
    .unwrap();
    (folder, store, db)
}

fn record_id() -> String {
    Uuid::new_v4().to_string()
}

#[test]
fn html_materials_are_readable_from_the_index_or_saved_original() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    library::create_project(&mut db, &json!({"id":project,"name":"扫描资料"})).unwrap();
    let material = record_id();
    let html = "<!doctype html><meta charset=gb18030><title>网页标题</title>
        <script>invisible_script</script><style>invisible_style</style>
        <h2>第五章</h2><p>习题 7 计算 19 &amp; 23。</p>";
    let (bytes, _, invalid) = encoding_rs::GB18030.encode(html);
    assert!(!invalid);
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"action":"upload","id":material,"name":"习题.HTML","data":STANDARD.encode(&bytes)}),
    )
    .unwrap();
    let job = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":job,"kind":"chat","project":project,"target":"worker","prompt":"查找习题"}),
    )
    .unwrap();
    let lease = jobs::claim(&store, &mut db, &worker, &json!({"caps":["minimax"]})).unwrap();
    let listed = library::tool(
        &store,
        &mut db,
        &worker,
        &json!({"id":job,"lease":lease["lease"],"tool":"find_materials","arguments":{"query":"第五章"}}),
    )
    .unwrap();
    assert_eq!(listed["files"][0]["id"], material);

    // Simulate a saved HTML material from before HTML text extraction was supported.
    db.execute("UPDATE materials SET extracted='' WHERE id=?1", [&material])
        .unwrap();
    db.execute(
        "UPDATE material_versions SET extracted='' WHERE material=?1",
        [&material],
    )
    .unwrap();
    let result = library::tool(
        &store,
        &mut db,
        &worker,
        &json!({"id":job,"lease":lease["lease"],"tool":"read_material",
               "arguments":{"id":material,"query":"习题 7"}}),
    )
    .unwrap();
    let text = result["text"].as_str().unwrap();
    assert!(text.contains("第五章") && text.contains("习题 7 计算 19 & 23。"));
    assert!(!text.contains("invisible_"));
    assert_eq!(result["sha"], digest(&bytes));
    assert_eq!(result["revision"], 1);
}

#[test]
fn deleting_a_project_checks_archived_conversations_and_the_material_trash() {
    use crate::project_history::associate;
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    let empty = record_id();
    for id in [&project, &empty] {
        library::create_project(&mut db, &json!({"id":id,"name":"旧项目"})).unwrap();
    }
    library::delete_empty_project(&mut db, &empty).unwrap();
    library::delete_empty_project(&mut db, &empty).unwrap();
    assert!(library::project_info(&db, &empty).is_err());

    let conversation = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":conversation,"kind":"chat","target":"worker",
               "project":project,"prompt":"应保留的对话"}),
    )
    .unwrap();
    let run = jobs::claim(&store, &mut db, &worker, &json!({"caps":["minimax"]})).unwrap();
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":conversation,"lease":run["lease"],"message":"原来的回复"}),
    )
    .unwrap();
    search::archive(&mut db, &conversation, &json!({"archived":true})).unwrap();
    let blocked = library::delete_empty_project(&mut db, &project).unwrap_err();
    assert_eq!(blocked.status, axum::http::StatusCode::CONFLICT);
    assert!(blocked.to_string().contains("还有 1 段归档对话"));
    associate(&mut db, &conversation, &json!({"project":null})).unwrap();

    let material = record_id();
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"id":material,"action":"upload","name":"旧资料.txt","data":STANDARD.encode("资料")}),
    )
    .unwrap();
    for (action, revision) in [("trash", 1), ("purge", 2)] {
        assert_eq!(
            library::delete_empty_project(&mut db, &project)
                .unwrap_err()
                .status,
            axum::http::StatusCode::CONFLICT
        );
        library::material_action(
            &store,
            &mut db,
            &project,
            &json!({"id":material,"action":action,"revision":revision}),
        )
        .unwrap();
    }
    library::delete_empty_project(&mut db, &project).unwrap();
    assert!(library::projects(&db).unwrap().is_empty());
    assert_eq!(
        search::conversation_project(&db, &conversation).unwrap(),
        Some(None)
    );
}

#[test]
fn deleting_a_project_waits_for_the_retry_and_ignores_its_replaced_run() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    let original = record_id();
    let retry = record_id();
    let caps = json!({"caps":["minimax"]});
    library::create_project(&mut db, &json!({"id":project,"name":"光电知识学习"})).unwrap();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":original,"kind":"chat","target":"worker","project":project,"prompt":"核对资料"}),
    )
    .unwrap();
    let abandoned = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(abandoned["id"], original);
    db.execute("UPDATE jobs SET touched=0 WHERE id=?1", [&original])
        .unwrap();
    jobs::retry(
        &store,
        &mut db,
        &original,
        &json!({"id":retry,"confirmed":true}),
    )
    .unwrap();

    crate::project_history::associate(&mut db, &original, &json!({"project":null})).unwrap();
    let blocked = library::delete_empty_project(&mut db, &project).unwrap_err();
    assert!(blocked.to_string().contains("还有 1 个排队或执行中的任务"));

    let run = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(run["id"], retry);
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":retry,"lease":run["lease"],"message":"资料已核对"}),
    )
    .unwrap();

    library::delete_empty_project(&mut db, &project).unwrap();
    assert!(library::project_info(&db, &project).is_err());
    assert_eq!(
        search::conversation_project(&db, &original).unwrap(),
        Some(None)
    );
    let statuses: (String, String) = db
        .query_row(
            "SELECT old.status,new.status FROM job_retries r
             JOIN jobs old ON old.id=r.original JOIN jobs new ON new.id=r.retry
             WHERE r.original=?1",
            [&original],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(statuses, ("running".into(), "done".into()));
}

#[test]
fn stopped_codex_conversations_can_move_out_of_a_project() {
    let (_folder, store, mut db) = fixture();
    let _worker = device(&store, "worker");
    let project = record_id();
    let conversation = record_id();
    library::create_project(&mut db, &json!({"id":project,"name":"旧项目"})).unwrap();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":conversation,"kind":"chat","target":"worker",
            "project":project,"prompt":"待停止的回复"}),
    )
    .unwrap();
    db.execute(
        "UPDATE jobs SET provider='codex' WHERE id=?1",
        [&conversation],
    )
    .unwrap();
    let independent = json!({"project":null});
    assert!(crate::project_history::associate(&mut db, &conversation, &independent).is_err());
    assert!(jobs::stop_reply(&mut db, &conversation, &crate::replies::Replies::new()).unwrap());
    crate::project_history::associate(&mut db, &conversation, &independent).unwrap();
    library::delete_empty_project(&mut db, &project).unwrap();
    assert_eq!(
        search::conversation_project(&db, &conversation).unwrap(),
        Some(None)
    );
}

#[test]
fn assistant_chat_can_pause_resume_and_receive_progress_in_place() {
    let (folder, store, mut db) = fixture();
    let worker = device(&store, "center");
    let caps = json!({"caps":["minimax"],"conversation_followup":true});
    let conversation = dot::assistant::CONVERSATION;
    for (index, id) in [record_id(), record_id()].iter().enumerate() {
        jobs::submit(
            &store,
            &mut db,
            json!({"id":id,"conversation":conversation,"kind":"chat",
                   "target":"center","provider":"minimax","prompt":"套餐价格还会有变化吗？"}),
        )
        .unwrap();
        let run = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
        jobs::finish(
            &store,
            &mut db,
            &worker,
            &json!({"id":id,"lease":run["lease"],"message":"新的价格还未公布。"}),
        )
        .unwrap();
        if index == 0 {
            let scheduled = json!(dot::followup::checks(&db, crate::storage::now(), 35.0).unwrap());
            assert_eq!(scheduled[0]["conversation"], conversation);
            assert_eq!(scheduled[0]["status"], "scheduled");
            dot::followup::set_paused(&mut db, conversation, &json!({"paused":true})).unwrap();
        }
    }
    drop(db);
    let mut db = Store::open(folder.path()).unwrap().connect().unwrap();
    let entries =
        |db: &Connection| json!(dot::followup::checks(db, crate::storage::now(), 35.0).unwrap());
    assert_eq!(entries(&db)[0]["status"], "paused");
    assert_eq!(entries(&db)[0]["next_check"], serde_json::Value::Null);
    for _ in 0..2 {
        dot::followup::set_paused(&mut db, conversation, &json!({"paused":false})).unwrap();
    }
    let resumed = entries(&db);
    assert_eq!(resumed.as_array().unwrap().len(), 1);
    assert_eq!(resumed[0]["status"], "scheduled");
    assert!(resumed[0]["next_check"].as_f64().unwrap() > crate::storage::now());
    db.execute(
        "UPDATE jobs SET not_before=?2 WHERE conversation=?1 AND kind='followup' AND status='queued'",
        params![conversation, crate::storage::now() - 1.0],
    )
    .unwrap();
    let check = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(check["kind"], "followup");
    let answer = "公告公布了新的套餐价格。";
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":check["id"],"lease":check["lease"],"followup":{
            "answer":answer,"url":"https://example.org/prices","title":"价格公告","quote":"周五起所有门店启用新价格"
        }}),
    )
    .unwrap();
    let state = state_json(&store, &mut db);
    assert_eq!(
        state["dot"],
        json!({"conversation":conversation,"unread":check["id"]})
    );
    let update = &state["jobs"][0];
    assert_eq!(update["conversation"], conversation);
    assert_eq!(update["message"], answer);
    assert_eq!(update["prompt"], "");
}

#[test]
fn alternate_retry_uses_an_online_capable_executor_for_portable_work() {
    let (_folder, store, mut db) = fixture();
    let center = device(&store, "center");
    let original = device(&store, "windows");
    let caps = json!({"caps":["minimax"]});
    jobs::claim(&store, &mut db, &center, &caps).unwrap();
    let id = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"prompt":"读一下记录","kind":"chat",
        "target":"windows","provider":"minimax","manage_files":false}),
    )
    .unwrap();
    let workspace = crate::workspaces::CONVERSATION_DIRECTORY;
    let run = jobs::claim(
        &store,
        &mut db,
        &original,
        &json!({"caps":["minimax"],"workspaces":[format!("workspace:{workspace}:当前对话")]}),
    )
    .unwrap();
    assert_eq!(run["workspace_id"], workspace);
    assert_eq!(run["conversation"], id);
    jobs::finish(
        &store,
        &mut db,
        &original,
        &json!({
            "id":id,"lease":run["lease"],"error":"连接失败","failure_code":"network",
        }),
    )
    .unwrap();
    let retry_id = record_id();
    let request = json!({"id":retry_id,"confirmed":true,"target":"auto"});
    assert_eq!(
        jobs::retry(&store, &mut db, &id, &request).unwrap()["id"],
        retry_id
    );
    assert_eq!(
        jobs::retry(&store, &mut db, &id, &request).unwrap()["id"],
        retry_id
    );
    let retry = jobs::claim(&store, &mut db, &center, &caps).unwrap();
    assert_eq!(retry["id"], retry_id);
    assert_eq!(retry["prompt"], "读一下记录");
    assert_eq!(retry["provider"], "minimax");
    assert!(
        jobs::claim(&store, &mut db, &original, &caps)
            .unwrap()
            .is_null()
    );

    let codex = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":codex,"prompt":"查已有会话","kind":"chat",
        "target":"windows","provider":"codex"}),
    )
    .expect_err("worker has no Codex");
    jobs::claim(&store, &mut db, &original, &json!({"caps":["codex"]})).unwrap();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":codex,"prompt":"查已有会话","kind":"chat",
        "target":"windows","provider":"codex"}),
    )
    .unwrap();
    let bound = jobs::claim(&store, &mut db, &original, &json!({"caps":["codex"]})).unwrap();
    jobs::finish(
        &store,
        &mut db,
        &original,
        &json!({"id":codex,"lease":bound["lease"],"error":"连接失败"}),
    )
    .unwrap();
    let error = jobs::retry(
        &store,
        &mut db,
        &codex,
        &json!({"id":record_id(),"confirmed":true,"target":"auto"}),
    )
    .unwrap_err();
    assert_eq!(error.status.as_u16(), 409);
    assert!(error.to_string().contains("原设备"));
}

#[test]
fn ordinary_conversation_followup_waits_and_returns_to_the_origin_after_restart() {
    let (folder, store, mut db) = fixture();
    let worker = device(&store, "center");
    let old_caps = json!({"caps":["minimax"]});
    let caps = json!({"caps":["minimax"],"conversation_followup":true});
    let conversation = record_id();
    let send = |db: &mut Connection, id: &str, conversation: &str, prompt: &str| {
        jobs::submit(
            &store, db,
            json!({"id":id,"conversation":conversation,"kind":"chat","target":"center","provider":"minimax","prompt":prompt}),
        ).unwrap();
    };
    let finish_chat = |db: &mut Connection, expected: &str, answer: &str| {
        let claimed = jobs::claim(&store, db, &worker, &caps).unwrap();
        assert_eq!(claimed["id"], expected);
        jobs::finish(
            &store,
            db,
            &worker,
            &json!({"id":expected,"lease":claimed["lease"],"message":answer}),
        )
        .unwrap();
        claimed
    };
    send(
        &mut db,
        &conversation,
        &conversation,
        "门店说明天才知道能不能用券，我先等等。",
    );
    finish_chat(&mut db, &conversation, "能否用券要等门店公开确认。");
    let (scheduled, delay): (String, f64) = db
        .query_row(
            "SELECT id,not_before-created FROM jobs WHERE followup_from=?1",
            [&conversation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(delay, 2700.0);
    assert!(
        jobs::claim(&store, &mut db, &worker, &caps)
            .unwrap()
            .is_null()
    );
    assert!(
        search::find(
            &mut db,
            search::Criteria {
                q: "recent_turns".to_owned(),
                project: None,
                limit: None,
                offset: None,
            }
        )
        .unwrap()["results"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let continuation = record_id();
    send(&mut db, &continuation, &conversation, "那我再等等。");
    finish_chat(&mut db, &continuation, "有了活动公告再决定是否前往。");
    assert_eq!(
        db.query_row("SELECT status FROM jobs WHERE id=?1", [&scheduled], |row| {
            row.get::<_, String>(0)
        })
        .unwrap(),
        "stopped"
    );
    let scheduled: String = db
        .query_row(
            "SELECT id FROM jobs WHERE followup_from=?1",
            [&continuation],
            |row| row.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE jobs SET not_before=?2 WHERE id=?1",
        params![scheduled, crate::storage::now() - 1.0],
    )
    .unwrap();
    drop(db);
    let mut db = Store::open(folder.path()).unwrap().connect().unwrap();
    assert!(
        jobs::claim(&store, &mut db, &worker, &old_caps)
            .unwrap()
            .is_null()
    );
    let greeting = record_id();
    send(&mut db, &greeting, &greeting, "你好");
    finish_chat(&mut db, &greeting, "你好。");
    assert!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE followup_from=?1)",
            [&greeting],
            |row| row.get::<_, bool>(0)
        )
        .unwrap()
    );

    let interrupted = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(interrupted["id"], scheduled);
    assert_eq!(interrupted["kind"], "followup");
    assert!(interrupted["project"].is_null() && interrupted["session"].is_null());
    let latest = interrupted["prompt"].as_str().unwrap();
    assert!(latest.contains("用券") && latest.contains("那我再等等。"));
    db.execute(
        "UPDATE jobs SET touched=?2 WHERE id=?1",
        params![scheduled, crate::storage::now() - 60.0],
    )
    .unwrap();
    let recovered = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_ne!(recovered["id"], scheduled);
    let report = json!({"answer":"门店优惠有了新公告，先确认这款样机的资格。",
        "url":"https://example.org/announcement","title":"公开活动公告","quote":"周五起参与门店有满额折扣"});
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":scheduled,"lease":interrupted["lease"],"followup":report}),
    )
    .unwrap();
    assert!(json!(dot::assistant::status(&db).unwrap())["unread"].is_null());
    let receipt = json!({"id":recovered["id"],"lease":recovered["lease"],"followup":report});
    jobs::finish(&store, &mut db, &worker, &receipt).unwrap();
    jobs::finish(&store, &mut db, &worker, &receipt).unwrap();
    let published = recovered["id"].as_str().unwrap();
    assert_eq!(
        json!(dot::assistant::status(&db).unwrap()),
        json!({"conversation":dot::assistant::CONVERSATION,"unread":published,"unread_conversation":conversation}),
    );
    let refs = json!(crate::references::for_job(&db, published).unwrap());
    assert_eq!(refs[0]["url"], "https://example.org/announcement");

    let next = record_id();
    send(&mut db, &next, &conversation, "我想确认优惠的截止时间。");
    let next_turn = finish_chat(&mut db, &next, "截止时间仍待确认。");
    let context = next_turn["context"].as_array().unwrap();
    assert!(context.iter().any(|message| {
        message["role"] == "assistant"
            && message["content"]
                .as_str()
                .unwrap()
                .contains("门店优惠有了新公告")
    }));
    assert!(
        !context
            .iter()
            .any(|message| message["role"] == "user" && message["content"] == "")
    );

    db.execute(
        "UPDATE jobs SET not_before=?2 WHERE followup_from=?1",
        params![next, crate::storage::now() - 1.0],
    )
    .unwrap();
    let in_flight = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(in_flight["kind"], "followup");
    search::archive(&mut db, &conversation, &json!({"archived":true})).unwrap();
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":in_flight["id"],"lease":in_flight["lease"],"followup":report}),
    )
    .unwrap();
    assert!(json!(dot::assistant::status(&db).unwrap())["unread"].is_null());
    assert_eq!(
        db.query_row("SELECT count(*) FROM dot_updates", [], |row| row
            .get::<_, u32>(0))
            .unwrap(),
        1
    );
}

#[test]
fn attachment_device_directions_require_a_complete_clause() {
    let (_folder, store, db) = fixture();
    device(&store, "rpi4b");
    device(&store, "lab-west-2");
    device(&store, "center");
    for (prompt, expected, command) in [
        (
            "请用树莓派4B把 PDF 转成 PNG。",
            "rpi4b",
            "把 PDF 转成 PNG。",
        ),
        (
            "把 PDF 转成 PNG，用树莓派执行。",
            "rpi4b",
            "把 PDF 转成 PNG",
        ),
        (
            "用 rpi4b 把 PDF 转成 PNG，交给树莓派4B。",
            "rpi4b",
            "把 PDF 转成 PNG",
        ),
        ("概括附件\n在 Lab-West-2 上处理。", "lab-west-2", "概括附件"),
        ("在树莓派上概括这份 PDF。", "rpi4b", "概括这份 PDF。"),
    ] {
        let addressed = crate::dispatch::addressed(&db, prompt).unwrap().unwrap();
        assert_eq!(addressed.device().unwrap(), expected, "{prompt}");
        assert_eq!(addressed.command, command, "{prompt}");
    }
    for prompt in [
        "用中心极限定理解释这份 PDF。",
        "用 Windows 版 Acrobat 解释这份 PDF。",
        "在 Windows 上的 Acrobat 里如何逐页导出？",
        "在树莓派上如何逐页导出",
        "在树莓派上把附件转成 PNG 有什么好处？",
        "概括这份 PDF，别用树莓派执行。",
        "概括这份 PDF，要求能在树莓派上运行。",
        "解释「把 PDF 转成 PNG，用树莓派执行。」",
        "解释这条指令：\n> 把 PDF 转成 PNG，用树莓派执行。",
        "解释这份 PDF，用 Python 执行。",
        "概括这份 PDF，用中心极限定理来解释。",
    ] {
        assert!(
            crate::dispatch::addressed(&db, prompt).unwrap().is_none(),
            "{prompt}"
        );
    }
    for (prompt, status) in [
        ("用树莓派或 lab-west-2 把 PDF 转成 PNG。", 409),
        ("概括附件，用 lab-west-2 或树莓派处理。", 409),
        ("用树莓派把 PDF 转成 PNG，交给 lab-west-2 执行。", 409),
        ("概括附件，交给 lab-west-2 执行，再说明做法。", 0),
        ("概括附件，用树莓派执行，用中心执行。", 409),
        ("概括附件，交给电脑执行。", 404),
        ("在设备 lab-east-2 上概括附件。", 404),
    ] {
        let addressed = crate::dispatch::addressed(&db, prompt).unwrap();
        if status == 0 {
            assert!(addressed.is_none(), "{prompt}");
        } else {
            assert_eq!(
                addressed.unwrap().device().unwrap_err().status.as_u16(),
                status,
                "{prompt}"
            );
        }
    }

    device(&store, "rpi-zero");
    let ambiguous = crate::dispatch::addressed(&db, "概括附件，用树莓派执行。")
        .unwrap()
        .unwrap();
    assert_eq!(ambiguous.device().unwrap_err().status.as_u16(), 409);
}

#[test]
fn attachment_model_directions_preserve_the_prompt_and_the_codex_device() {
    let (_folder, store, mut db) = fixture();
    let center = device(&store, "center");
    let worker = device(&store, "lab-west-2");
    let caps = json!({"caps":["minimax","codex"]});
    jobs::claim(&store, &mut db, &center, &caps).unwrap();
    jobs::claim(&store, &mut db, &worker, &caps).unwrap();

    let prompt = "概括附件，交给 lab-west-2 执行。";
    let attachment = json!({"name":"note.txt","data":"c2FtcGxl"});
    let id = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"kind":"chat","prompt":prompt,"provider":"minimax","attachment":attachment}),
    )
    .unwrap();
    assert!(
        jobs::claim(&store, &mut db, &center, &caps)
            .unwrap()
            .is_null()
    );
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(claim["id"], id);
    assert_eq!(claim["kind"], "chat");
    let claimed_prompt = claim["prompt"].as_str().unwrap();
    assert!(claimed_prompt.starts_with(prompt));
    assert!(claimed_prompt.ends_with("sample"));

    let conversation = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":conversation,"kind":"chat","prompt":"开始会话","provider":"codex","target":"center"}),
    )
    .unwrap();
    let followup = record_id();
    let mut next = json!({"id":followup,"kind":"chat","prompt":prompt,"provider":"codex",
        "target":"auto","conversation":conversation,"attachment":attachment});
    let conflict = jobs::submit(&store, &mut db, next.clone()).unwrap_err();
    assert_eq!(conflict.status.as_u16(), 409);
    assert!(conflict.to_string().contains("原执行设备"));

    next["target"] = json!("center");
    jobs::submit(&store, &mut db, next).unwrap();
    let state = state_json(&store, &mut db);
    let job = state["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == followup)
        .unwrap();
    assert_eq!(job["target"], "center");
    assert_eq!(job["prompt"], prompt);
}

#[test]
fn center_concurrent_conversations_keep_separate_leases_and_preserve_turn_order() {
    let (_folder, store, mut db) = fixture();
    let center = device(&store, "center");
    let caps = json!({"caps":["minimax"],"parallel_chat":true,"stop_reply":true});
    let submit = |db: &mut Connection, conversation: Option<&str>, prompt: &str| {
        let id = record_id();
        jobs::submit(
            &store,
            db,
            json!({"id":id,"kind":"chat","target":"center","provider":"minimax",
                "conversation":conversation,"prompt":prompt}),
        )
        .unwrap();
        id
    };
    let first = submit(&mut db, None, "第一段对话");
    let first_lease = jobs::claim(&store, &mut db, &center, &caps).unwrap();
    assert_eq!(first_lease["id"], first);
    assert_eq!(first_lease["parallel_chat"], true);

    let next_turn = submit(&mut db, Some(&first), "继续第一段对话");
    let second = submit(&mut db, None, "第二段对话");
    let after_stop = submit(&mut db, Some(&second), "停止后继续第二段对话");
    assert!(
        jobs::claim(&store, &mut db, &center, &json!({"caps":["minimax"]}))
            .unwrap()
            .is_null()
    );
    let second_lease = jobs::claim(&store, &mut db, &center, &caps).unwrap();
    assert_eq!(second_lease["id"], second);
    let mut parallel_leases = vec![
        (first.clone(), first_lease.clone()),
        (second.clone(), second_lease.clone()),
    ];
    for index in 3..=6 {
        let id = submit(&mut db, None, &format!("第 {index} 段对话"));
        let lease = jobs::claim(&store, &mut db, &center, &caps).unwrap();
        assert_eq!(lease["id"], id);
        parallel_leases.push((id, lease));
    }
    assert!(
        jobs::claim(&store, &mut db, &center, &caps)
            .unwrap()
            .is_null()
    );

    for (id, lease) in parallel_leases {
        let pulse = json!({"id":id,"lease":lease["lease"],"wait_for_stop":true});
        assert_eq!(
            jobs::pulse(&mut db, &center, &pulse).unwrap()["active"],
            true
        );
    }
    assert!(jobs::stop_reply(&mut db, &second, &crate::replies::Replies::new()).unwrap());
    assert!(
        jobs::claim(&store, &mut db, &center, &caps)
            .unwrap()
            .is_null()
    );
    let independent = submit(&mut db, None, "停止期间开始独立对话");
    assert_eq!(
        jobs::claim(&store, &mut db, &center, &caps).unwrap()["id"],
        independent
    );
    let stopped = json!({"id":second,"lease":second_lease["lease"],"wait_for_stop":true});
    assert_eq!(
        jobs::pulse(&mut db, &center, &stopped).unwrap()["stopped"],
        true
    );
    // The worker acknowledges cancellation using the same durable receipt path.
    jobs::finish(&store, &mut db, &center, &stopped).unwrap();
    assert_eq!(
        jobs::claim(&store, &mut db, &center, &caps).unwrap()["id"],
        after_stop
    );

    jobs::finish(
        &store,
        &mut db,
        &center,
        &json!({"id":first,"lease":first_lease["lease"],"message":"最初的回答"}),
    )
    .unwrap();
    let follow = jobs::claim(&store, &mut db, &center, &caps).unwrap();
    assert_eq!(follow["id"], next_turn);
    assert_eq!(
        follow["context"],
        json!([
            {"role":"user","content":"第一段对话"},
            {"role":"assistant","content":"最初的回答"}
        ])
    );
}

#[tokio::test]
async fn one_chat_keeps_order_and_reads_each_attachment_in_its_own_conversation() {
    use crate::attachments::reader;
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    library::create_project(&mut db, &json!({"id":project,"name":"实验数据"})).unwrap();
    let id = record_id();
    let extra = record_id();
    let photo = record_id();
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aVm0AAAAASUVORK5CYII=").unwrap();
    let body = json!({
        "kind":"chat","id":id,"project":project,"target":"worker","prompt":"按顺序读文件",
        "attachment":{"name":"同名.txt","data":STANDARD.encode("FIRST-021")},
        "additional_attachments":[
            {"id":extra,"name":"同名.txt","data":STANDARD.encode("SECOND-569")},
            {"id":photo,"name":"照片.png","data":STANDARD.encode(&png)}
        ]
    });
    jobs::submit(&store, &mut db, body.clone()).unwrap();
    jobs::submit(&store, &mut db, body.clone()).unwrap();
    let mut collision = body;
    collision["id"] = json!(record_id());
    collision["attachment"]["data"] = json!(STANDARD.encode("COLLIDING"));
    let rejected = jobs::submit(&store, &mut db, collision).unwrap_err();
    assert_eq!(rejected.status.as_u16(), 409);
    let snapshot = state_json(&store, &mut db);
    assert_eq!(snapshot["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["materials"].as_array().unwrap().len(), 3);
    let batch = &snapshot["jobs"][0]["extra_attachments"];
    assert_eq!(batch[0]["id"], extra);
    assert_eq!(batch[1]["id"], photo);
    assert_eq!(jobs::attachment_text(&db, &extra).unwrap(), "SECOND-569");

    let lease = jobs::claim(
        &store,
        &mut db,
        &worker,
        &json!({
            "caps":["minimax"],"literal_chat":true,"attachment_reads":true,"chat_images":true
        }),
    )
    .unwrap();
    let order: Vec<_> = lease["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .take(3)
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, [&id, &extra, &photo]);
    assert_eq!(lease["image"]["mime"], "image/png");
    let request = json!({"id":id,"lease":lease["lease"],"arguments":{"id":extra}});
    assert_eq!(lease["attachments"][0]["scope"], "current");
    let details = reader::tool(&store, worker.clone(), request.clone())
        .await
        .unwrap();
    assert_eq!(details["text"], "SECOND-569");
    let image = jobs::leased_input(&store, &mut db, &worker, &request).unwrap();
    assert_eq!(image.name, "照片.png");
    assert_eq!(image.length, png.len() as u64);

    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":id,"lease":lease["lease"],"message":"完成"}),
    )
    .unwrap();
    let other = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":other,"target":"worker","kind":"chat","prompt":"独立对话"}),
    )
    .unwrap();
    let other_lease = jobs::claim(&store, &mut db, &worker, &json!({"caps":["minimax"]})).unwrap();
    let rejected = reader::tool(
        &store,
        worker,
        json!({
            "id":other,"lease":other_lease["lease"],"arguments":{"id":extra}
        }),
    )
    .await
    .unwrap();
    assert!(rejected["error"].is_string());
}

#[test]
fn archived_attachment_can_be_quoted_without_expanding_a_running_lease() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    let other = record_id();
    for (id, name) in [(&project, "项目"), (&other, "复核")] {
        library::create_project(&mut db, &json!({"id":id,"name":name})).unwrap();
    }
    let id = record_id();
    let content = "标定文件的温度是 35°C。";
    let caps = json!({"caps":["minimax"]});
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"target":"worker","kind":"chat","prompt":"核对标定附件",
        "attachment":{"name":"标定.md","data":STANDARD.encode(content)}}),
    )
    .unwrap();
    let active = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert!(active["prompt"].as_str().unwrap().contains(content));
    assert!(active["pdf"].is_null());
    let original = jobs::attachment(&store, &db, &id).unwrap();
    let Blob::Disk(mut file) = original.blob else {
        panic!("expected an original file")
    };
    let mut saved = String::new();
    file.read_to_string(&mut saved).unwrap();
    assert_eq!(saved, content);
    crate::project_history::associate(&mut db, &id, &json!({"project":project})).unwrap();
    let request = json!({"id":id,"lease":active["lease"],"tool":"find_materials","arguments":{}});
    assert_eq!(
        library::tool(&store, &mut db, &worker, &request)
            .unwrap_err()
            .status
            .as_u16(),
        403
    );
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":id,"lease":active["lease"],"message":"已核对"}),
    )
    .unwrap();
    search::archive(&mut db, &id, &json!({"archived":true})).unwrap();
    let found = search::find(
        &mut db,
        search::Criteria {
            q: "35°C".into(),
            project: None,
            limit: None,
            offset: None,
        },
    )
    .unwrap();
    let hit = &found["results"][0];
    assert_eq!(hit["id"], id);
    assert_eq!(hit["archived"], true);
    let next = record_id();
    let mut request = json!({"id":next,"target":"worker","kind":"chat","project":other,"prompt":"复核原先的温度",
        "references":[{"kind":"chat","id":id,"excerpt":"不在原文中的片段"}]});
    assert_eq!(
        jobs::submit(&store, &mut db, request.clone())
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    request["references"][0]["excerpt"] = hit["excerpt"].clone();
    jobs::submit(&store, &mut db, request).unwrap();
    let quote = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert!(quote["prompt"].as_str().unwrap().contains(content));
    let state = state_json(&store, &mut db);
    assert_eq!(state["jobs"][0]["references"][0]["project"], project);
    assert_eq!(
        state["jobs"][1]["attachment_sha256"],
        digest(content.as_bytes())
    );
}

#[test]
fn a_confirmed_retry_disarms_the_previous_output_and_pulse() {
    let (folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    library::create_project(&mut db, &json!({"id":project,"name":"设备复测"})).unwrap();
    let id = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"kind":"research","operation":"node-info",
        "prompt":"验证原件回报","project":project,"target":"worker"}),
    )
    .unwrap();
    let caps = json!({"caps":["node-info"],"streamed_inputs":true});
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    let lease = claim["lease"].as_str().unwrap();
    let staged = jobs::stage_output(
        &store,
        &mut db,
        &worker,
        &id,
        lease,
        store.stage(b"old").unwrap(),
    )
    .unwrap();
    db.execute("UPDATE jobs SET touched=0 WHERE id=?1", [&id])
        .unwrap();
    let next = record_id();
    let confirmation = json!({"id":next,"confirmed":true});
    jobs::retry(&store, &mut db, &id, &confirmation).unwrap();
    assert_eq!(
        jobs::retry(&store, &mut db, &id, &confirmation).unwrap()["id"],
        next
    );
    let previous = json!({"id":id,"lease":lease,"message":"迟到的结果",
        "output":{"name":"note.txt","sha":staged["sha"],"bytes":staged["bytes"]}});
    jobs::pulse(&mut db, &worker, &previous).unwrap();
    jobs::finish(&store, &mut db, &worker, &previous).unwrap();
    assert!(library::inventory(&db).unwrap().is_empty());
    assert!(!jobs::authorize_output(&db, &worker, &id, lease).unwrap());
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(claim["id"], next);
    let lease = claim["lease"].as_str().unwrap();
    let staged = jobs::stage_output(
        &store,
        &mut db,
        &worker,
        &next,
        lease,
        store.stage(b"new").unwrap(),
    )
    .unwrap();
    drop(db);
    let store = Store::open(folder.path()).unwrap();
    let mut db = store.connect().unwrap();
    let outcome = json!({"id":next,"lease":lease,"message":"确认重跑的结果",
        "output":{"name":"note.txt","sha":staged["sha"],"bytes":staged["bytes"]}});
    jobs::finish(&store, &mut db, &worker, &outcome).unwrap();
    jobs::finish(&store, &mut db, &worker, &outcome).unwrap();
    assert!(library::inventory(&db).unwrap().is_empty());
    let state = state_json(&store, &mut db);
    let jobs = state["jobs"].as_array().unwrap();
    let completed = jobs.iter().find(|row| row["id"] == next).unwrap();
    assert_eq!(completed["outputs"].as_array().unwrap().len(), 1);
    assert_eq!(completed["outputs"][0]["sha"], staged["sha"]);
    let superseded = jobs.iter().find(|row| row["id"] == id).unwrap();
    assert!(superseded["outputs"].as_array().unwrap().is_empty());
}

#[test]
fn chat_image_uses_the_active_lease_and_old_workers_fail_visibly() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let foreign = device(&store, "foreign");
    let id = record_id();
    let png = STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+XfgsAAAAASUVORK5CYII=")
        .unwrap();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"kind":"chat","target":"worker","provider":"minimax","prompt":"请看图片",
            "attachment":{"name":"photo.png","data":STANDARD.encode(&png)}}),
    )
    .unwrap();
    let old = jobs::claim(&store, &mut db, &worker, &json!({"caps":["minimax"]})).unwrap();
    assert!(old.is_null());
    let status: String = db
        .query_row("SELECT status FROM jobs WHERE id=?1", [&id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(status, "error");
    let retry = record_id();
    jobs::retry(&store, &mut db, &id, &json!({"id":retry,"confirmed":true})).unwrap();
    let claim = jobs::claim(
        &store,
        &mut db,
        &worker,
        &json!({"caps":["minimax"],"chat_images":true}),
    )
    .unwrap();
    assert_eq!(claim["id"], retry);
    assert_eq!(claim["prompt"], "请看图片");
    assert_eq!(
        claim["image"],
        json!({"mime":"image/png","sha":digest(&png),"bytes":png.len()})
    );
    let lease = json!({"id":retry,"lease":claim["lease"]});
    for (device, request) in [
        (&foreign, lease.clone()),
        (&worker, json!({"id":retry,"lease":"wrong"})),
    ] {
        assert_eq!(
            jobs::leased_input(&store, &mut db, device, &request)
                .err()
                .unwrap()
                .status
                .as_u16(),
            403
        );
    }
    let file = jobs::leased_input(&store, &mut db, &worker, &lease).unwrap();
    let Blob::Disk(mut original) = file.blob else {
        panic!("expected saved image");
    };
    let mut data = Vec::new();
    original.read_to_end(&mut data).unwrap();
    assert_eq!(data, png);
}

#[test]
fn streamed_research_lease_binds_exact_active_version_without_granting_worker_history() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let foreign = device(&store, "foreign");
    let project = record_id();
    let material = record_id();
    library::create_project(&mut db, &json!({"id":project,"name":"接力"})).unwrap();
    for (action, data) in [("upload", b"version one"), ("replace", b"version two")] {
        library::material_action(
            &store,
            &mut db,
            &project,
            &json!({"id":material,"name":"samples.txt","revision":1,
            "action":action,"data":STANDARD.encode(data)}),
        )
        .unwrap();
    }
    let id = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"kind":"research","project":project,"target":"worker",
        "operation":"storage-store","material":material,"revision":1,"prompt":"存原始版本"}),
    )
    .unwrap();
    let claim = jobs::claim(
        &store,
        &mut db,
        &worker,
        &json!({"caps":["storage-store"],"streamed_inputs":true}),
    )
    .unwrap();
    let input = &claim["research"]["input"];
    assert_eq!(input["sha"], digest(b"version one"));
    assert!(input["data"].is_null());
    let request = json!({"id":id,"lease":claim["lease"],"revision":2});
    assert_eq!(
        crate::jobs::leased_input(&store, &mut db, &foreign, &request)
            .err()
            .unwrap()
            .status
            .as_u16(),
        403
    );
    let file = crate::jobs::leased_input(&store, &mut db, &worker, &request).unwrap();
    let Blob::Disk(mut original) = file.blob else {
        panic!("expected saved input")
    };
    let mut data = Vec::new();
    original.read_to_end(&mut data).unwrap();
    assert_eq!(data, b"version one");
    assert_eq!(
        crate::project_history::history(&db, &project, &material).unwrap()["uses"][0]["revision"],
        1
    );
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"id":material,"action":"trash","revision":2}),
    )
    .unwrap();
    assert_eq!(
        crate::jobs::leased_input(&store, &mut db, &worker, &request)
            .err()
            .unwrap()
            .status
            .as_u16(),
        404
    );
    assert!(crate::project_history::version(&store, &db, &project, &material, 1).is_ok());
}

#[test]
fn dot_reviews_existing_project_evidence_and_deduplicates_formatted_copies() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let project = record_id();
    let material = record_id();
    let text = "星点漂移源自跟踪轴的间隙。";
    library::create_project(&mut db, &json!({"id":project,"name":"观测"})).unwrap();
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"id":material,"action":"upload","name":"测量.txt",
        "data":STANDARD.encode(text)}),
    )
    .unwrap();
    dot::learn(&db, &project, "请问，如何降低星点漂移？", "").unwrap();
    dot::review_project(&mut db).unwrap();
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"id":record_id(),"action":"upload","name":"副本.txt",
        "data":STANDARD.encode("星点漂移，源自跟踪轴的间隙 ！")}),
    )
    .unwrap();
    let state = state_json(&store, &mut db);
    let notices = state["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["phrase"], "星点漂移");
    assert_eq!(notices[0]["material"], material);
    assert_eq!(notices[0]["source_revision"], 1);
    assert_eq!(notices[0]["source_offset"], 0);
    assert_eq!(notices[0]["sha"], digest(text.as_bytes()));
}

#[test]
fn dot_finds_existing_measurements_that_use_the_observation_vocabulary() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let project = record_id();
    let measurement = record_id();
    let text = "本次复测。\n恒星像的质心在十分钟内移动了 1.3 像素。";
    library::create_project(&mut db, &json!({"id":project,"name":"观测"})).unwrap();
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"id":measurement,"action":"upload","name":"复测.txt","data":STANDARD.encode(text)}),
    )
    .unwrap();
    dot::create_watch(&mut db, &project, &json!({"phrase":"星点漂移"})).unwrap();
    dot::review_project(&mut db).unwrap();

    let state = state_json(&store, &mut db);
    let [notice] = state["notices"].as_array().unwrap().as_slice() else {
        panic!("expected one measurement");
    };
    assert_eq!(notice["material"], measurement);
    assert_eq!(notice["source_revision"], 1);
    assert_eq!(notice["source_offset"], 6);
    assert_eq!(notice["excerpt"], "恒星像的质心在十分钟内移动了 1.3 像素。");
}

#[test]
fn explicit_codex_session_is_reserved_before_dispatch_and_kept_when_quota_stops() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let session = record_id();
    let id = record_id();
    let other = record_id();
    let request = json!({"id":id,"kind":"chat","provider":"codex","target":"worker","session":session,"prompt":"继续工作"});
    jobs::submit(&store, &mut db, request.clone()).unwrap();
    let mut duplicate = request;
    duplicate["id"] = json!(other);
    assert_eq!(
        jobs::submit(&store, &mut db, duplicate)
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    let claim = jobs::claim(&store, &mut db, &worker, &json!({"caps":["codex"]})).unwrap();
    assert_eq!(claim["session"], session);
    jobs::finish(&store,&mut db,&worker,&json!({"id":id,"lease":claim["lease"],"error":"本轮配额受限",
        "failure_code":"rate_limit","request_attempted":true,"session":session,"workspace":"fixture"})).unwrap();
    let job = &state_json(&store, &mut db)["jobs"][0];
    assert_eq!(job["session"], session);
    assert_eq!(job["billing_source"], "chatgpt_subscription");
    assert_eq!(job["failure_code"], "rate_limit");
    assert_eq!(job["request_node"], "worker");
}

#[test]
fn stopping_queued_and_streaming_chat_preserves_only_published_text() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "center");
    let replies = crate::replies::Replies::new();
    let caps = json!({"caps":["minimax"],"live_replies":true,"stop_reply":true});
    let conversation = record_id();
    let running = record_id();
    let submit = |db: &mut Connection, id: &str, prompt: &str| {
        jobs::submit(
            &store,
            db,
            json!({"id":id,"conversation":conversation,"kind":"chat","target":"center",
                   "provider":"minimax","prompt":prompt}),
        )
        .unwrap();
    };
    submit(&mut db, &conversation, "排队时停止");
    assert!(jobs::stop_reply(&mut db, &conversation, &replies).unwrap());
    assert!(
        jobs::claim(&store, &mut db, &worker, &caps)
            .unwrap()
            .is_null()
    );

    submit(&mut db, &running, "输出时停止");
    let request = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(request["id"], running);
    assert_eq!(request["stop_reply"], true);
    let lease = json!({"id":running,"lease":request["lease"],"wait_for_stop":true});
    assert_eq!(
        jobs::pulse(&mut db, &worker, &lease).unwrap()["active"],
        true
    );
    for delta in [
        json!({"sequence":1,"text":"","reasoning":"正在思考"}),
        json!({"sequence":2,"text":"保留这段"}),
        json!({"sequence":3,"offset":12,"text":"回复"}),
    ] {
        replies
            .publish(running.clone(), serde_json::from_value(delta).unwrap())
            .unwrap();
    }
    assert!(jobs::stop_reply(&mut db, &running, &replies).unwrap());
    replies.refresh(Some(&running));
    assert!(jobs::stop_reply(&mut db, &running, &replies).unwrap());
    assert_eq!(
        jobs::pulse(&mut db, &worker, &lease).unwrap()["stopped"],
        true
    );
    let mut wrong_lease = lease.clone();
    wrong_lease["lease"] = json!("not-the-lease");
    assert_eq!(
        jobs::pulse(&mut db, &worker, &wrong_lease).unwrap()["stopped"],
        false
    );
    assert!(jobs::live_job(&db, &worker, &lease).is_err());
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":running,"lease":request["lease"],"message":"迟到的模型结果"}),
    )
    .unwrap();

    let state = state_json(&store, &mut db);
    let jobs = state["jobs"].as_array().unwrap();
    let stopped = jobs.iter().find(|job| job["id"] == running).unwrap();
    assert_eq!(stopped["status"], "stopped");
    assert_eq!(stopped["message"], "保留这段回复");
    submit(&mut db, &record_id(), "接着说");
    let next = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(next["prompt"], "接着说");
    assert_eq!(next["context"][1]["content"], "保留这段回复");
}

fn device(store: &Store, id: &str) -> Device {
    let token = crate::auth::token::<32>().unwrap();
    store.pair(id, &token).unwrap();
    Device {
        id: id.into(),
        hash: digest(token.as_bytes()),
    }
}

#[test]
fn late_outcome_survives_restart_and_commits_once() {
    let (folder, store, mut db) = fixture();
    let primary = device(&store, "worker");
    let foreign = device(&store, "other");
    let id = record_id();
    let request = json!({"id":id,"kind":"chat","prompt":"设备运行","target":"worker"});
    let created = jobs::submit(&store, &mut db, request.clone()).unwrap();
    assert_eq!(jobs::submit(&store, &mut db, request).unwrap(), created);
    let caps = json!({"caps":["minimax"]});
    let job = jobs::claim(&store, &mut db, &primary, &caps).unwrap();
    assert_eq!(job["id"], id);
    assert_eq!(
        jobs::claim(&store, &mut db, &foreign, &caps).unwrap(),
        serde_json::Value::Null
    );
    db.execute("UPDATE jobs SET touched=0 WHERE id=?1", [&id])
        .unwrap();
    drop(db);
    let store = Store::open(folder.path()).unwrap();
    let mut db = store.connect().unwrap();
    assert_eq!(
        state_json(&store, &mut db)["jobs"][0]["status"],
        "uncertain"
    );
    let outcome =
        json!({"id":id,"lease":job["lease"],"message":"结果","provider_request":"fixture-receipt"});
    assert_eq!(
        jobs::finish(&store, &mut db, &foreign, &outcome)
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    jobs::finish(&store, &mut db, &primary, &outcome).unwrap();
    let later = json!({"id":id,"lease":job["lease"],"message":"第二次结果"});
    jobs::finish(&store, &mut db, &primary, &later).unwrap();
    let state = state_json(&store, &mut db);
    assert_eq!(state["jobs"][0]["message"], "结果");
    assert_eq!(state["jobs"][0]["provider_request"], "fixture-receipt");
    store.revoke("worker").unwrap();
    assert_eq!(
        jobs::claim(&store, &mut db, &primary, &caps)
            .unwrap_err()
            .status
            .as_u16(),
        401
    );
}

#[test]
fn purge_preserves_the_other_project_copy_and_legacy_original() {
    let (_folder, store, mut db) = fixture();
    let first = record_id();
    let second = record_id();
    for id in [&first, &second] {
        library::create_project(&mut db, &json!({"id":id,"name":"材料"})).unwrap();
    }
    let material = record_id();
    let other = record_id();
    let sample = "共同原件".as_bytes();
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, sample);
    for (project, id) in [(&first, &material), (&second, &other)] {
        let input = json!({"action":"upload","id":id,"name":"指标.txt","data":encoded});
        library::material_action(&store, &mut db, project, &input).unwrap();
    }
    library::material_action(
        &store,
        &mut db,
        &first,
        &json!({"action":"trash","id":material,"revision":1}),
    )
    .unwrap();
    library::material_action(
        &store,
        &mut db,
        &first,
        &json!({"action":"purge","id":material,"revision":2}),
    )
    .unwrap();
    assert_eq!(
        library::download(&store, &db, &first, &material)
            .err()
            .unwrap()
            .status
            .as_u16(),
        404
    );
    let original = library::download(&store, &db, &second, &other).unwrap();
    let Blob::Disk(mut file) = original.blob else {
        panic!("expected a disk blob")
    };
    let mut data = Vec::new();
    file.read_to_end(&mut data).unwrap();
    assert_eq!(data, sample);
    let legacy = record_id();
    db.execute("INSERT INTO materials(id,project,original_name,name,sha,bytes,body,extracted,actor,created)
        VALUES (?1,?2,'legacy.txt','legacy.txt',?3,?4,?5,'旧资料','本人',1)",
        params![legacy,second,digest(sample),sample.len() as i64,sample]).unwrap();
    let original = library::download(&store, &db, &second, &legacy).unwrap();
    assert!(matches!(original.blob, Blob::Legacy(bytes) if bytes == sample));
}

#[test]
fn project_lease_keeps_ai_outputs_in_chat_until_the_owner_saves_them() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let other = device(&store, "other");
    let project = record_id();
    let other_project = record_id();
    for project in [&project, &other_project] {
        library::create_project(&mut db, &json!({"id":project,"name":"项目"})).unwrap();
    }
    let id = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"kind":"chat","prompt":"更新项目","project":project,"target":"worker",
               "manage_files":true}),
    )
    .unwrap();
    let job = jobs::claim(&store, &mut db, &worker, &json!({"caps":["minimax"]})).unwrap();
    let note = json!({"id":id,"lease":job["lease"],"tool":"save_note","call_id":"123","arguments":{"text":"资料","name":"笔记"}});
    assert_eq!(
        library::tool(&store, &mut db, &other, &note)
            .unwrap_err()
            .status
            .as_u16(),
        403
    );
    let created = library::tool(&store, &mut db, &worker, &note).unwrap();
    assert_eq!(
        library::tool(&store, &mut db, &worker, &note).unwrap(),
        created
    );
    assert_eq!(created["status"], "pending");
    assert!(library::inventory(&db).unwrap().is_empty());
    let original = created["id"].as_str().unwrap();
    assert_eq!(
        state_json(&store, &mut db)["jobs"][0]["outputs"][0]["id"],
        original
    );
    library::set_access(&db, &project, &json!({"ai_write":false})).unwrap();
    let rename = json!({"id":id,"lease":job["lease"],"tool":"rename_material","call_id":"456",
        "arguments":{"id":original,"revision":1,"name":"新名.md"}});
    assert_eq!(
        library::tool(&store, &mut db, &worker, &rename)
            .unwrap_err()
            .status
            .as_u16(),
        403
    );
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":id,"lease":job["lease"],"message":"更新内容\n\n第二段"}),
    )
    .unwrap();
    let save = json!({"job":id,"part":original});
    assert_eq!(
        library::chat_materials::save(&store, &mut db, &other_project, &save)
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    let selected = library::chat_materials::save(&store, &mut db, &project, &save).unwrap();
    assert_eq!(
        library::chat_materials::save(&store, &mut db, &project, &save).unwrap(),
        selected
    );
    assert_ne!(selected["id"], original);
    let saved_id = selected["id"].as_str().unwrap();
    assert_eq!(
        crate::project_history::history(&db, &project, saved_id).unwrap()["produced_by"][0]["job"],
        id
    );
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"action":"trash","id":saved_id,"revision":1}),
    )
    .unwrap();
    library::material_action(
        &store,
        &mut db,
        &project,
        &json!({"action":"purge","id":saved_id,"revision":2}),
    )
    .unwrap();
    let item = crate::project_history::version(&store, &db, &project, original, 1).unwrap();
    let Blob::Disk(mut file) = item.blob else {
        panic!("expected a disk blob")
    };
    let mut body = String::new();
    file.read_to_string(&mut body).unwrap();
    assert_eq!(body, "资料");
}

#[test]
fn stored_zip_exposes_the_same_page_bytes_and_digest() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "pdf");
    let id = record_id();
    let fixture = include_bytes!("../../../tests/two-pages.pdf");
    jobs::submit(&store, &mut db, json!({"id":id,"kind":"pdf","target":"pdf","prompt":"转换","filename":"测试.pdf","pdf":STANDARD.encode(fixture)})).unwrap();
    let job = jobs::claim(&store, &mut db, &worker, &json!({"caps":["pdf"]})).unwrap();
    assert_eq!(job["pdf"], STANDARD.encode(fixture));
    let page = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aVm0AAAAASUVORK5CYII=").unwrap();
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("page-0001.png", options).unwrap();
    writer.write_all(&page).unwrap();
    let archive = writer.finish().unwrap().into_inner();
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":id,"lease":job["lease"],"message":"完成","zip":STANDARD.encode(&archive)}),
    )
    .unwrap();
    let object = jobs::artifact(&store, &db, &id, "page-0001.png".to_owned()).unwrap();
    let Blob::Disk(mut file) = object.blob else {
        panic!("expected a disk blob")
    };
    file.seek(SeekFrom::Start(object.start)).unwrap();
    let mut bytes = Vec::new();
    file.take(object.length).read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, page);
    assert_eq!(
        state_json(&store, &mut db)["jobs"][0]["result_sha256"],
        digest(&archive)
    );
}

#[test]
fn project_watch_deduplicates_sources_and_preserves_archive_on_restart() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (folder, store, mut db) = fixture();
    let project = record_id();
    let other = record_id();
    for id in [&project, &other] {
        library::create_project(&mut db, &json!({"id":id,"name":"项目"})).unwrap();
    }
    let watch = json!({"phrase":"温控基线"});
    let saved = dot::create_watch(&mut db, &project, &watch).unwrap();
    assert_eq!(dot::create_watch(&mut db, &project, &watch).unwrap(), saved);

    let upload = |db: &mut Connection, project: &str, id: &str, name: &str, text: &str| {
        library::material_action(
            &store,
            db,
            project,
            &json!({"id":id,"action":"upload","name":name,"data":STANDARD.encode(text)}),
        )
        .unwrap();
    };
    let first = record_id();
    let evidence = "更新温控基线到 45 摄氏度。中文内容";
    upload(&mut db, &other, &record_id(), "非本项目.txt", evidence);
    upload(&mut db, &project, &record_id(), "无关.txt", "会议纪要");
    assert!(dot::notices(&db).unwrap().is_empty());
    upload(&mut db, &project, &first, "实测记录.md", evidence);
    upload(&mut db, &project, &record_id(), "重复资料.md", evidence);
    let state = state_json(&store, &mut db);
    let notices = state["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["material"], first);
    assert_eq!(notices[0]["name"], "实测记录.md");
    assert_eq!(notices[0]["sha"], digest(evidence.as_bytes()));
    assert_eq!(notices[0]["excerpt"], evidence);

    let id = notices[0]["id"].as_str().unwrap();
    dot::set_archive(&db, id, &json!({"archived":true})).unwrap();
    upload(&mut db, &project, &record_id(), "归档后的副本.md", evidence);
    drop(db);
    let store = Store::open(folder.path()).unwrap();
    let mut db = store.connect().unwrap();
    let state = state_json(&store, &mut db);
    assert_eq!(state["notices"].as_array().unwrap().len(), 1);
    assert_eq!(state["notices"][0]["archived"], true);
    dot::set_archive(&db, id, &json!({"archived":false})).unwrap();
    assert_eq!(state_json(&store, &mut db)["notices"][0]["archived"], false);
}

#[test]
fn historical_search_preserves_scope_source_and_conversation_archive() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    let foreign = record_id();
    for id in [&project, &foreign] {
        library::create_project(&mut db, &json!({"id":id,"name":"项目"})).unwrap();
    }
    dot::create_watch(&mut db, &project, &json!({"phrase":"巡检"})).unwrap();
    let id = record_id();
    let material = record_id();
    let evidence = "巡检记录，所有设备运转正常。";
    for (project, id) in [(&project, &material), (&foreign, &record_id())] {
        library::material_action(
            &store,
            &mut db,
            project,
            &json!({"action":"upload","id":id,"name":"实测.md","data":STANDARD.encode(evidence)}),
        )
        .unwrap();
    }
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"kind":"chat","prompt":"今天的结果","project":project,"target":"worker"}),
    )
    .unwrap();
    let claim = jobs::claim(&store, &mut db, &worker, &json!({"caps":["minimax"]})).unwrap();
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({"id":id,"lease":claim["lease"],"message":"已完成巡检。"}),
    )
    .unwrap();
    search::archive(&mut db, &id, &json!({"archived":true})).unwrap();
    drop(db);

    let store = Store::open(folder.path()).unwrap();
    let mut db = store.connect().unwrap();
    let state = state_json(&store, &mut db);
    assert_eq!(
        state["conversations"][0],
        json!({"id":id,"project":project,"archived":true})
    );
    assert_eq!(state["jobs"][0]["archived"], true);
    let criteria = |limit, offset| search::Criteria {
        q: "巡检".into(),
        project: Some(project.clone()),
        limit: Some(limit),
        offset,
    };
    let page = search::find(&mut db, criteria(1, None)).unwrap();
    assert_eq!(page["next_offset"], 1);
    assert_eq!(page["results"][0]["id"], id);
    assert_eq!(page["results"][0]["excerpt"], "已完成巡检。");
    assert_eq!(page["results"][0]["archived"], true);
    let page = search::find(&mut db, criteria(50, Some(1))).unwrap();
    let remaining = page["results"].as_array().unwrap();
    assert_eq!(remaining.len(), 2);
    assert_eq!(page["next_offset"], serde_json::Value::Null);
    let source_sha = digest(evidence.as_bytes());
    assert!(
        remaining
            .iter()
            .all(|entry| entry["material"] == material && entry["sha"] == source_sha)
    );
    search::archive(&mut db, &id, &json!({"archived":false})).unwrap();
    assert_eq!(state_json(&store, &mut db)["jobs"][0]["archived"], false);
}

#[test]
fn conversation_move_keeps_archived_identity_and_original_job_scope() {
    use crate::project_history::associate;
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    let other = record_id();
    for id in [&project, &other] {
        library::create_project(&mut db, &json!({"id":id,"name":"测试项目"})).unwrap();
    }
    let conversation = record_id();
    let caps = json!({"caps":["minimax"]});
    jobs::submit(
        &store,
        &mut db,
        json!({"id":conversation,"target":"worker","kind":"chat","prompt":"先独立讨论"}),
    )
    .unwrap();
    assert_eq!(
        search::conversation_project(&db, &conversation).unwrap(),
        Some(None)
    );
    let standalone = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({
            "id":conversation,"lease":standalone["lease"],"message":"独立回复"
        }),
    )
    .unwrap();
    associate(&mut db, &conversation, &json!({"project":project})).unwrap();
    let old = record_id();
    jobs::submit(&store, &mut db, json!({
        "id":old,"kind":"chat","target":"worker","conversation":conversation,"project":project,
        "prompt":"测量历史", "attachment":{"name":"旧项目正文.md","data":STANDARD.encode("旧项目附件内容")}
    })).unwrap();
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(claim["project"], project);
    assert!(claim["prompt"].as_str().unwrap().contains("旧项目附件内容"));
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({
            "id":old,"lease":claim["lease"],"message":"旧项目结果"
        }),
    )
    .unwrap();
    search::archive(&mut db, &conversation, &json!({"archived":true})).unwrap();
    associate(&mut db, &conversation, &json!({"project":other})).unwrap();
    let old_scope = search::find(
        &mut db,
        search::Criteria {
            q: "旧项目正文".into(),
            project: Some(project.clone()),
            limit: None,
            offset: None,
        },
    )
    .unwrap();
    let retained = old_scope["results"].as_array().unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0]["kind"], "material");
    let selected = search::find(
        &mut db,
        search::Criteria {
            q: "旧项目正文".into(),
            project: Some(other.clone()),
            limit: None,
            offset: None,
        },
    )
    .unwrap();
    assert_eq!(selected["results"][0]["conversation"], conversation);
    assert_eq!(selected["results"][0]["archived"], true);
    let next = record_id();
    let mut request = json!({
        "id":next,"kind":"chat","target":"worker","conversation":conversation,
        "project":project,"prompt":"继续这个对话"
    });
    assert_eq!(
        jobs::submit(&store, &mut db, request.clone())
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    request["project"] = json!(other);
    jobs::submit(&store, &mut db, request).unwrap();
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(claim["project"], other);
    assert_eq!(
        claim["context"],
        json!([
            {"role":"user","content":"先独立讨论"},
            {"role":"assistant","content":"独立回复"}
        ])
    );
    assert!(!claim.to_string().contains("旧项目"));
    associate(&mut db, &conversation, &json!({"project":null})).unwrap();
    let state = state_json(&store, &mut db);
    assert_eq!(
        state["conversations"][0],
        json!({"id":conversation,"project":null,"archived":true})
    );
    let job = state["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == old)
        .unwrap();
    assert_eq!(job["project"], project);
    assert_eq!(job["archived"], true);
    assert_eq!(
        job["attachment_sha256"],
        digest("旧项目附件内容".as_bytes())
    );
}

#[test]
fn conversation_archive_references_only_matching_same_project_turns() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let scope = record_id();
    let other = record_id();
    for id in [&scope, &other] {
        library::create_project(&mut db, &json!({"id":id,"name":"项目"})).unwrap();
    }
    let mut related = None;
    let caps = json!({"caps":["minimax","codex"]});
    for (project, moved, archived, prompt, answer) in [
        (&other, false, true, "月面温控数据", "不应引用外部项目结果"),
        (
            &other,
            true,
            true,
            "月面温控数据",
            "不应引用移入前的项目结果",
        ),
        (&scope, false, false, "月面温控数据", "不应把普通聊天当归档"),
        (&scope, false, true, "传感器标定", "无关关键词"),
        (&scope, false, true, "月面温控数据", "参考温度为 126 K"),
    ] {
        let id = record_id();
        jobs::submit(
            &store,
            &mut db,
            json!({
                "id":id,"target":"worker","project":project,"kind":"chat","prompt":prompt
            }),
        )
        .unwrap();
        let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
        jobs::finish(
            &store,
            &mut db,
            &worker,
            &json!({
                "id":id,"lease":claim["lease"],"message":answer
            }),
        )
        .unwrap();
        if archived {
            search::archive(&mut db, &id, &json!({"archived":true})).unwrap();
        }
        if moved {
            crate::project_history::associate(&mut db, &id, &json!({"project":scope})).unwrap();
        }
        if answer.starts_with("参考") {
            related = Some(id);
        }
    }
    let id = record_id();
    let long = "查看月面温控数据";
    jobs::submit(
        &store,
        &mut db,
        json!({
            "id":id,"target":"worker","project":scope,"kind":"chat","provider":"codex","prompt":long
        }),
    )
    .unwrap();
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    let prompt = claim["prompt"].as_str().unwrap();
    assert!(prompt.starts_with(long));
    assert!(prompt.contains("项目归档"));
    assert!(prompt.contains("参考温度为 126 K"));
    assert!(!prompt.contains("不应"));
    assert!(!prompt.contains("无关关键词"));
    let references = serde_json::to_value(crate::references::for_job(&db, &id).unwrap()).unwrap();
    assert_eq!(references.as_array().unwrap().len(), 1);
    assert_eq!(references[0]["id"], related.unwrap());
    assert_eq!(references[0]["automatic"], true);
}

#[test]
fn conversation_move_retires_codex_binding_after_the_task_finishes() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let project = record_id();
    library::create_project(&mut db, &json!({"id":project,"name":"项目"})).unwrap();
    let id = record_id();
    let original_session = record_id();
    jobs::submit(&store, &mut db, json!({
        "id":id,"kind":"chat","provider":"codex","target":"worker","prompt":"先独立执行","session":original_session
    })).unwrap();
    let move_to = json!({"project":project});
    assert_eq!(
        crate::project_history::associate(&mut db, &id, &move_to)
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    let caps = json!({"caps":["codex"]});
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(claim["session"], original_session);
    jobs::finish(
        &store,
        &mut db,
        &worker,
        &json!({
            "id":id,"lease":claim["lease"],"message":"已完成","session":original_session
        }),
    )
    .unwrap();
    crate::project_history::associate(&mut db, &id, &move_to).unwrap();
    let next = record_id();
    let mut after = json!({
        "id":next,"conversation":id,"project":project,"kind":"chat","provider":"codex",
        "target":"worker","prompt":"现在从项目开始","session":original_session
    });
    assert_eq!(
        jobs::submit(&store, &mut db, after.clone())
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    after["session"] = json!(null);
    jobs::submit(&store, &mut db, after).unwrap();
    let claim = jobs::claim(&store, &mut db, &worker, &caps).unwrap();
    assert_eq!(claim["id"], next);
    assert!(claim["session"].is_null());
    assert_eq!(
        claim["context"],
        json!([
            {"role":"user","content":"先独立执行"},
            {"role":"assistant","content":"已完成"}
        ])
    );
    assert_eq!(
        state_json(&store, &mut db)["jobs"][1]["session"],
        original_session
    );
}

fn state_json(store: &Store, db: &mut rusqlite::Connection) -> serde_json::Value {
    serde_json::to_value(jobs::state(store, db).unwrap()).unwrap()
}

#[test]
fn display_icons_follow_reported_hardware_and_sync_without_changing_labels() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "field-node");
    crate::devices::rename(&db, "executor", "field-node", &json!({"name":"实测机"})).unwrap();
    jobs::claim(
        &store,
        &mut db,
        &worker,
        &json!({
            "caps":["minimax"],
            "capability_report":{
                "probe":record_id(), "platform":"linux", "architecture":"aarch64",
                "hardware_model":"Raspberry Pi 4 Model B", "cpu_threads":4, "capabilities":[]
            }
        }),
    )
    .unwrap();
    let read_device = |db: &mut Connection| {
        state_json(&store, db)["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "field-node")
            .unwrap()
            .clone()
    };
    let original = read_device(&mut db);
    assert_eq!(original["icon"], "board");
    assert_eq!(original["custom_icon"], "");
    crate::devices::set_icon(&db, "executor", "field-node", &json!({"icon":"screen"})).unwrap();
    crate::devices::set_icon(&db, "provider", "deepseek", &json!({"icon":"spark"})).unwrap();
    let mut reopened = store.connect().unwrap();
    let updated = read_device(&mut reopened);
    assert_eq!(updated["name"], original["name"]);
    assert_eq!(updated["caps"], original["caps"]);
    assert_eq!(updated["icon"], "screen");
    assert_eq!(updated["custom_icon"], "screen");
    assert_eq!(
        state_json(&store, &mut reopened)["provider_icons"]["deepseek"],
        "spark"
    );
    assert!(
        crate::devices::set_icon(&db, "provider", "deepseek", &json!({"icon":"windows"})).is_err()
    );
    assert!(crate::devices::set_icon(&db, "executor", "unknown", &json!({"icon":"chip"})).is_err());
    crate::devices::set_icon(&db, "executor", "field-node", &json!({"icon":""})).unwrap();
    assert_eq!(read_device(&mut reopened)["icon"], "board");
}
