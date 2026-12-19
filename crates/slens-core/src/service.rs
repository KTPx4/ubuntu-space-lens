//! The API service. REST handlers, MCP tools, CLI commands and the GUI all go
//! through these functions, so behaviour and scope checks are identical.

use crate::config::Config;
use crate::env::Env;
use crate::model::*;
use crate::planner::{self, CleanupRequest, PlanCtx, PlanError, UninstallRequest, UpdateRequest};
use crate::query::{self, ListQuery};
use crate::scan::Scope as ScanScope;
use crate::store::Store;
use crate::tokens::Scope;
use crate::util::{human_bytes, now};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiError {
    /// HTTP-style status code.
    pub code: u16,
    pub error: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

impl ApiError {
    pub fn new(code: u16, msg: impl Into<String>) -> Self {
        ApiError { code, error: msg.into(), reasons: Vec::new() }
    }
    pub fn not_found(what: &str) -> Self {
        Self::new(404, format!("not found: {what}"))
    }
    pub fn bad(msg: impl Into<String>) -> Self {
        Self::new(400, msg)
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::new(403, msg)
    }
    pub fn internal(e: anyhow::Error) -> Self {
        Self::new(500, format!("{e:#}"))
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)?;
        for r in &self.reasons {
            write!(f, "\n  - {r}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError::internal(e)
    }
}

impl From<PlanError> for ApiError {
    fn from(e: PlanError) -> Self {
        match e {
            PlanError::Blocked(r) => ApiError { code: 422, error: "refused: the plan would touch protected packages".into(), reasons: r },
            PlanError::BadRequest(m) => ApiError::bad(m),
            PlanError::Internal(e) => ApiError::internal(e),
        }
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Who is calling and with which scopes.
#[derive(Debug, Clone)]
pub struct Caller {
    /// `cli`, `cli-tty`, `gui`, `mcp:<client>`, `api:<token>`, `daemon`.
    pub actor: String,
    pub scopes: Vec<Scope>,
}

impl Caller {
    pub fn new(actor: impl Into<String>, scopes: &[Scope]) -> Self {
        Caller { actor: actor.into(), scopes: scopes.to_vec() }
    }
    pub fn require(&self, s: Scope) -> ApiResult<()> {
        if self.scopes.contains(&s) {
            Ok(())
        } else if s == Scope::Approve {
            Err(ApiError::forbidden(format!(
                "approval is human-only (caller {}): the user approves in the SpaceLens app (Cleanup -> Plans) or runs `slens plan approve <id>` in a terminal",
                self.actor
            )))
        } else {
            Err(ApiError::forbidden(format!(
                "scope '{}' required (caller {} has {:?}); enable it explicitly, e.g. `slens mcp --scopes read,propose,execute`",
                serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
                self.actor,
                self.scopes
            )))
        }
    }
    pub fn is_ai(&self) -> bool {
        self.actor.starts_with("mcp") || self.actor.starts_with("api")
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum RefreshPolicy {
    /// Return the cache immediately (default), with a warning when stale.
    #[default]
    Never,
    /// Run an incremental `apps` refresh first if the cache is stale.
    IfStale,
    /// Always refresh `apps` first.
    Always,
}

impl RefreshPolicy {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "never" => RefreshPolicy::Never,
            "if_stale" => RefreshPolicy::IfStale,
            "always" => RefreshPolicy::Always,
            _ => return None,
        })
    }
}

/// Hook used by the daemon to run scans in its scan manager.
pub type ScanHook = Arc<dyn Fn(ScanScope, bool, bool) -> ApiResult<Value> + Send + Sync>;
/// Hook used by the daemon to report scan state for `status`.
pub type StateHook = Arc<dyn Fn() -> (bool, Option<Progress>) + Send + Sync>;

#[derive(Clone)]
pub struct Service {
    pub env: Env,
    pub scan_hook: Option<ScanHook>,
    pub state_hook: Option<StateHook>,
    /// When true (inside the daemon), never try to reach the daemon socket.
    pub is_daemon: bool,
}

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema)]
pub struct RefreshRequest {
    /// `apps` (default), `dirs`, `updates`, `dev` (dev projects), `all` (everything).
    pub scope: Option<String>,
    /// Wait for completion (default false: returns immediately).
    pub wait: Option<bool>,
    /// Re-measure everything instead of incremental.
    pub full: Option<bool>,
}

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema)]
pub struct TagRequest {
    pub tag: String,
    /// `add` (default) or `rm`.
    pub action: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema)]
pub struct ShortcutRequest {
    /// `add` or `remove`.
    pub action: String,
    pub target: crate::actions::ShortcutTarget,
}

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema)]
pub struct TokenRequest {
    pub name: String,
    /// Any of `read`, `propose`, `execute`.
    pub scopes: Vec<String>,
    /// Days until expiry (0 = never, default 90).
    pub days: Option<u32>,
}

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema, Default)]
pub struct ApproveRequest {
    /// Required when the plan's `strong_confirm_required` is true.
    pub strong_confirm: Option<bool>,
}

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema, Default)]
pub struct ExecuteRequest {
    pub dry_run: Option<bool>,
}

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CreatePlanRequest {
    Cleanup(CleanupRequest),
    Uninstall(UninstallRequest),
    Update(UpdateRequest),
    DevClean(crate::dev::DevCleanRequest),
}

fn env_meta(svc: &Service, store: Option<&Store>, cfg: &Config) -> Meta {
    let scanning = svc.state_hook.as_ref().map(|h| h().0).unwrap_or(false);
    query::freshness(&svc.env, store, cfg, scanning)
}

impl Service {
    pub fn new(env: Env) -> Self {
        Service { env, scan_hook: None, state_hook: None, is_daemon: false }
    }

    pub fn cfg(&self) -> Config {
        Config::load(&self.env)
    }

    fn ro(&self) -> ApiResult<Option<Store>> {
        Store::open_ro(&self.env).map_err(ApiError::internal)
    }

    fn rw(&self) -> ApiResult<Store> {
        Store::open_rw(&self.env).map_err(ApiError::internal)
    }

    /// Open the cache for reading, scanning first if it never ran or if the
    /// refresh policy asks for it.
    pub fn ensure(&self, policy: RefreshPolicy, caller: &Caller) -> ApiResult<Store> {
        let cfg = self.cfg();
        let store = self.ro()?;
        let need = match (&store, policy) {
            (None, _) => true,
            (Some(s), _) if s.meta_get("apps_at").is_none() => true,
            (Some(_), RefreshPolicy::Always) => true,
            (Some(s), RefreshPolicy::IfStale) => query::freshness(&self.env, Some(s), &cfg, false).stale,
            _ => false,
        };
        if need {
            drop(store);
            self.refresh(&RefreshRequest { scope: Some("apps".into()), wait: Some(true), full: None }, caller, true)?;
        }
        self.ro()?.ok_or_else(|| ApiError::new(503, "cache is empty and the first scan failed"))
    }

    pub fn ping(&self) -> Value {
        json!({ "ok": true, "version": crate::VERSION })
    }

    pub fn status(&self) -> ApiResult<Envelope<Status>> {
        let cfg = self.cfg();
        let store = self.ro()?;
        let meta = env_meta(self, store.as_ref(), &cfg);
        let (scanning, progress) = self.state_hook.as_ref().map(|h| h()).unwrap_or((false, None));
        let daemon_running = self.is_daemon || crate::client::daemon_alive(&self.env.socket);
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        let mut st = Status {
            version: crate::VERSION.into(),
            db_path: self.env.db_path().to_string_lossy().into(),
            snapshot_path: self.env.snapshot_md().to_string_lossy().into(),
            daemon_running,
            scanning,
            progress,
            disk: crate::util::disk_usage(&self.env.disk_path()),
            atime_mode: crate::util::atime_mode(&mounts, "/"),
            ..Default::default()
        };
        if let Some(s) = &store {
            st.scans = ScanTimes {
                apps_at: s.meta_i64("apps_at"),
                sizes_at: s.meta_i64("sizes_at"),
                dirs_at: s.meta_i64("dirs_at"),
                updates_at: s.meta_i64("updates_at"),
                last_duration_ms: s.meta_i64("last_duration_ms").map(|v| v as u64),
                last_scope: s.meta_get("last_scope"),
            };
            let mut st_counts = std::collections::BTreeMap::new();
            if let Ok(mut q) = s.conn.prepare("SELECT source, COUNT(*) FROM apps GROUP BY source")
                && let Ok(rows) = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            {
                for (k, v) in rows.flatten() {
                    st_counts.insert(k, v as usize);
                }
            }
            st.counts = st_counts;
            st.tracker = TrackerInfo {
                enabled: cfg.tracker_enabled,
                tracking_since: query::tracking_since(s, &cfg),
                apps_seen: s.usage().map(|u| u.len()).unwrap_or(0),
            };
        }
        Ok(Envelope { meta, data: st })
    }

    /// The snapshot (`snapshot.md` / `snapshot.json`), regenerated if missing.
    pub fn overview(&self, format: &str, caller: &Caller) -> ApiResult<Value> {
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let cfg = self.cfg();
        let meta = env_meta(self, Some(&store), &cfg);
        let path = if format == "json" { self.env.snapshot_json() } else { self.env.snapshot_md() };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                let b = crate::snapshot::build(&self.env, &cfg, &store)?;
                if format == "json" { serde_json::to_string_pretty(&b.json).unwrap_or_default() } else { b.md }
            }
        };
        if format == "json" {
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            return Ok(json!({ "meta": meta, "data": v }));
        }
        Ok(json!({ "meta": meta, "data": { "format": "markdown", "path": path.to_string_lossy(), "snapshot": text } }))
    }

    pub fn summary(&self, policy: RefreshPolicy, caller: &Caller) -> ApiResult<Envelope<Summary>> {
        let store = self.ensure(policy, caller)?;
        let cfg = self.cfg();
        let view = query::load_view(&store, &cfg)?;
        let rec = store.load_reclaimable()?;
        let ups = store.load_updates()?;
        let mut s = Summary { disk: crate::util::disk_usage(&self.env.disk_path()), unused_days: cfg.unused_days, ..Default::default() };
        for a in &view.apps {
            *s.counts.entry(a.source().as_str().into()).or_default() += 1;
            *s.bytes_by_source.entry(a.source().as_str().into()).or_default() += a.size_on_disk.or(a.installed_size_est).unwrap_or(0);
            s.total_app_bytes += a.size_on_disk.or(a.installed_size_est).unwrap_or(0);
            s.user_data_bytes += a.user_data_size;
            s.cache_bytes += a.cache_size;
            if a.is_orphan {
                s.orphans += 1;
                s.orphan_bytes += a.size_on_disk.unwrap_or(0);
            }
            if a.has_tag("unused") {
                s.unused += 1;
                s.unused_bytes += a.total_bytes();
            }
        }
        s.reclaimable_bytes = rec.iter().map(|r| r.bytes).sum();
        s.updates = ups.len();
        Ok(Envelope { meta: env_meta(self, Some(&store), &cfg), data: s })
    }

    pub fn list(&self, q: &ListQuery, policy: RefreshPolicy, caller: &Caller) -> ApiResult<Envelope<Vec<Value>>> {
        let store = self.ensure(policy, caller)?;
        let cfg = self.cfg();
        let view = query::load_view(&store, &cfg)?;
        let sorted = query::filter_sort(&view.apps, q).map_err(ApiError::bad)?;
        let mut meta = env_meta(self, Some(&store), &cfg);
        let page = query::page(&sorted, q, &mut meta);
        let data = page.iter().map(|a| query::project(a, q.fields.as_deref())).collect();
        Ok(Envelope { meta, data })
    }

    pub fn get(&self, id: &str, fields: Option<&str>, caller: &Caller) -> ApiResult<Envelope<Value>> {
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let cfg = self.cfg();
        let a = query::load_app(&store, &cfg, id)?.ok_or_else(|| ApiError::not_found(id))?;
        let mut v = query::project(&a, Some(fields.unwrap_or("all")));
        if let Value::Object(m) = &mut v {
            m.insert("last_used_note".into(), json!(last_used_note(&a)));
            m.insert("installed_at_note".into(), json!(installed_note(&a)));
        }
        Ok(Envelope { meta: env_meta(self, Some(&store), &cfg), data: v })
    }

    pub fn search(&self, q: &str, limit: Option<usize>, fields: Option<&str>, caller: &Caller) -> ApiResult<Envelope<Vec<Value>>> {
        self.list(
            &ListQuery { q: Some(q.into()), limit, sort: Some("total".into()), fields: fields.map(str::to_string), ..Default::default() },
            RefreshPolicy::Never,
            caller,
        )
    }

    pub fn top(
        &self,
        by: &str,
        limit: Option<usize>,
        apps_only: bool,
        fields: Option<&str>,
        caller: &Caller,
    ) -> ApiResult<Envelope<Vec<Value>>> {
        let sort = match by {
            "size" | "data" | "cache" | "total" => by,
            other => return Err(ApiError::bad(format!("bad 'by' value '{other}' (size|data|cache|total)"))),
        };
        self.list(
            &ListQuery {
                sort: Some(sort.into()),
                limit: Some(limit.unwrap_or(20)),
                apps_only: Some(apps_only),
                fields: fields.map(str::to_string),
                ..Default::default()
            },
            RefreshPolicy::Never,
            caller,
        )
    }

    pub fn unused(
        &self,
        days: Option<u32>,
        limit: Option<usize>,
        include_unknown: bool,
        fields: Option<&str>,
        caller: &Caller,
    ) -> ApiResult<Envelope<Vec<Value>>> {
        let cfg = self.cfg();
        let mut r = self.list(
            &ListQuery {
                unused_days: Some(days.unwrap_or(cfg.unused_days)),
                include_unknown: Some(include_unknown),
                apps_only: Some(true),
                sort: Some("total".into()),
                limit: Some(limit.unwrap_or(20)),
                fields: fields.map(str::to_string),
                ..Default::default()
            },
            RefreshPolicy::Never,
            caller,
        )?;
        let store = self.ro()?;
        let ts = store.as_ref().and_then(|s| query::tracking_since(s, &cfg));
        r.meta.warning = Some(format!(
            "{}last_used comes from: tracker (process seen running; reliable only after tracking_since={}), recent_files, atime ({}), data_mtime (weak).",
            r.meta.warning.clone().map(|w| format!("{w} ")).unwrap_or_default(),
            ts.map(ts_opt::to_rfc3339).unwrap_or_else(|| "not started".into()),
            crate::util::atime_mode(&std::fs::read_to_string("/proc/mounts").unwrap_or_default(), "/")
        ));
        Ok(r)
    }

    pub fn orphans(&self, limit: Option<usize>, fields: Option<&str>, caller: &Caller) -> ApiResult<Envelope<Vec<Value>>> {
        self.list(
            &ListQuery {
                tag: Some("orphan".into()),
                limit: Some(limit.unwrap_or(100)),
                fields: fields.map(str::to_string),
                ..Default::default()
            },
            RefreshPolicy::Never,
            caller,
        )
    }

    pub fn reclaimable(&self, caller: &Caller) -> ApiResult<Envelope<Value>> {
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let cfg = self.cfg();
        let rec = store.load_reclaimable()?;
        let total: u64 = rec.iter().map(|r| r.bytes).sum();
        Ok(Envelope {
            meta: env_meta(self, Some(&store), &cfg),
            data: json!({ "total_bytes": total, "total_human": human_bytes(total), "items": rec, "as_of_dirs": store.meta_i64("dirs_at").map(ts_opt::to_rfc3339) }),
        })
    }

    pub fn updates(&self, caller: &Caller) -> ApiResult<Envelope<Value>> {
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let cfg = self.cfg();
        let ups = store.load_updates()?;
        let mut meta = env_meta(self, Some(&store), &cfg);
        let checked = store.meta_i64("updates_at");
        if checked.is_none() {
            meta.warning = Some("Updates were never checked: call refresh with scope 'updates'.".into());
        }
        Ok(Envelope { meta, data: json!({ "checked_at": checked.map(ts_opt::to_rfc3339), "count": ups.len(), "updates": ups }) })
    }

    pub fn user_dirs(&self, limit: usize, caller: &Caller) -> ApiResult<Envelope<Value>> {
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let cfg = self.cfg();
        let d = store.load_user_dirs(limit.clamp(1, 500))?;
        Ok(Envelope { meta: env_meta(self, Some(&store), &cfg), data: json!(d) })
    }

    pub fn tags_list(&self, caller: &Caller) -> ApiResult<Value> {
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let cfg = self.cfg();
        let view = query::load_view(&store, &cfg)?;
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for a in &view.apps {
            for t in &a.tags {
                *counts.entry(t.clone()).or_default() += 1;
            }
        }
        let user: Vec<String> = store.user_tags()?.into_values().flatten().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        Ok(json!({ "counts": counts, "user_tags": user, "auto_tags": crate::tagger::ALL_AUTO_TAGS }))
    }

    pub fn tag(&self, id: &str, req: &TagRequest, caller: &Caller) -> ApiResult<Value> {
        caller.require(Scope::Propose)?;
        crate::tagger::validate_user_tag(&req.tag).map_err(ApiError::bad)?;
        let store = self.rw()?;
        if store.get_app(id)?.is_none() {
            return Err(ApiError::not_found(id));
        }
        let changed = match req.action.as_deref().unwrap_or("add") {
            "add" => store.add_tag(id, &req.tag)?,
            "rm" | "remove" => store.rm_tag(id, &req.tag)?,
            o => return Err(ApiError::bad(format!("bad action '{o}' (add|rm)"))),
        };
        crate::audit::record(&self.env, &caller.actor, "tag", &json!({"id": id, "tag": req.tag, "action": req.action}), "ok");
        Ok(json!({ "id": id, "tag": req.tag, "changed": changed }))
    }

    /// Refresh the cache. The ONLY way to trigger a rescan. Incremental.
    pub fn refresh(&self, req: &RefreshRequest, caller: &Caller, internal: bool) -> ApiResult<Value> {
        let scope = ScanScope::parse(req.scope.as_deref().unwrap_or("apps"))
            .ok_or_else(|| ApiError::bad("scope must be apps, dirs, updates, dev or all"))?;
        let wait = req.wait.unwrap_or(false);
        let full = req.full.unwrap_or(false);
        let cfg = self.cfg();
        if caller.is_ai() && !internal {
            caller.require(Scope::Read)?;
            if let Ok(store) = self.rw() {
                let last = store.meta_i64("last_ai_refresh_at").unwrap_or(0);
                let wait_s = cfg.refresh_min_interval_secs as i64 - (now() - last);
                if wait_s > 0 {
                    return Ok(json!({ "started": false, "rate_limited": true, "retry_after_seconds": wait_s,
                        "message": "Refresh rate-limited; the cache is fresh enough. Read it instead." }));
                }
                let _ = store.meta_set("last_ai_refresh_at", &now().to_string());
            }
        }
        if let Some(h) = &self.scan_hook {
            return h(scope, wait, full);
        }
        if !self.is_daemon && crate::client::daemon_alive(&self.env.socket) {
            let body = serde_json::to_vec(&json!({ "scope": scope.as_str(), "wait": wait, "full": full })).unwrap_or_default();
            let r = crate::client::request(
                &self.env.socket,
                "POST",
                "/v1/refresh",
                Some(&body),
                &[],
                std::time::Duration::from_secs(if wait { 900 } else { 10 }),
            )
            .map_err(ApiError::internal)?;
            return r.json().map_err(ApiError::internal);
        }
        if wait {
            let quiet = |_: &Progress| {};
            let rep = crate::scan::run(&self.env, &cfg, &crate::scan::ScanOptions { scope, full, progress: &quiet })?;
            crate::audit::record(&self.env, &caller.actor, "refresh", &json!({"scope": scope.as_str()}), "ok");
            return Ok(json!({ "started": true, "finished": true, "report": rep }));
        }
        // No daemon: run detached so the caller returns immediately.
        std::process::Command::new(crate::slens_exe())
            .args(["refresh", "--scope", scope.as_str(), "--wait", "--quiet"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| ApiError::internal(e.into()))?;
        Ok(json!({ "started": true, "finished": false, "message": "Refresh started in the background; poll get_status." }))
    }

    fn plan_ctx_parts(&self, caller: &Caller) -> ApiResult<(Config, query::View, Vec<Reclaimable>, Vec<UpdateInfo>)> {
        let store = self.ensure(RefreshPolicy::IfStale, caller)?;
        let cfg = self.cfg();
        let view = query::load_view(&store, &cfg)?;
        Ok((cfg, view, store.load_reclaimable()?, store.load_updates()?))
    }

    pub fn plan_create(&self, req: &CreatePlanRequest, caller: &Caller) -> ApiResult<Plan> {
        caller.require(Scope::Propose)?;
        let (cfg, view, rec, ups) = self.plan_ctx_parts(caller)?;
        let (protect, native_arch) = planner::protect_ctx(&self.env, &cfg);
        let ctx = PlanCtx { env: &self.env, cfg: &cfg, view: &view, reclaim: &rec, updates: &ups, protect, native_arch };
        let res = match req {
            CreatePlanRequest::Cleanup(r) => planner::create_cleanup(&ctx, r, &caller.actor),
            CreatePlanRequest::Uninstall(r) => planner::create_uninstall(&ctx, r, &caller.actor),
            CreatePlanRequest::Update(r) => planner::create_update(&ctx, r, &caller.actor),
            CreatePlanRequest::DevClean(r) => crate::dev::create_plan(&self.env, &cfg, r, &caller.actor),
        };
        let params = serde_json::to_value(req).unwrap_or(Value::Null);
        match res {
            Ok(p) => {
                self.rw()?.save_plan(&p)?;
                crate::audit::record(
                    &self.env,
                    &caller.actor,
                    "plan_create",
                    &params,
                    &format!("created {} ({} bytes est.)", p.id, p.est_bytes),
                );
                Ok(p)
            }
            Err(e) => {
                let err: ApiError = e.into();
                crate::audit::record(&self.env, &caller.actor, "plan_create", &params, &format!("refused: {err}"));
                Err(err)
            }
        }
    }

    pub fn plan_get(&self, id: &str) -> ApiResult<Plan> {
        let store = self.ro()?.ok_or_else(|| ApiError::not_found(id))?;
        store.load_plan(id)?.ok_or_else(|| ApiError::not_found(id))
    }

    pub fn plan_list(&self, limit: usize, status: Option<&str>) -> ApiResult<Vec<Value>> {
        let Some(store) = self.ro()? else { return Ok(Vec::new()) };
        let plans = store.list_plans(limit.clamp(1, 200))?;
        Ok(plans
            .into_iter()
            .filter(|p| status.is_none_or(|s| p.status.as_str() == s))
            .map(|p| {
                json!({ "id": p.id, "title": p.title, "kind": p.kind, "status": p.status, "created_at": ts_opt::to_rfc3339(p.created_at),
                        "created_by": p.created_by, "est_bytes": p.est_bytes, "est_human": human_bytes(p.est_bytes), "risk": p.risk,
                        "steps": p.steps.len(), "requires_root": p.requires_root,
                        "freed_bytes_measured": p.result.as_ref().map(|r| r.freed_bytes_measured) })
            })
            .collect())
    }

    pub fn plan_approve(&self, id: &str, via: &str, strong: bool, caller: &Caller) -> ApiResult<Plan> {
        caller.require(Scope::Approve)?;
        let store = self.rw()?;
        let mut p = store.load_plan(id)?.ok_or_else(|| ApiError::not_found(id))?;
        planner::approve(&mut p, via, strong).map_err(|e| ApiError::new(409, e))?;
        store.save_plan(&p)?;
        crate::audit::record(&self.env, &caller.actor, "plan_approve", &json!({"id": id, "via": via, "hash": p.content_hash}), "approved");
        Ok(p)
    }

    pub fn plan_reject(&self, id: &str, caller: &Caller) -> ApiResult<Plan> {
        caller.require(Scope::Approve)?;
        let store = self.rw()?;
        let mut p = store.load_plan(id)?.ok_or_else(|| ApiError::not_found(id))?;
        planner::reject(&mut p).map_err(|e| ApiError::new(409, e))?;
        store.save_plan(&p)?;
        crate::audit::record(&self.env, &caller.actor, "plan_reject", &json!({"id": id}), "rejected");
        Ok(p)
    }

    pub fn plan_execute(&self, id: &str, dry_run: bool, caller: &Caller, runner: &dyn crate::executor::RootRunner) -> ApiResult<Plan> {
        if !dry_run {
            caller.require(Scope::Execute)?;
        }
        let store = self.rw()?;
        let p = store.load_plan(id)?.ok_or_else(|| ApiError::not_found(id))?;
        if !dry_run && let Err(e) = planner::check_executable(&p) {
            crate::audit::record(&self.env, &caller.actor, "plan_execute", &json!({"id": id}), &format!("refused: {e}"));
            return Err(ApiError::new(409, e));
        }
        let cfg = self.cfg();
        if !dry_run {
            let mut executing = p.clone();
            executing.status = PlanStatus::Executing;
            store.save_plan(&executing)?;
        }
        let out = crate::executor::execute(&self.env, &cfg, p.clone(), dry_run, runner);
        match out {
            Ok(done) => {
                if !dry_run {
                    store.save_plan(&done)?;
                }
                let r = done.result.as_ref();
                crate::audit::record(
                    &self.env,
                    &caller.actor,
                    if dry_run { "plan_dry_run" } else { "plan_execute" },
                    &json!({"id": id}),
                    &format!(
                        "{} freed_measured={} freed_df={}",
                        done.status.as_str(),
                        r.map(|r| r.freed_bytes_measured).unwrap_or(0),
                        r.map(|r| r.freed_bytes_df).unwrap_or(0)
                    ),
                );
                drop(store);
                if !dry_run && done.kind != PlanKind::Stop {
                    let _ = self.refresh(
                        &RefreshRequest { scope: Some("all".into()), wait: Some(false), full: None },
                        &Caller::new("daemon", &[Scope::Read]),
                        true,
                    );
                }
                Ok(done)
            }
            Err(e) => {
                if !dry_run {
                    let mut failed = p;
                    failed.status = PlanStatus::Approved;
                    let _ = store.save_plan(&failed);
                }
                crate::audit::record(&self.env, &caller.actor, "plan_execute", &json!({"id": id}), &format!("error: {e:#}"));
                Err(ApiError::new(409, format!("{e:#}")))
            }
        }
    }

    pub fn open(&self, id: &str, dry_run: bool, caller: &Caller) -> ApiResult<Value> {
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let a = store.get_app(id)?.ok_or_else(|| ApiError::not_found(id))?;
        let p = crate::actions::open_folder(&self.env, &a, dry_run)?;
        Ok(json!({ "id": id, "opened": !dry_run, "path": p }))
    }

    pub fn shortcut(&self, id: &str, req: &ShortcutRequest, caller: &Caller) -> ApiResult<Value> {
        caller.require(Scope::Propose)?;
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let a = store.get_app(id)?.ok_or_else(|| ApiError::not_found(id))?;
        let r = match req.action.as_str() {
            "add" => crate::actions::shortcut_add(&self.env, &a, req.target),
            "remove" => crate::actions::shortcut_remove(&self.env, &a, req.target),
            o => return Err(ApiError::bad(format!("bad action '{o}' (add|remove)"))),
        };
        let res = r.map_err(|e| ApiError::new(409, format!("{e:#}")))?;
        crate::audit::record(&self.env, &caller.actor, "shortcut", &json!({"id": id, "req": req}), &res);
        Ok(json!({ "id": id, "action": req.action, "target": req.target, "path": res }))
    }

    pub fn hide(&self, id: &str, hidden: bool, caller: &Caller) -> ApiResult<Value> {
        caller.require(Scope::Propose)?;
        let store = self.ensure(RefreshPolicy::Never, caller)?;
        let a = store.get_app(id)?.ok_or_else(|| ApiError::not_found(id))?;
        let p = crate::actions::hide(&self.env, &a, hidden).map_err(|e| ApiError::new(409, format!("{e:#}")))?;
        Ok(json!({ "id": id, "hidden": hidden, "override": p }))
    }

    pub fn settings_get(&self) -> Config {
        self.cfg()
    }

    pub fn settings_put(&self, cfg: &Config, caller: &Caller) -> ApiResult<Config> {
        caller.require(Scope::Approve)?;
        cfg.validate().map_err(ApiError::bad)?;
        cfg.save(&self.env)?;
        crate::audit::record(&self.env, &caller.actor, "settings", &serde_json::to_value(cfg).unwrap_or(Value::Null), "saved");
        Ok(cfg.clone())
    }

    pub fn themes(&self) -> Value {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.env.themes_dir()) {
            for e in rd.flatten() {
                if let Ok(t) = std::fs::read_to_string(e.path())
                    && let Ok(th) = crate::theme::validate(&t)
                {
                    out.push(th);
                }
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        json!({ "themes": out })
    }

    pub fn theme_import(&self, text: &str, caller: &Caller) -> ApiResult<crate::theme::Theme> {
        caller.require(Scope::Propose)?;
        let th = crate::theme::validate(text).map_err(|errs| ApiError { code: 422, error: "invalid theme".into(), reasons: errs })?;
        std::fs::create_dir_all(self.env.themes_dir()).map_err(|e| ApiError::internal(e.into()))?;
        let canonical = serde_json::to_string_pretty(&th).unwrap_or_default();
        crate::util::write_atomic(&self.env.themes_dir().join(format!("{}.json", th.id)), canonical.as_bytes(), 0o644)?;
        Ok(th)
    }

    pub fn tokens_list(&self, caller: &Caller) -> ApiResult<Value> {
        caller.require(Scope::Approve)?;
        let f = crate::tokens::load(&self.env);
        let v: Vec<Value> = f
            .tokens
            .iter()
            .map(|t| {
                json!({ "name": t.name, "scopes": t.scopes, "created_at": ts_opt::to_rfc3339(t.created_at),
                             "expires_at": if t.expires_at == 0 { Value::Null } else { json!(ts_opt::to_rfc3339(t.expires_at)) } })
            })
            .collect();
        Ok(json!({ "tokens": v }))
    }

    pub fn token_create(&self, req: &TokenRequest, caller: &Caller) -> ApiResult<Value> {
        caller.require(Scope::Approve)?;
        let scopes = Scope::parse_list(&req.scopes.join(",")).map_err(|e| ApiError::bad(e.to_string()))?;
        if scopes.contains(&Scope::Approve) {
            return Err(ApiError::bad("the approve scope cannot be given to tokens"));
        }
        let secret =
            crate::tokens::create(&self.env, &req.name, scopes, req.days.unwrap_or(90)).map_err(|e| ApiError::bad(e.to_string()))?;
        crate::audit::record(&self.env, &caller.actor, "token_create", &json!({ "name": req.name, "scopes": req.scopes }), "created");
        Ok(json!({ "name": req.name, "token": secret, "note": "Shown once. Use as `Authorization: Bearer <token>`." }))
    }

    pub fn token_revoke(&self, name: &str, caller: &Caller) -> ApiResult<Value> {
        caller.require(Scope::Approve)?;
        let ok = crate::tokens::revoke(&self.env, name)?;
        crate::audit::record(&self.env, &caller.actor, "token_revoke", &json!({ "name": name }), if ok { "revoked" } else { "not found" });
        if ok { Ok(json!({ "revoked": name })) } else { Err(ApiError::not_found(name)) }
    }

    pub fn audit(&self, n: usize) -> Value {
        json!(crate::audit::tail(&self.env, n.clamp(1, 1000)))
    }

    pub fn backups(&self) -> Value {
        let v: Vec<Value> = crate::executor::list_backups(&self.env)
            .into_iter()
            .map(|(name, m, bytes)| json!({ "name": name, "created_at": ts_opt::to_rfc3339(m.created_at), "plan_id": m.plan_id, "entries": m.entries, "bytes": bytes }))
            .collect();
        json!({ "backups": v, "note": "Backups do not free space until purged." })
    }
}

pub fn last_used_note(a: &App) -> String {
    match a.last_used_source.as_deref() {
        Some("tracker") => "Seen running by the SpaceLens process tracker (exact to ~3 s, only since tracking_since).".into(),
        Some("recent_files") => "From ~/.local/share/recently-used.xbel (the app opened a file).".into(),
        Some("atime") => "Access time of the app's executable (relatime: accurate to ~1 day).".into(),
        Some("data_mtime") => "Newest modification inside the app's data dirs (weak: background writes count).".into(),
        _ => "Unknown: no signal yet. With the tracker running, an app never seen since tracking_since was not run since then.".into(),
    }
}

pub fn installed_note(a: &App) -> String {
    match a.installed_at_source.as_deref() {
        Some("dpkg_log") => "First install event in /var/log/dpkg.log* (exact).".into(),
        Some("list_mtime") => "Estimate: mtime of the package file list = last install or upgrade (dpkg logs rotated).".into(),
        Some("dir_mtime") => "Deploy time of the current Flatpak commit (last install/update).".into(),
        Some("file_mtime") => "File modification time (last install/update).".into(),
        _ => "Unknown.".into(),
    }
}
