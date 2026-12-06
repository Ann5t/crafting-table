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
    let db = store.connect().unwrap();
    (folder, store, db)
}

fn record_id() -> String {
    Uuid::new_v4().to_string()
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
        jobs::state(&store, &mut db).unwrap()["jobs"][0]["status"],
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
    let state = jobs::state(&store, &mut db).unwrap();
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
fn running_project_lease_is_scoped_and_writes_can_be_disabled() {
    let (_folder, store, mut db) = fixture();
    let worker = device(&store, "worker");
    let other = device(&store, "other");
    let project = record_id();
    library::create_project(&mut db, &json!({"id":project,"name":"项目"})).unwrap();
    let id = record_id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":id,"kind":"chat","prompt":"更新项目","project":project,"target":"worker"}),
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
    assert_eq!(library::inventory(&db).unwrap().len(), 1);
    library::set_access(&db, &project, &json!({"ai_write":false})).unwrap();
    assert_eq!(
        library::tool(&store, &mut db, &worker, &note)
            .unwrap_err()
            .status
            .as_u16(),
        403
    );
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
        jobs::state(&store, &mut db).unwrap()["jobs"][0]["result_sha256"],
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
    let state = jobs::state(&store, &mut db).unwrap();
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
    let state = jobs::state(&store, &mut db).unwrap();
    assert_eq!(state["notices"].as_array().unwrap().len(), 1);
    assert_eq!(state["notices"][0]["archived"], true);
    dot::set_archive(&db, id, &json!({"archived":false})).unwrap();
    assert_eq!(
        jobs::state(&store, &mut db).unwrap()["notices"][0]["archived"],
        false
    );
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
    let state = jobs::state(&store, &mut db).unwrap();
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
    assert_eq!(
        jobs::state(&store, &mut db).unwrap()["jobs"][0]["archived"],
        false
    );
}
