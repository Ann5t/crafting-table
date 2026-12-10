use super::{
    App, JsonInput, PreviewQuery, SMALL_JSON, download, payload, preview_permit, render_preview,
};
use crate::{
    discovery,
    error::{Problem, Result},
    library::chat_materials,
    previews, project_history, research,
    storage::now,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/conversations/{id}/project", post(associate))
        .route("/api/projects/{p}", delete(delete_project))
        .route("/api/projects/{p}/timeline", get(timeline).post(note))
        .route("/api/projects/{p}/sources", get(sources).post(edit_source))
        .route(
            "/api/projects/{p}/materials/from-chat",
            post(save_chat_material),
        )
        .route("/api/projects/{p}/materials/{id}/history", get(history))
        .route(
            "/api/projects/{p}/materials/{id}/versions/{revision}",
            get(version),
        )
        .route(
            "/api/projects/{p}/materials/{id}/versions/{revision}/preview/{page}",
            get(version_preview),
        )
        .route(
            "/api/projects/{p}/materials/{id}/versions/{revision}/text",
            get(version_text),
        )
        .layer(DefaultBodyLimit::max(SMALL_JSON))
}

async fn delete_project(State(app): State<App>, Path(id): Path<String>) -> Result<StatusCode> {
    app.store
        .run(move |_, db| crate::library::delete_empty_project(db, &id))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn associate(
    State(app): State<App>,
    Path(id): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| project_history::associate(db, &id, &body))
        .await
        .map(Json)
}
#[derive(Deserialize)]
struct Page {
    before: Option<f64>,
    offset: Option<u32>,
    focus: Option<String>,
}
async fn timeline(
    State(app): State<App>,
    Path(p): Path<String>,
    Query(page): Query<Page>,
) -> Result<Json<Value>> {
    let before = page.before.filter(|v| v.is_finite()).unwrap_or_else(now);
    app.store
        .run(move |_, db| match page.focus {
            Some(id) => project_history::decision(db, &p, &id),
            None => project_history::timeline(db, &p, before, page.offset.unwrap_or(0)),
        })
        .await
        .map(Json)
}
async fn note(
    State(app): State<App>,
    Path(p): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| research::note(db, &p, &body))
        .await
        .map(Json)
}
async fn history(
    State(app): State<App>,
    Path((p, id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    app.store
        .run(move |_, db| project_history::history(db, &p, &id))
        .await
        .map(Json)
}
async fn save_chat_material(
    State(app): State<App>,
    Path(p): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |store, db| chat_materials::save(store, db, &p, &body))
        .await
        .map(Json)
}
async fn version(
    State(app): State<App>,
    Path((p, id, rev)): Path<(String, String, i64)>,
) -> Result<Response> {
    download(
        app.store
            .run(move |store, db| project_history::version(store, db, &p, &id, rev))
            .await?,
    )
    .await
}

async fn version_preview(
    State(app): State<App>,
    Path((project, id, revision, page)): Path<(String, String, i64, u16)>,
    Query(query): Query<PreviewQuery>,
) -> Result<Response> {
    if page == 0 {
        return Err(Problem::missing("未找到该预览页。"));
    }
    let permit = preview_permit(app.previews)?;
    let artifact = app
        .store
        .run(move |store, db| project_history::version(store, db, &project, &id, revision))
        .await?;
    if !previews::is_pdf(&artifact) {
        let image = artifact.name.rsplit_once('.').is_some_and(|(_, ext)| {
            ["png", "jpg", "jpeg", "webp", "gif"]
                .iter()
                .any(|format| ext.eq_ignore_ascii_case(format))
        });
        if !image || page != 1 {
            return Err(Problem::missing("该版本没有此预览。可下载原件查看。"));
        }
    }
    render_preview(artifact, page, query.thumbnail, permit).await
}

async fn version_text(
    State(app): State<App>,
    Path((project, id, revision)): Path<(String, String, i64)>,
) -> Result<String> {
    app.store
        .run(move |_, db| project_history::version_text(db, &project, &id, revision))
        .await
}

async fn sources(State(app): State<App>, Path(p): Path<String>) -> Result<Json<Value>> {
    app.store
        .run(move |_, db| discovery::sources(db, &p))
        .await
        .map(Json)
}
async fn edit_source(
    State(app): State<App>,
    Path(p): Path<String>,
    input: JsonInput,
) -> Result<Json<Value>> {
    let body = payload(input)?;
    app.store
        .run(move |_, db| discovery::edit_source(db, &p, &body))
        .await
        .map(Json)
}
