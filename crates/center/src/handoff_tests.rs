use super::requested;
use crate::{
    auth::{Device, digest},
    capabilities, jobs, library, project_history,
    storage::{Blob, Store},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::io::Read;
use tempfile::TempDir;
use uuid::Uuid;

const PROMPT: &str = "用 MATLAB 做热仿真，再用树莓派测温并对照";
const PREDICTION: &[u8] =
    br#"{"format":"thermal-prediction-v1","ambient_c":25,"ratios":[1.0,0.98347]}"#;

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn fixture() -> (TempDir, Store, rusqlite::Connection, String) {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let mut db = store.connect().unwrap();
    let project = id();
    library::create_project(&mut db, &json!({"id":project,"name":"热衰减验收"})).unwrap();
    (home, store, db, project)
}

fn pair(store: &Store, name: &str) -> Device {
    let token = crate::auth::token::<32>().unwrap();
    store.pair(name, &token).unwrap();
    Device {
        id: name.into(),
        hash: digest(token.as_bytes()),
    }
}

fn claim(store: &Store, db: &mut rusqlite::Connection, device: &Device, caps: &[&str]) -> Value {
    let (platform, architecture, model) = match device.id.as_str() {
        "rpi4b" => ("linux", "aarch64", "Raspberry Pi 4 Model B"),
        "other-arm" => ("linux", "aarch64", "Orange Pi 5"),
        _ => ("windows", "x86_64", ""),
    };
    jobs::claim(
        store,
        db,
        device,
        &json!({"caps":caps,"streamed_inputs":true,
       "capability_report":{"probe":id(),"platform":platform,"architecture":architecture,
          "cpu_threads":4,"hardware_model":model,"capabilities":[]}}),
    )
    .unwrap()
}

fn publish_prediction(
    store: &Store,
    db: &mut rusqlite::Connection,
    device: &Device,
    claim: &Value,
) {
    let job_id = claim["id"].as_str().unwrap();
    let lease = claim["lease"].as_str().unwrap();
    let staged = jobs::stage_output(
        store,
        db,
        device,
        job_id,
        lease,
        store.stage(PREDICTION).unwrap(),
    )
    .unwrap();
    let body = json!({"id":job_id,"lease":lease,"message":"内置算例完成",
        "output":{"name":"thermal-prediction.json","sha":staged["sha"],"bytes":staged["bytes"]}});
    jobs::finish(store, db, device, &body).unwrap();
    jobs::finish(store, db, device, &body).unwrap();
}

fn rows(store: &Store, db: &mut rusqlite::Connection) -> Value {
    serde_json::to_value(jobs::state(store, db).unwrap()).unwrap()
}

#[test]
fn handoff_only_accepts_direct_thermal_execution_prompts() {
    assert!(requested(&json!({}), PROMPT));
    assert!(requested(
        &json!({"references":[]}),
        "请先用 MATLAB 进行热衰减仿真，然后让树莓派读取温度"
    ));
    assert!(requested(
        &json!({}),
        "Run the thermal simulation with MATLAB, then measure temperature on Raspberry Pi."
    ));
    for prompt in [
        "怎么用 MATLAB 做热仿真，再用树莓派测温？",
        "请告诉我如何用 MATLAB 做热仿真，再用树莓派测温",
        "用 MATLAB 做热仿真，再用树莓派测温，能不能做到",
        "用 MATLAB 做热仿真，再用树莓派测温？",
        "用 MATLAB 做热仿真，再用树莓派测温是什么意思",
        "用 MATLAB 做 27 摄氏度的热仿真，再用树莓派测温",
        "用 MATLAB 根据项目里的参数做热仿真，再用树莓派测温",
        "用 MATLAB 做热仿真，再用树莓派每隔 3 秒测温",
        "用 MATLAB 做热仿真，不要执行树莓派测温",
        "先用 MATLAB 光学仿真，再用树莓派测温",
        "先用 MATLAB 运行热仿真",
        "I used MATLAB for thermal simulation, then measured temperature on Raspberry Pi.",
    ] {
        assert!(!requested(&json!({}), prompt), "{prompt}");
    }
    assert!(!requested(&json!({"workspace_id":"my-project"}), PROMPT));
    assert!(!requested(
        &json!({"attachment":{"name":"user-case.m"}}),
        PROMPT
    ));
    assert!(!requested(&json!({"references":[{}]}), PROMPT));
}

#[test]
fn handoff_uses_exact_pending_artifact_after_restart_and_publishes_both_steps() {
    let (home, store, mut db, project) = fixture();
    let windows = pair(&store, "windows");
    let disabled = pair(&store, "disabled");
    let pi = pair(&store, "rpi4b");
    let other_arm = pair(&store, "other-arm");
    let request_id = id();
    let request =
        json!({"id":request_id,"kind":"chat","target":"auto","project":project,"prompt":PROMPT});
    jobs::submit(&store, &mut db, request.clone()).unwrap();
    jobs::submit(&store, &mut db, request).unwrap();
    capabilities::edit(
        &mut db,
        "disabled",
        &json!({"capability":"thermal-sim","enabled":false}),
    )
    .unwrap();
    assert!(claim(&store, &mut db, &disabled, &["thermal-sim"]).is_null());
    assert!(claim(&store, &mut db, &pi, &["thermal-test"]).is_null());

    let simulation = claim(&store, &mut db, &windows, &["thermal-sim"]);
    assert_eq!(simulation["id"], request_id);
    assert_eq!(simulation["research"]["operation"], "thermal-sim");
    assert_eq!(simulation["prompt"], PROMPT);
    publish_prediction(&store, &mut db, &windows, &simulation);
    drop(db);
    let store = Store::open(home.path()).unwrap();
    let mut db = store.connect().unwrap();

    let state = rows(&store, &mut db);
    assert_eq!(state["jobs"].as_array().unwrap().len(), 2);
    assert_eq!(state["materials"], json!([]));
    let simulation = &state["jobs"][1];
    let measurement = &state["jobs"][0];
    assert_eq!(simulation["id"], request_id);
    assert_eq!(simulation["target"], "windows");
    assert_eq!(simulation["handoff_step"], 1);
    assert_eq!(measurement["handoff_step"], 2);
    assert_eq!(measurement["handoff_id"], request_id);
    assert_eq!(measurement["conversation"], request_id);
    assert_eq!(measurement["project"], project);
    assert_eq!(measurement["prompt"], "");
    assert_eq!(measurement["status"], "queued");
    let prediction = &simulation["outputs"][0];
    assert_eq!(prediction["name"], "thermal-prediction.json");
    assert_eq!(prediction["revision"], 1);
    assert_eq!(prediction["sha"], digest(PREDICTION));
    let prediction_id = prediction["id"].as_str().unwrap();

    let ordinary = jobs::submit(
        &store,
        &mut db,
        json!({"id":id(),"kind":"research","target":"rpi4b","project":project,"prompt":"借用未入库的输入",
               "operation":"thermal-test","material":prediction_id,"revision":1}),
    );
    assert!(ordinary.is_err());
    assert!(claim(&store, &mut db, &windows, &["thermal-sim"]).is_null());

    assert!(claim(&store, &mut db, &other_arm, &["thermal-test"]).is_null());
    let measurement = claim(&store, &mut db, &pi, &["thermal-test"]);
    let read = json!({"id":measurement["id"],"lease":measurement["lease"]});
    assert!(jobs::leased_input(&store, &mut db, &windows, &read).is_err());
    let input = &measurement["research"]["input"];
    assert_eq!(input["material"], prediction_id);
    assert_eq!(input["revision"], 1);
    assert_eq!(input["sha"], digest(PREDICTION));
    let file = jobs::leased_input(&store, &mut db, &pi, &read).unwrap();
    let Blob::Disk(mut blob) = file.blob else {
        panic!("expected persisted output");
    };
    let mut data = Vec::new();
    blob.read_to_end(&mut data).unwrap();
    assert_eq!(data, PREDICTION);
    let output = json!({"format":"thermal-measurements-v1","input_sha256":digest(PREDICTION)});
    let done = json!({"id":measurement["id"],"lease":measurement["lease"],"message":"板温实测完成",
        "output":{"name":"thermal-measurements.json","data":STANDARD.encode(output.to_string())}});
    jobs::finish(&store, &mut db, &pi, &done).unwrap();
    let state = rows(&store, &mut db);
    let result = &state["jobs"][0];
    assert_eq!(result["target"], "rpi4b");
    assert_eq!(result["status"], "done");
    assert_eq!(result["message"], "板温实测完成");
    assert_eq!(&result["sources"][0], prediction);
    assert_eq!(state["materials"], json!([]));
    let saved = library::chat_materials::save(
        &store,
        &mut db,
        &project,
        &json!({"job":request_id,"part":prediction_id}),
    )
    .unwrap();
    assert_ne!(saved["id"], prediction_id);
    assert_eq!(
        rows(&store, &mut db)["materials"][0]["sha"],
        prediction["sha"]
    );
    assert!(project_history::version(&store, &db, &project, prediction_id, 1).is_ok());
}

#[test]
fn handoff_retries_failed_steps_without_accepting_old_worker_receipts() {
    let (_home, store, mut db, project) = fixture();
    let windows = pair(&store, "windows");
    let pi = pair(&store, "rpi4b");
    let root = id();
    jobs::submit(
        &store,
        &mut db,
        json!({"id":root,"kind":"chat","target":"windows","project":project,"prompt":PROMPT}),
    )
    .unwrap();
    let first = claim(&store, &mut db, &windows, &["thermal-sim"]);
    jobs::finish(
        &store,
        &mut db,
        &windows,
        &json!({"id":first["id"],"lease":first["lease"],"error":"仿真许可证错误"}),
    )
    .unwrap();
    assert!(claim(&store, &mut db, &pi, &["thermal-test"]).is_null());
    let retry = id();
    jobs::retry(
        &store,
        &mut db,
        &root,
        &json!({"id":retry,"confirmed":true}),
    )
    .unwrap();
    let simulation = claim(&store, &mut db, &windows, &["thermal-sim"]);
    assert_eq!(simulation["id"], retry);
    let old_receipt = json!({"id":first["id"],"lease":first["lease"],
        "message":"晚到的预测","output":{"name":"thermal-prediction.json","data":STANDARD.encode(PREDICTION)}});
    jobs::finish(&store, &mut db, &windows, &old_receipt).unwrap();
    assert!(claim(&store, &mut db, &pi, &["thermal-test"]).is_null());
    publish_prediction(&store, &mut db, &windows, &simulation);

    let first_measurement = claim(&store, &mut db, &pi, &["thermal-test"]);
    jobs::finish(
        &store, &mut db, &pi,
        &json!({"id":first_measurement["id"],"lease":first_measurement["lease"],"error":"传感器临时不可读"}),
    ).unwrap();
    let measured_retry = id();
    jobs::retry(
        &store,
        &mut db,
        first_measurement["id"].as_str().unwrap(),
        &json!({"id":measured_retry,"confirmed":true}),
    )
    .unwrap();
    let next = claim(&store, &mut db, &pi, &["thermal-test"]);
    assert_eq!(next["id"], measured_retry);
    assert_eq!(
        next["research"]["input"],
        first_measurement["research"]["input"]
    );
    let read = json!({"id":next["id"],"lease":next["lease"]});
    assert!(jobs::leased_input(&store, &mut db, &pi, &read).is_ok());
    let state = rows(&store, &mut db);
    assert_eq!(state["jobs"][0]["handoff_step"], 2);
    assert_eq!(state["jobs"][0]["handoff_id"], root);
    assert_eq!(state["jobs"][0]["retry_of"], first_measurement["id"]);
}
