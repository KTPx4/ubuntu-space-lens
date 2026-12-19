//! Dev projects in the API service (REST, MCP, CLI and GUI land here).
//! Plans for them go through `Service::plan_create` (`kind: dev_clean`).

use crate::dev::{self, DevProject};
use crate::model::Envelope;
use crate::service::{ApiError, ApiResult, Caller, RefreshPolicy, RefreshRequest, Service};
use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use utoipa::{IntoParams, ToSchema};

#[derive(Deserialize, Serialize, Clone, Debug, Default, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DevQuery {
    /// Substring of the project path or name (case-insensitive).
    pub q: Option<String>,
    /// Only projects of this stack (`node`, `nextjs`, `rust`, `maven`, `spring-boot`, `python`, ...; see `types`).
    pub stack: Option<String>,
    /// Minimum total size, bytes or `500M` / `2G`.
    pub min_size: Option<String>,
    /// `total` (default), `default` (bytes selected by default), `name`, `modified`, `path`.
    pub sort: Option<String>,
    /// `asc` or `desc` (default: desc for sizes and dates, asc for names).
    pub order: Option<String>,
    /// Hide projects modified in the last 24 h or open in a process.
    pub hide_active: Option<bool>,
    /// At most this many projects (default all).
    pub limit: Option<usize>,
    /// `never` (default: answer from cache), `if_stale`, `always`.
    pub refresh: Option<String>,
}

/// `GET /v1/dev/projects` data.
#[derive(Serialize, Deserialize, Clone, Debug, Default, ToSchema)]
pub struct DevListing {
    /// All projects (before filters).
    pub projects_total: usize,
    pub total_bytes: u64,
    /// Bytes of every artifact selected by default.
    pub default_bytes: u64,
    /// Bytes per main project type.
    pub by_type: BTreeMap<String, u64>,
    /// Folders that were searched.
    pub roots: Vec<String>,
    /// Configured roots that were ignored, with the reason.
    pub skipped_roots: Vec<String>,
    pub dirs_visited: Option<u64>,
    pub scan_ms: Option<u64>,
    /// Filtered and sorted. `artifacts[].paths` is left out here (see `path_count`).
    pub projects: Vec<DevProject>,
}

fn json_list(store: &Store, key: &str) -> Vec<String> {
    store.meta_get(key).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

impl Service {
    /// The cache, after the refresh the policy asks for. `None` = never scanned.
    fn dev_store(&self, policy: RefreshPolicy, caller: &Caller) -> ApiResult<Option<Store>> {
        let cfg = self.cfg();
        let store = Store::open_ro(&self.env).map_err(ApiError::internal)?;
        let m = dev::meta(store.as_ref(), &cfg, false);
        let need = match policy {
            RefreshPolicy::Never => false,
            RefreshPolicy::Always => true,
            RefreshPolicy::IfStale => m.stale,
        };
        if need {
            drop(store);
            self.refresh(&RefreshRequest { scope: Some("dev".into()), wait: Some(true), full: None }, caller, true)?;
            return Store::open_ro(&self.env).map_err(ApiError::internal);
        }
        Ok(store)
    }

    fn dev_loaded(&self, store: Option<&Store>) -> ApiResult<Vec<DevProject>> {
        let mut projects = match store {
            Some(s) => s.load_dev()?,
            None => Vec::new(),
        };
        dev::finalize(&mut projects, crate::util::now(), &dev::proc_dirs());
        Ok(projects)
    }

    pub fn dev_projects(&self, q: &DevQuery, caller: &Caller) -> ApiResult<Envelope<DevListing>> {
        let policy = match &q.refresh {
            None => RefreshPolicy::Never,
            Some(p) => RefreshPolicy::parse(p).ok_or_else(|| ApiError::bad("refresh must be never, if_stale or always"))?,
        };
        let min = match &q.min_size {
            None => 0,
            Some(s) => crate::util::parse_size(s).ok_or_else(|| ApiError::bad(format!("bad min_size '{s}'")))?,
        };
        let store = self.dev_store(policy, caller)?;
        let all = self.dev_loaded(store.as_ref())?;
        let cfg = self.cfg();
        let scanning = self.state_hook.as_ref().map(|h| h().0).unwrap_or(false);
        let mut meta = dev::meta(store.as_ref(), &cfg, scanning);
        let mut by_type: BTreeMap<String, u64> = BTreeMap::new();
        for p in &all {
            *by_type.entry(p.project_type.clone()).or_default() += p.total_bytes;
        }
        let mut data = DevListing {
            projects_total: all.len(),
            total_bytes: all.iter().map(|p| p.total_bytes).sum(),
            default_bytes: all.iter().map(|p| p.default_bytes).sum(),
            by_type,
            roots: store.as_ref().map(|s| json_list(s, "dev_roots")).unwrap_or_default(),
            skipped_roots: store.as_ref().map(|s| json_list(s, "dev_skipped")).unwrap_or_default(),
            dirs_visited: store.as_ref().and_then(|s| s.meta_i64("dev_dirs")).map(|v| v as u64),
            scan_ms: store.as_ref().and_then(|s| s.meta_i64("dev_ms")).map(|v| v as u64),
            projects: Vec::new(),
        };
        let needle = q.q.as_deref().map(str::to_lowercase).filter(|s| !s.is_empty());
        let mut v: Vec<DevProject> = all
            .into_iter()
            .filter(|p| needle.as_ref().is_none_or(|n| p.path.to_lowercase().contains(n.as_str())))
            .filter(|p| q.stack.as_ref().is_none_or(|s| p.types.iter().any(|t| t == s)))
            .filter(|p| p.total_bytes >= min)
            .filter(|p| !(q.hide_active.unwrap_or(false) && p.active))
            .collect();
        let sort = q.sort.as_deref().unwrap_or("total");
        let asc_default = matches!(sort, "name" | "path");
        let asc = match q.order.as_deref() {
            None => asc_default,
            Some("asc") => true,
            Some("desc") => false,
            Some(o) => return Err(ApiError::bad(format!("bad order '{o}' (asc|desc)"))),
        };
        match sort {
            "total" => v.sort_by_key(|p| p.total_bytes),
            "default" => v.sort_by_key(|p| p.default_bytes),
            "modified" => v.sort_by_key(|p| p.last_modified.unwrap_or(0)),
            "name" => v.sort_by_key(|p| p.name.to_lowercase()),
            "path" => v.sort_by(|a, b| a.path.cmp(&b.path)),
            o => return Err(ApiError::bad(format!("bad sort '{o}' (total|default|name|modified|path)"))),
        }
        if !asc {
            v.reverse();
        }
        meta.total = Some(v.len());
        if let Some(l) = q.limit {
            v.truncate(l.clamp(1, 10_000));
        }
        meta.returned = Some(v.len());
        for p in v.iter_mut() {
            for a in p.artifacts.iter_mut() {
                a.paths.clear();
            }
        }
        data.projects = v;
        Ok(Envelope { meta, data })
    }

    /// One project by id (`dp_…`), path, or the id of one of its artifacts (`da_…`).
    pub fn dev_project(&self, id: &str, caller: &Caller) -> ApiResult<Envelope<DevProject>> {
        let store = self.dev_store(RefreshPolicy::Never, caller)?;
        let cfg = self.cfg();
        let meta = dev::meta(store.as_ref(), &cfg, false);
        let p = self
            .dev_loaded(store.as_ref())?
            .into_iter()
            .find(|p| p.id == id || p.path == id || p.artifacts.iter().any(|a| a.id == id))
            .ok_or_else(|| ApiError::not_found(id))?;
        Ok(Envelope { meta, data: p })
    }

    /// Open a project (or an artifact) folder in the file manager, with the same code as Apps.
    pub fn dev_open(&self, id: &str, dry_run: bool, caller: &Caller) -> ApiResult<Value> {
        let p = self.dev_project(id, caller)?.data;
        let path = p.artifacts.iter().find(|a| a.id == id && a.path_count == 1).map(|a| a.path.clone()).unwrap_or(p.path);
        let app = crate::model::App { location: Some(path), ..Default::default() };
        let opened = crate::actions::open_folder(&self.env, &app, dry_run).map_err(|e| ApiError::new(409, format!("{e:#}")))?;
        Ok(json!({ "id": id, "opened": !dry_run, "path": opened }))
    }
}
