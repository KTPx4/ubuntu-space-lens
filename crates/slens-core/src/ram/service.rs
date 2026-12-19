//! Service methods of the RAM view (kept out of `service.rs`).

use super::stop::StopRequest;
use super::{DEFAULT_LIMIT, RamQuery, RamSample, View};
use crate::model::{Envelope, Meta, Plan, UNTRUSTED_NOTICE};
use crate::service::{ApiError, ApiResult, Caller, Service};
use crate::store::Store;
use crate::tokens::Scope;
use serde_json::json;

impl Service {
    /// Live memory sample (`GET /v1/ram`). Never cached, never stale.
    pub fn ram(&self, q: &RamQuery, caller: &Caller) -> ApiResult<Envelope<RamSample>> {
        caller.require(Scope::Read)?;
        let view = View::parse(q.view.as_deref()).ok_or_else(|| ApiError::bad("view must be totals, groups, processes, units or all"))?;
        let data = super::sample(&self.env, view, q.limit.unwrap_or(DEFAULT_LIMIT), q.group.as_deref());
        let meta = Meta { as_of: Some(data.as_of), age_seconds: Some(0), notice: UNTRUSTED_NOTICE.into(), ..Default::default() };
        Ok(Envelope { meta, data })
    }

    /// Create a stop plan (`POST /v1/ram/stop`). It still needs human approval.
    pub fn ram_stop_plan(&self, req: &StopRequest, caller: &Caller) -> ApiResult<Plan> {
        caller.require(Scope::Propose)?;
        let params = serde_json::to_value(req).unwrap_or_default();
        match super::stop::create(&self.env, req, &caller.actor) {
            Ok(p) => {
                Store::open_rw(&self.env).map_err(ApiError::internal)?.save_plan(&p)?;
                crate::audit::record(
                    &self.env,
                    &caller.actor,
                    "plan_create",
                    &json!({ "kind": "stop", "req": params }),
                    &format!("created {}", p.id),
                );
                Ok(p)
            }
            Err(e) => {
                let err: ApiError = e.into();
                crate::audit::record(
                    &self.env,
                    &caller.actor,
                    "plan_create",
                    &json!({ "kind": "stop", "req": params }),
                    &format!("refused: {err}"),
                );
                Err(err)
            }
        }
    }
}
