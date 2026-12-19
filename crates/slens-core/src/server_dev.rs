//! REST routes of the Dev tab, merged into `server::router` (auth applies) and
//! into the OpenAPI document. Plans use `POST /v1/plans` with `kind: dev_clean`.

use crate::dev::{DevArtifact, DevCleanRequest, DevKind, DevProject};
use crate::model::Envelope;
use crate::server::{AppState, DryRunParam, blocking};
use crate::service::{ApiError, Caller};
use crate::service_dev::{DevListing, DevQuery};
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde_json::Value;
use utoipa::OpenApi;

#[utoipa::path(get, path = "/v1/dev/projects", params(DevQuery), responses((status = 200, description = "Dev projects with their dependency/build folders, from cache", body = DevListing)))]
async fn dev_projects(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Query(q): Query<DevQuery>,
) -> Result<Json<Envelope<DevListing>>, ApiError> {
    blocking(move || st.svc.dev_projects(&q, &c)).await.map(Json)
}

#[utoipa::path(get, path = "/v1/dev/projects/{id}", params(("id" = String, Path, description = "Project id (dp_…), artifact id (da_…) or URL-encoded path")), responses((status = 200, body = DevProject), (status = 404, body = ApiError)))]
async fn dev_project(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<Json<Envelope<DevProject>>, ApiError> {
    blocking(move || st.svc.dev_project(&id, &c)).await.map(Json)
}

#[utoipa::path(post, path = "/v1/dev/projects/{id}/open", params(("id" = String, Path), DryRunParam), responses((status = 200, description = "Folder shown in the file manager")))]
async fn dev_open(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    Query(d): Query<DryRunParam>,
) -> Result<Json<Value>, ApiError> {
    blocking(move || st.svc.dev_open(&id, d.dry_run.unwrap_or(false), &c)).await.map(Json)
}

#[derive(OpenApi)]
#[openapi(paths(dev_projects, dev_project, dev_open), components(schemas(DevProject, DevArtifact, DevKind, DevListing, DevCleanRequest)))]
pub struct DevApi;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/dev/projects", get(dev_projects))
        .route("/v1/dev/projects/{id}", get(dev_project))
        .route("/v1/dev/projects/{id}/open", post(dev_open))
}
