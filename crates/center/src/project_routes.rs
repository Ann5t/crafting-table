use super::{App, JsonInput, SMALL_JSON, download, payload};
use crate::{
    discovery, error::Result, library::chat_materials, project_history, research, storage::now,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/conversations/{id}/project", post(associate))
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
        .layer(DefaultBodyLimit::max(SMALL_JSON))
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
