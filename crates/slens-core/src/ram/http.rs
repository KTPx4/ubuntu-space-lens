//! REST routes of the RAM view, merged into `server::router` and `ApiDoc`.

use super::procfs::Manager;
use super::stop::StopRequest;
use super::*;
use crate::model::{Envelope, Plan};
use crate::server::{AppState, trim_heap};
use crate::service::{ApiError, ApiResult, Caller};
use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use utoipa::OpenApi;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> ApiResult<T> + Send + 'static) -> ApiResult<T> {
    let r = tokio::task::spawn_blocking(f).await.map_err(|e| ApiError::new(500, format!("task failed: {e}")))?;
    trim_heap();
    r
}

#[utoipa::path(get, path = "/v1/ram", params(RamQuery), responses((status = 200, description = "{meta, data}: live memory totals, top apps/processes/units by RAM (read scope). Lists hold `limit` rows; the rest is summed in `*_other`.", body = RamSample), (status = 400, body = ApiError)))]
async fn ram(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Query(q): Query<RamQuery>,
) -> ApiResult<Json<Envelope<RamSample>>> {
    blocking(move || st.svc.ram(&q, &c)).await.map(Json)
}

#[utoipa::path(post, path = "/v1/ram/stop", request_body = StopRequest, responses((status = 200, description = "A pending stop plan (propose scope). A human approves it; then POST /v1/plans/{id}/execute within 5 minutes.", body = Plan), (status = 422, description = "Refused: a target is protected", body = ApiError), (status = 400, body = ApiError)))]
async fn ram_stop(State(st): State<AppState>, Extension(c): Extension<Caller>, Json(r): Json<StopRequest>) -> ApiResult<Json<Plan>> {
    blocking(move || st.svc.ram_stop_plan(&r, &c)).await.map(Json)
}

#[derive(OpenApi)]
#[openapi(
    paths(ram, ram_stop),
    components(schemas(
        RamSample,
        MemTotals,
        MemPressure,
        RamCounts,
        RamGroup,
        RamProcess,
        RamUnit,
        RamRest,
        RamSuggestion,
        GroupKind,
        StopVia,
        Manager,
        StopRequest
    ))
)]
pub struct RamApi;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/ram", get(ram)).route("/v1/ram/stop", post(ram_stop))
}
