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
    sync::Semaphore,
};
use tokio_util::io::ReaderStream;

use crate::{
    auth::{self, Device},
    dot,
    error::{Problem, Result},
    jobs::{self, Artifact},
    library, model_catalog, research,
    search::{self, Criteria},
    storage::{Blob, StagedBlob, Store},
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
}

pub(crate) fn router(store: Store, owner: [u8; 32]) -> Router {
    let app = App {
        store,
        owner,
        uploads: Arc::new(Semaphore::new(4)),
    };
    let owner_routes = Router::new()
        .merge(project_routes::routes())
        .route("/api/state", get(get_state))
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
            "/api/config",
            post(configure).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/connections/{provider}",
            post(save_connection)
                .delete(delete_connection)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/connections/{provider}/models", get(list_models))
        .route(
            "/api/jobs/{job}/retry",
            post(retry_task).layer(DefaultBodyLimit::max(SMALL_JSON)),
        )
        .route(
            "/api/jobs",
            post(submit)
                .layer(DefaultBodyLimit::max(INPUT_JSON))
                .layer(middleware::from_fn_with_state(app.clone(), limit_uploads)),
        )
        .route_layer(middleware::from_fn_with_state(app.clone(), owner_required));

    let node_routes = Router::new()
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
        .route("/api/health", get(|| async { health("crafting-table") }))
        // Older clients validate this marker before they use the API.
        .route("/api/v1/health", get(|| async { health("antou") }))
        .merge(owner_routes)
        .merge(node_routes)
        .fallback(|| async { Problem::missing("未找到此资源。") })
        .layer(middleware::from_fn(response_headers))
        .with_state(app)
}

fn health(service: &str) -> Json<Value> {
    Json(json!({"service":service,"protocol":1,"ok":true}))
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
}

async fn get_state(
    State(app): State<App>,
    query: std::result::Result<Query<StateQuery>, QueryRejection>,
) -> Result<Json<synchronization::StateResponse>> {
    let cursor = query.ok().and_then(|Query(query)| query.cursor);
    app.store
        .run(move |store, db| {
            Ok(synchronization::response(
                jobs::state(store, db)?,
                cursor.as_deref(),
            ))
        })
        .await
        .map(Json)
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

async fn material_action(
    State(app): State<App>,
    Path(project): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |store, db| library::material_action(store, db, &project, &body))
        .await
        .map(Json)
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
    let staged = stage_original(&app.store, &headers, body).await?;
    app.store
        .run(move |store, db| upload.commit(store, db, staged))
        .await
        .map(Json)
}

async fn stage_original(store: &Store, headers: &HeaderMap, body: Body) -> Result<StagedBlob> {
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if length.is_some_and(|length| length > MAX_MATERIAL) {
        return Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "原件大小超出限制。",
        ));
    }
    let staged = tokio::time::timeout(
        Duration::from_secs(300),
        store.stage_stream(body, MAX_MATERIAL),
    )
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

async fn configure(State(app): State<App>, input: JsonInput) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| jobs::configure(db, &body))
        .await
        .map(Json)
}

async fn retry_task(
    State(app): State<App>,
    Path(job): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| jobs::retry(db, &job, &body))
        .await
        .map(Json)
}

async fn submit(State(app): State<App>, input: JsonInput) -> Result<(StatusCode, Json<Value>)> {
    let body = payload(input)?;
    let created = app
        .store
        .run(move |store, db| jobs::submit(store, db, body))
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn claim(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |store, db| jobs::claim(store, db, &device, &body))
        .await
        .map(Json)
}

async fn pulse(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| jobs::pulse(db, &device, &body))
        .await
        .map(Json)
}

async fn material_tool(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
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
    app.store
        .run(move |store, db| jobs::finish(store, db, &device, &body))
        .await
        .map(Json)
}

async fn node_input(
    State(app): State<App>,
    Extension(device): Extension<Device>,
    input: JsonInput,
) -> Result<Response> {
    let body = payload(input)?;
    let artifact = app
        .store
        .run(move |store, db| research::leased_input(store, db, &device, &body))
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
    let blob = stage_original(&app.store, &headers, body).await?;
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
