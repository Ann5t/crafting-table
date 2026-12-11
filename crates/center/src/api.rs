use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{
        ConnectInfo, DefaultBodyLimit, Path, Query, Request, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
    sync::{Notify, OwnedSemaphorePermit, Semaphore},
};
use tokio_util::io::ReaderStream;

use crate::{
    activity::{self, Activity},
    attachments,
    auth::{self, Device},
    capabilities, chatgpt, cloud_codex, dot,
    error::{Problem, Result},
    jobs::{self, Artifact},
    library, model_catalog, previews, replies,
    search::{self, Criteria},
    storage::{Blob, StagedBlob, Store, write_transaction},
    synchronization,
    validate::{MAX_INPUT, MAX_MATERIAL, MAX_RESULT, identifier},
    vault,
};

const SMALL_JSON: usize = 128 * 1024;
#[path = "project_routes.rs"]
mod project_routes;
const INPUT_JSON: usize = MAX_INPUT.div_ceil(3) * 4 + SMALL_JSON;
const RESULT_JSON: usize = MAX_RESULT.div_ceil(3) * 4 + 2_000_000;

#[derive(Clone)]
struct App {
    store: Store,
    owner: [u8; 32],
    uploads: Arc<Semaphore>,
    previews: Arc<Semaphore>,
    replies: replies::Replies,
    activity: Activity,
    job_ready: Arc<Notify>,
    reply_stopped: Arc<Notify>,
    cloud_codex: cloud_codex::CloudCodex,
    chatgpt: Arc<chatgpt::Chatgpt>,
}

pub(crate) fn router(store: Store, owner: [u8; 32], qa: bool) -> Router {
    let app = App {
        store,
        owner,
        uploads: Arc::new(Semaphore::new(4)),
        previews: Arc::new(Semaphore::new(2)),
        replies: replies::Replies::new(),
        activity: Activity::default(),
        job_ready: Arc::new(Notify::new()),
        reply_stopped: Arc::new(Notify::new()),
        cloud_codex: cloud_codex::CloudCodex::default(),
        chatgpt: Arc::new(chatgpt::Chatgpt::new(qa)),
    };
    let owner_routes = Router::new()
        .merge(project_routes::routes())
        .route("/api/state", get(get_state))
        .route(
            "/api/devices/windows-pair",
            post(pair_windows).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/devices/{id}/capabilities",
            get(device_capabilities)
                .post(edit_device_capabilities)
                .layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/display-icons/{kind}/{id}",
            post(set_display_icon).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/devices/{kind}/{id}/name",
            post(rename_device).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/dot/read",
            post(mark_dot_read).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/api/assistant/notification", get(assistant_notification))
        .route(
            "/api/assistant/followups/{conversation}",
            post(set_followup).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/api/replies", get(live_replies))
        .route(
            "/api/conversations/{conversation}/activity",
            get(read_activity),
        )
        .route(
            "/api/conversations/{conversation}/subagents",
            get(read_subagents),
        )
        .route("/api/subagents/{agent}/stop", post(stop_subagent))
        .route("/api/search", get(search_records))
        .route(
            "/api/conversations/{conversation}/archive",
            post(archive_conversation).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/projects",
            post(create_project).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/projects/{project}/access",
            post(project_access).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/projects/{project}/watches",
            post(create_watch).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/notices/{notice}/archive",
            post(archive_notice).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/projects/{project}/materials",
            post(material_action)
                .layer(DefaultBodyLimit::max(INPUT_JSON))
                .layer(middleware::from_fn_with_state(app.clone(), limit_uploads)),
        )
        .route(
            "/api/projects/{project}/materials/{material}",
            get(material_file),
        )
        .route(
            "/api/projects/{project}/materials/{material}/content",
            put(upload_content).layer(middleware::from_fn_with_state(app.clone(), limit_uploads)),
        )
        .route("/api/artifacts/{job}/{name}", get(artifact))
        .route("/api/jobs/{job}/attachment", get(job_attachment))
        .route(
            "/api/jobs/{job}/attachment/content",
            put(upload_attachment)
                .layer(middleware::from_fn_with_state(app.clone(), limit_uploads)),
        )
        .route("/api/jobs/{job}/attachment-text", get(job_attachment_text))
        .route("/api/previews/{job}/{source}/{page}", get(media_preview))
        .route(
            "/api/config",
            post(configure).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/model-presets",
            post(edit_model_presets).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/api/connections/{provider}",
            post(save_connection)
                .delete(delete_connection)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/connections/{provider}/models", get(list_models))
        .route("/api/codex", get(codex_status).post(codex_start))
        .route("/api/codex/{attempt}", axum::routing::delete(codex_cancel))
        .route(
            "/api/codex/login",
            post(chatgpt_start)
                .delete(chatgpt_logout)
                .layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/codex/login/{attempt}",
            put(chatgpt_finish)
                .delete(chatgpt_cancel)
                .layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route("/api/codex/models", post(chatgpt_catalog))
        .route(
            "/api/jobs/{job}/retry",
            post(retry_task).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route("/api/jobs/{job}/stop", post(stop_reply))
        .route(
            "/api/jobs",
            post(submit)
                .layer(DefaultBodyLimit::max(INPUT_JSON))
                .layer(middleware::from_fn_with_state(app.clone(), limit_uploads)),
        )
        .route_layer(middleware::from_fn_with_state(app.clone(), owner_required));

    let node_routes = Router::new()
        .route(
            "/node/codex",
            post(codex_exchange).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/node/reply",
            post(publish_reply).layer(DefaultBodyLimit::max(replies::MAX_TEXT * 6 + 1024)),
        )
        .route(
            "/node/activity",
            post(publish_activity).layer(DefaultBodyLimit::max(activity::MAX_BODY)),
        )
        .route(
            "/node/subagents",
            post(subagent_report).layer(DefaultBodyLimit::max(
                crate::subagents::MAX_RESULT * 6 + 1024,
            )),
        )
        .route(
            "/node/claim",
            post(claim).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/node/pulse",
            post(pulse).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/node/connection",
            post(node_connection).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/node/chatgpt",
            post(node_chatgpt).layer(DefaultBodyLimit::max(INPUT_JSON * 2)),
        )
        .route(
            "/node/material",
            post(material_tool).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/node/finish",
            post(finish)
                .layer(DefaultBodyLimit::max(RESULT_JSON))
                .layer(middleware::from_fn_with_state(app.clone(), limit_uploads)),
        )
        .route(
            "/node/input",
            post(node_input).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/node/output/{job}",
            get(node_output_status)
                .put(node_output)
                .layer(middleware::from_fn_with_state(app.clone(), limit_uploads)),
        )
        .route_layer(middleware::from_fn_with_state(app.clone(), device_required));

    Router::new()
        .route(
            "/api/health",
            get(move || async move { health("crafting-table", qa) }),
        )
        // Older clients validate this marker before they use the API.
        .route(
            "/api/v1/health",
            get(move || async move { health("antou", qa) }),
        )
        .merge(owner_routes)
        .merge(node_routes)
        .fallback(|| async { Problem::missing("未找到此资源。") })
        .layer(middleware::from_fn(response_headers))
        .with_state(app)
}

fn health(service: &str, qa: bool) -> Json<Value> {
    let mut status = json!({"service":service,"protocol":1,"ok":true});
    if qa {
        status["qa"] = true.into();
    }
    Json(status)
}

async fn response_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'; base-uri 'none'"),
    );
    response
}

async fn limit_uploads(State(app): State<App>, req: Request, next: Next) -> Result<Response> {
    let _permit = app.uploads.try_acquire().map_err(|_| {
        Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "当前传输较多，请稍后重试。",
        )
    })?;
    Ok(next.run(req).await)
}

async fn owner_required(State(app): State<App>, req: Request, next: Next) -> Result<Response> {
    let valid = auth::bearer(req.headers())
        .is_some_and(|token| auth::equal(&app.owner, &auth::hash(token.as_bytes())));
    if !valid {
        return Err(Problem::new(StatusCode::UNAUTHORIZED, "请输入管理凭据。"));
    }
    Ok(next.run(req).await)
}

async fn device_required(State(app): State<App>, mut req: Request, next: Next) -> Result<Response> {
    let id = req
        .headers()
        .get("x-device")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| auth::device_id(value).ok())
        .ok_or_else(auth::device_unauthorized)?;
    if id == "center" {
        let local_peer = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|peer| peer.ip().is_loopback());
        let proxied = req.headers().contains_key("forwarded")
            || req.headers().contains_key("x-forwarded-for");
        if !local_peer || proxied {
            return Err(auth::device_unauthorized());
        }
    }
    let bearer = auth::bearer(req.headers()).ok_or_else(auth::device_unauthorized)?;
    let device = Device {
        id: id.to_owned(),
        hash: auth::digest(bearer.as_bytes()),
    };
    let authenticated = device.clone();
    app.store
        .run(move |_, db| authenticated.authenticate(db))
        .await?;
    req.extensions_mut().insert(device);
    Ok(next.run(req).await)
}

type JsonInput = std::result::Result<Json<Value>, JsonRejection>;

fn payload(input: JsonInput) -> Result<Value> {
    let Json(value) = input.map_err(|error| match error.status() {
        StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            Problem::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "请求需要 JSON。")
        }
        StatusCode::PAYLOAD_TOO_LARGE => {
            Problem::new(StatusCode::PAYLOAD_TOO_LARGE, "请求大小超出限制。")
        }
        _ => Problem::bad("JSON 无效。"),
    })?;
    if !value.is_object() {
        return Err(Problem::bad("请求正文应为对象。"));
    }
    Ok(value)
}

#[derive(Deserialize)]
struct StateQuery {
    cursor: Option<String>,
    client: Option<String>,
    platform: Option<String>,
}

async fn get_state(
    State(app): State<App>,
    query: std::result::Result<Query<StateQuery>, QueryRejection>,
) -> Result<Json<synchronization::StateResponse>> {
    let query = query.ok().map(|Query(query)| query);
    app.store
        .run(move |store, db| {
            if let Some(query) = &query
                && let (Some(id), Some(platform)) = (&query.client, &query.platform)
            {
                crate::devices::touch(db, id, platform)?;
            }
            Ok(synchronization::response(
                jobs::state(store, db)?,
                query.as_ref().and_then(|query| query.cursor.as_deref()),
            ))
        })
        .await
        .map(Json)
}

async fn set_display_icon(
    State(app): State<App>,
    Path((kind, id)): Path<(String, String)>,
    input: JsonInput,
) -> Result<StatusCode> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| crate::devices::set_icon(db, &kind, &id, &body))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn rename_device(
    State(app): State<App>,
    Path((kind, id)): Path<(String, String)>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| crate::devices::rename(db, &kind, &id, &body))
        .await
        .map(Json)
}

async fn pair_windows(State(app): State<App>, input: JsonInput) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| crate::devices::pair_windows(db, &body))
        .await
        .map(Json)
}

async fn device_capabilities(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Json<capabilities::Inventory>> {
    app.store
        .run(move |_, db| capabilities::view(db, &id))
        .await
        .map(Json)
}

async fn edit_device_capabilities(
    State(app): State<App>,
    Path(id): Path<String>,
    input: JsonInput,
) -> Result<Json<capabilities::Inventory>> {
    let body = payload(input)?;
    let result = app
        .store
        .run(move |_, db| capabilities::edit(db, &id, &body))
        .await?;
    app.job_ready.notify_waiters();
    Ok(Json(result))
}

async fn save_connection(
    State(app): State<App>,
    Path(provider): Path<String>,
    input: std::result::Result<Json<vault::Edit>, JsonRejection>,
) -> Result<Json<vault::Status>> {
    let Json(edit) = input.map_err(|_| Problem::bad("模型连接设置格式无效。"))?;
    app.store
        .run(move |store, db| vault::edit(store, db, &provider, Some(edit)))
        .await
        .map(Json)
}

async fn delete_connection(
    State(app): State<App>,
    Path(provider): Path<String>,
) -> Result<Json<vault::Status>> {
    app.store
        .run(move |store, db| vault::edit(store, db, &provider, None))
        .await
        .map(Json)
}

async fn list_models(
    State(app): State<App>,
    Path(provider): Path<String>,
) -> Result<Json<model_catalog::Catalog>> {
    model_catalog::list(&app.store, provider).await.map(Json)
}

async fn codex_status(State(app): State<App>) -> Result<Json<Value>> {
    let mut status = app.chatgpt.status(&app.store)?;
    if status["registered"] != true && status["phase"] == "idle" {
        let legacy = app.cloud_codex.status()?;
        if legacy["worker"] == "ready" {
            status["worker"] = legacy["worker"].clone();
            status["models"] = legacy["models"].clone();
            status["legacy"] = json!(true);
        } else if legacy["phase"] != "idle" {
            status = legacy;
        }
    }
    Ok(Json(status))
}

async fn codex_start(State(app): State<App>) -> Result<Json<Value>> {
    app.cloud_codex.start().map(Json)
}

async fn codex_cancel(State(app): State<App>, Path(attempt): Path<String>) -> Result<Json<Value>> {
    let attempt = uuid::Uuid::parse_str(&attempt).map_err(|_| Problem::bad("授权编号无效。"))?;
    app.cloud_codex.cancel(attempt).map(Json)
}

async fn codex_exchange(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: std::result::Result<Json<cloud_codex::Report>, JsonRejection>,
) -> Result<Json<Value>> {
    if device.id != "center" {
        return Err(auth::device_unauthorized());
    }
    let Json(report) = input.map_err(|_| Problem::bad("云端 Codex 状态格式无效。"))?;
    app.cloud_codex.exchange(report).map(Json)
}

async fn chatgpt_start(
    State(app): State<App>,
    input: std::result::Result<Json<chatgpt::LoginRequest>, JsonRejection>,
) -> Result<Json<Value>> {
    let Json(request) = input.map_err(|_| Problem::bad("ChatGPT 授权请求格式无效。"))?;
    app.chatgpt.start(&app.store, request.port).await.map(Json)
}

async fn chatgpt_finish(
    State(app): State<App>,
    Path(attempt): Path<String>,
    input: std::result::Result<Json<chatgpt::Callback>, JsonRejection>,
) -> Result<Json<Value>> {
    let Json(callback) = input.map_err(|_| Problem::bad("ChatGPT 授权回执格式无效。"))?;
    app.chatgpt.finish(&app.store, &attempt, callback).await?;
    app.job_ready.notify_waiters();
    Ok(Json(json!({"ok":true})))
}

async fn chatgpt_cancel(
    State(app): State<App>,
    Path(attempt): Path<String>,
) -> Result<Json<Value>> {
    app.chatgpt.cancel(&app.store, &attempt).map(Json)
}

async fn chatgpt_catalog(State(app): State<App>) -> Result<Json<Value>> {
    app.chatgpt
        .refresh_catalog(&app.store)
        .await
        .map(Json)
        .map_err(|error| {
            if error.status == axum::http::StatusCode::UNAUTHORIZED {
                Problem::conflict("请在设置中重新授权 ChatGPT 套餐。")
            } else {
                error
            }
        })
}

async fn chatgpt_logout(State(app): State<App>) -> Result<Json<Value>> {
    app.chatgpt.end_session(&app.store).await.map(Json)
}

async fn node_chatgpt(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Response> {
    let mut body = payload(input)?;
    let mut request = body["request"].take();
    request
        .as_object_mut()
        .ok_or_else(|| Problem::bad("ChatGPT 模型请求格式无效。"))?
        .retain(|key, _| matches!(key.as_str(), "input" | "tools" | "include" | "reasoning"));
    if !request["input"].is_array() {
        return Err(Problem::bad("ChatGPT 模型请求缺少对话内容。"));
    }
    let (generation, model) = app
        .store
        .run(move |_, db| jobs::chatgpt_lease(db, &device, &body))
        .await?;
    app.chatgpt
        .respond(&app.store, &generation, &model, request)
        .await
}

async fn node_connection(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<vault::Dispatch>> {
    let body = payload(input)?;
    app.store
        .run(move |store, db| jobs::connection(store, db, &device, &body))
        .await
        .map(Json)
}

async fn search_records(
    State(app): State<App>,
    query: std::result::Result<Query<Criteria>, QueryRejection>,
) -> Result<Json<Value>> {
    let Query(criteria) = query.map_err(|_| Problem::bad("搜索参数无效。"))?;
    app.store
        .run(move |_, db| search::find(db, criteria))
        .await
        .map(Json)
}

async fn archive_conversation(
    State(app): State<App>,
    Path(conversation): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| search::archive(db, &conversation, &body))
        .await
        .map(Json)
}

async fn create_project(
    State(app): State<App>,
    input: JsonInput,
) -> Result<(StatusCode, Json<Value>)> {
    let body = payload(input)?;
    let created = app
        .store
        .run(move |_, db| library::create_project(db, &body))
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn project_access(
    State(app): State<App>,
    Path(project): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| library::set_access(db, &project, &body))
        .await
        .map(Json)
}

async fn create_watch(
    State(app): State<App>,
    Path(project): Path<String>,
    input: JsonInput,
) -> Result<(StatusCode, Json<Value>)> {
    let body = payload(input)?;
    let watch = app
        .store
        .run(move |_, db| dot::create_watch(db, &project, &body))
        .await?;
    Ok((StatusCode::CREATED, Json(watch)))
}

async fn archive_notice(
    State(app): State<App>,
    Path(notice): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| dot::set_archive(db, &notice, &body))
        .await
        .map(Json)
}

async fn mark_dot_read(State(app): State<App>, input: JsonInput) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| dot::assistant::mark_read(db, &body))
        .await
        .map(Json)
}

async fn assistant_notification(State(app): State<App>) -> Result<Json<dot::assistant::Status>> {
    app.store
        .run(|_, db| dot::assistant::status(db))
        .await
        .map(Json)
}

async fn set_followup(
    State(app): State<App>,
    Path(conversation): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    let result = app
        .store
        .run(move |_, db| {
            if body["check_now"] == true {
                dot::followup::request_now(db, &conversation, &body)
            } else {
                dot::followup::set_paused(db, &conversation, &body)
            }
        })
        .await?;
    app.job_ready.notify_waiters();
    app.reply_stopped.notify_waiters();
    Ok(Json(result))
}

async fn material_action(
    State(app): State<App>,
    Path(project): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    let result = app
        .store
        .run(move |store, db| library::material_action(store, db, &project, &body))
        .await?;
    app.store.dot_changed().notify_one();
    Ok(Json(result))
}

#[derive(Deserialize)]
struct ContentUploadDetails {
    name: String,
    revision: Option<i64>,
}

async fn upload_content(
    State(app): State<App>,
    Path((project, material)): Path<(String, String)>,
    query: std::result::Result<Query<ContentUploadDetails>, QueryRejection>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>> {
    let Query(details) = query.map_err(|_| Problem::bad("资料名称或版本无效。"))?;
    let upload = library::ContentUpload::new(&project, &material, details.name, details.revision)?;
    let upload = app
        .store
        .run(move |_, db| {
            upload.validate_project(db)?;
            Ok(upload)
        })
        .await?;
    let staged = stage_original(&app.store, &headers, body, MAX_MATERIAL).await?;
    let result = app
        .store
        .run(move |store, db| upload.commit(store, db, staged))
        .await?;
    app.store.dot_changed().notify_one();
    Ok(Json(result))
}

async fn stage_original(
    store: &Store,
    headers: &HeaderMap,
    body: Body,
    limit: u64,
) -> Result<StagedBlob> {
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if length.is_some_and(|length| length > limit) {
        return Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "原件大小超出限制。",
        ));
    }
    let staged = tokio::time::timeout(Duration::from_secs(300), store.stage_stream(body, limit))
        .await
        .map_err(|_| Problem::new(StatusCode::REQUEST_TIMEOUT, "原件传输超时，请重试。"))??;
    if length.is_some_and(|length| length != staged.length) {
        return Err(Problem::bad("原件传输不完整，请重试。"));
    }
    Ok(staged)
}

async fn material_file(
    State(app): State<App>,
    Path((project, material)): Path<(String, String)>,
) -> Result<Response> {
    let artifact = app
        .store
        .run(move |store, db| library::download(store, db, &project, &material))
        .await?;
    download(artifact).await
}

async fn artifact(
    State(app): State<App>,
    Path((job, name)): Path<(String, String)>,
) -> Result<Response> {
    let artifact = app
        .store
        .run(move |store, db| jobs::artifact(store, db, &job, name))
        .await?;
    download(artifact).await
}

async fn job_attachment(State(app): State<App>, Path(job): Path<String>) -> Result<Response> {
    let artifact = app
        .store
        .run(move |store, db| jobs::attachment(store, db, &job))
        .await?;
    download(artifact).await
}

async fn upload_attachment(
    State(app): State<App>,
    Path(job): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode> {
    let job = identifier(&job)?;
    let pending = job.clone();
    let size = app
        .store
        .run(move |_, db| attachments::original_size(db, &pending))
        .await?;
    let staged = stage_original(&app.store, &headers, body, size).await?;
    app.store
        .run(move |store, db| attachments::finish_upload(store, db, &job, staged))
        .await?;
    app.store.dot_changed().notify_one();
    Ok(StatusCode::NO_CONTENT)
}

async fn job_attachment_text(
    State(app): State<App>,
    Path(job): Path<String>,
) -> Result<Json<Value>> {
    let text = app
        .store
        .run(move |_, db| jobs::attachment_text(db, &job))
        .await?;
    Ok(Json(json!({"text":text})))
}

#[derive(Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    thumbnail: bool,
}

async fn media_preview(
    State(app): State<App>,
    Path((job, source, page)): Path<(String, String, u16)>,
    Query(query): Query<PreviewQuery>,
) -> Result<Response> {
    if page == 0 || !matches!(source.as_str(), "attachment" | "result") {
        return Err(Problem::missing("未找到该预览页。"));
    }
    let permit = preview_permit(app.previews)?;
    let artifact = app
        .store
        .run(move |store, db| match source.as_str() {
            "attachment" => {
                if !query.thumbnail
                    && let Ok(original) = jobs::attachment(store, db, &job)
                {
                    return Ok(original);
                }
                match attachments::preview(store, db, &job)? {
                    Some((_, preview)) => Ok(preview),
                    None => jobs::attachment(store, db, &job),
                }
            }
            _ => jobs::artifact(store, db, &job, format!("page-{page:04}.png")),
        })
        .await?;
    render_preview(artifact, page, query.thumbnail, permit).await
}

fn preview_permit(previews: Arc<Semaphore>) -> Result<OwnedSemaphorePermit> {
    previews
        .try_acquire_owned()
        .map_err(|_| Problem::new(StatusCode::TOO_MANY_REQUESTS, "预览正在处理，请稍后再试。"))
}

async fn render_preview(
    artifact: Artifact,
    page: u16,
    thumbnail: bool,
    permit: OwnedSemaphorePermit,
) -> Result<Response> {
    let (image, pages) = previews::render(artifact, page, thumbnail, permit).await?;
    Ok((
        [
            ("content-type", "image/png"),
            ("x-crafting-table-pages", pages.as_str()),
        ],
        image,
    )
        .into_response())
}

async fn configure(State(app): State<App>, input: JsonInput) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |store, db| crate::model_settings::configure(store, db, &body))
        .await
        .map(Json)
}

async fn edit_model_presets(State(app): State<App>, input: JsonInput) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |store, db| crate::model_settings::edit_presets(store, db, &body))
        .await
        .map(Json)
}

async fn retry_task(
    State(app): State<App>,
    Path(job): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    let result = app
        .store
        .run(move |store, db| jobs::retry(store, db, &job, &body))
        .await?;
    app.job_ready.notify_waiters();
    app.replies.refresh(None);
    Ok(Json(result))
}

async fn stop_reply(State(app): State<App>, Path(job): Path<String>) -> Result<Json<Value>> {
    let id = crate::validate::uuid(&json!(job))?;
    let replies = app.replies.clone();
    let reply_stopped = app.reply_stopped.clone();
    let job_ready = app.job_ready.clone();
    let stopped = app
        .store
        .run(move |_, db| {
            let stopped = jobs::stop_reply(db, &id, &replies)?;
            if stopped {
                replies.refresh(Some(&id));
                reply_stopped.notify_waiters();
                job_ready.notify_waiters();
            }
            Ok(stopped)
        })
        .await?;
    Ok(Json(json!({"stopped":stopped})))
}

async fn submit(State(app): State<App>, input: JsonInput) -> Result<(StatusCode, Json<Value>)> {
    let body = payload(input)?;
    let created = app
        .store
        .run(move |store, db| jobs::submit(store, db, body))
        .await?;
    app.job_ready.notify_waiters();
    app.replies.refresh(None);
    Ok((StatusCode::CREATED, Json(created)))
}

#[derive(Deserialize)]
struct ReplyQuery {
    cursor: Option<String>,
}

async fn live_replies(
    State(app): State<App>,
    Query(query): Query<ReplyQuery>,
) -> Json<replies::Updates> {
    Json(app.replies.wait(query.cursor.as_deref()).await)
}

async fn publish_reply(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<StatusCode> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| {
            // Serialize lease validation and publication against job completion.
            let tx = write_transaction(db)?;
            device.authenticate(&tx)?;
            let job = jobs::live_job(&tx, &device, &body)?;
            if job.kind != "chat" {
                return Err(Problem::forbidden("此任务不接收实时回复。"));
            }
            let write =
                serde_json::from_value(body).map_err(|_| Problem::bad("回复片段格式无效。"))?;
            app.replies.publish(job.id, write)?;
            Ok(StatusCode::NO_CONTENT)
        })
        .await
}

async fn read_activity(
    State(app): State<App>,
    Path(conversation): Path<String>,
    Query(query): Query<activity::Query>,
) -> Result<Json<Value>> {
    app.store
        .run(move |_, db| app.activity.read(db, &conversation, query))
        .await
        .map(Json)
}

async fn read_subagents(
    State(app): State<App>,
    Path(conversation): Path<String>,
) -> Result<Json<Value>> {
    app.store
        .run(move |_, db| Ok(json!({"agents":crate::subagents::recent(db, &conversation, None)?})))
        .await
        .map(Json)
}

async fn stop_subagent(State(app): State<App>, Path(agent): Path<String>) -> Result<StatusCode> {
    app.store
        .run(move |_, db| {
            crate::subagents::stop(db, &agent)?;
            Ok(StatusCode::NO_CONTENT)
        })
        .await
}

async fn subagent_report(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| {
            if body["action"] == "status" {
                return crate::subagents::report(db, &device, &body);
            }
            let tx = write_transaction(db)?;
            device.authenticate(&tx)?;
            let result = crate::subagents::report(&tx, &device, &body)?;
            tx.commit()?;
            Ok(result)
        })
        .await
        .map(Json)
}

async fn publish_activity(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<StatusCode> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| {
            let tx = write_transaction(db)?;
            device.authenticate(&tx)?;
            app.activity.publish(&tx, &device, &body)?;
            Ok(StatusCode::NO_CONTENT)
        })
        .await
}

async fn claim(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    let claim = || {
        let device = device.clone();
        let body = body.clone();
        app.store
            .run(move |store, db| jobs::claim(store, db, &device, &body))
    };
    let ready = app.job_ready.notified();
    tokio::pin!(ready);
    // Subscribe before checking the queue so a concurrent submission cannot slip past us.
    ready.as_mut().enable();
    let mut job = claim().await?;
    if job.is_null() && body["wait_for_job"] == true {
        if tokio::time::timeout(Duration::from_secs(5), ready)
            .await
            .is_ok()
        {
            job = claim().await?;
        }
        if job.is_null() {
            return Ok(Json(json!({"idle":true})));
        }
    }
    Ok(Json(job))
}

async fn pulse(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    if body["wait_for_stop"] != true {
        return app
            .store
            .run(move |_, db| jobs::pulse(db, &device, &body))
            .await
            .map(Json);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        // Subscribe first so a stop cannot fall between the lease check and the wait.
        let stopped = app.reply_stopped.notified();
        tokio::pin!(stopped);
        stopped.as_mut().enable();
        let device = device.clone();
        let body = body.clone();
        let result = app
            .store
            .run(move |_, db| jobs::pulse(db, &device, &body))
            .await?;
        if result["active"] != true || tokio::time::timeout_at(deadline, stopped).await.is_err() {
            return Ok(Json(result));
        }
    }
}

async fn material_tool(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    if body["tool"] == "read_attachment" {
        return attachments::reader::tool(&app.store, device, body)
            .await
            .map(Json);
    }
    app.store
        .run(move |store, db| library::tool(store, db, &device, &body))
        .await
        .map(Json)
}

async fn finish(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    let finished = crate::validate::uuid(&body["id"])?;
    let result = app
        .store
        .run(move |store, db| jobs::finish(store, db, &device, &body))
        .await?;
    app.replies.refresh(Some(&finished));
    app.job_ready.notify_waiters();
    app.store.dot_changed().notify_one();
    Ok(Json(result))
}

async fn node_input(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Response> {
    let body = payload(input)?;
    let artifact = app
        .store
        .run(move |store, db| jobs::leased_input(store, db, &device, &body))
        .await?;
    download(artifact).await
}

async fn node_output(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    Path(job): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>> {
    let (id, lease) = output_identity(&job, &headers)?;
    let check = (device.clone(), id.clone(), lease.clone());
    if !app
        .store
        .run(move |_, db| jobs::authorize_output(db, &check.0, &check.1, &check.2))
        .await?
    {
        return Ok(Json(json!({"ignored":true})));
    }
    let blob = stage_original(&app.store, &headers, body, MAX_MATERIAL).await?;
    app.store
        .run(move |store, db| jobs::stage_output(store, db, &device, &id, &lease, blob))
        .await
        .map(Json)
}

async fn node_output_status(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    Path(job): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    let (id, lease) = output_identity(&job, &headers)?;
    app.store
        .run(move |_, db| jobs::output_status(db, &device, &id, &lease))
        .await
        .map(Json)
}

fn output_identity(job: &str, headers: &HeaderMap) -> Result<(String, String)> {
    let id = identifier(job)?;
    let lease = headers
        .get("x-lease")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .ok_or_else(|| Problem::bad("产物传输需要执行租约。"))?
        .to_owned();
    Ok((id, lease))
}

async fn download(artifact: Artifact) -> Result<Response> {
    let Artifact {
        blob,
        name,
        mime,
        start,
        length,
    } = artifact;
    let body = match blob {
        Blob::Disk(file) => {
            let mut file = File::from_std(file);
            file.seek(SeekFrom::Start(start)).await?;
            Body::from_stream(ReaderStream::new(file.take(length)))
        }
        Blob::Legacy(bytes) => {
            let start = usize::try_from(start).map_err(Problem::internal)?;
            let length = usize::try_from(length).map_err(Problem::internal)?;
            let end = start
                .checked_add(length)
                .filter(|end| *end <= bytes.len())
                .ok_or_else(|| Problem::internal(io::Error::other("invalid stored byte range")))?;
            Body::from(bytes.slice(start..end))
        }
    };
    let disposition = format!(
        "attachment; filename*=UTF-8''{}",
        utf8_percent_encode(&name, NON_ALPHANUMERIC)
    );
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
            (header::CONTENT_LENGTH, HeaderValue::from(length)),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&disposition).map_err(Problem::internal)?,
            ),
        ],
        body,
    )
        .into_response())
}
