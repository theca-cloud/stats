//! The public API, `/v1`: it changes only for a breaking change.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{StatusCode, header::LOCATION},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::{
    AppState,
    error::Error,
    input::{Component, Firsts, Platform, Report},
    sources::CE_PAGE,
    store,
};

/// A report is a few hundred bytes: more is refused before it is read.
const BODY_LIMIT: usize = 16 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/v1/check/{component}", get(check))
        .route("/v1/report", post(report))
        .route("/v1/installation/{uuid}", delete(erase))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

/// Answers while the database does.
async fn health(State(state): State<AppState>) -> Result<&'static str, StatusCode> {
    sqlx::query!(r#"SELECT 1 AS "ok!""#)
        .fetch_one(&state.pool)
        .await
        .map(|_| "ok")
        .map_err(|error| {
            tracing::error!(%error, "health check failed");
            StatusCode::SERVICE_UNAVAILABLE
        })
}

#[derive(Deserialize)]
struct CheckQuery {
    version: String,
    os: Option<String>,
    arch: Option<String>,
    package: Option<String>,
    /// `d`, `w`, `m`: the first check of its day, week, month.
    new: Option<String>,
}

/// Counts an update check, then answers it: an instance gets the newest CE
/// release (null until it was read once), a computer app is sent on to the
/// manifest of its latest release. Counted first, whatever the sources are.
async fn check(
    State(state): State<AppState>,
    Path(component): Path<String>,
    Query(query): Query<CheckQuery>,
) -> Result<Response, Error> {
    let component = Component::parse(&component)?;
    let platform = Platform::new(
        &query.version,
        query.os.as_deref(),
        query.arch.as_deref(),
        query.package.as_deref(),
    )?;
    let firsts = Firsts::parse(query.new.as_deref().unwrap_or(""))?;
    store::count_check(&state.pool, component, &platform, firsts).await?;
    Ok(match component {
        Component::Instance => {
            Json(json!({ "latest": state.latest_ce.get(), "url": CE_PAGE })).into_response()
        }
        Component::Computer => {
            (StatusCode::FOUND, [(LOCATION, state.computer_manifest)]).into_response()
        }
    })
}

async fn report(State(state): State<AppState>, body: Bytes) -> Result<StatusCode, Error> {
    let report = Report::parse(&body)?;
    store::store_report(&state.pool, &report).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn erase(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
) -> Result<StatusCode, Error> {
    let uuid = Uuid::parse_str(&uuid)
        .map_err(|_| Error::bad_request("invalid_uuid", "the id is not a UUID"))?;
    store::erase(&state.pool, uuid).await?;
    Ok(StatusCode::NO_CONTENT)
}
