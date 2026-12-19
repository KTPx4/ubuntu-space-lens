//! Read side: load the cached view, freshness metadata, filtering, sorting,
//! field selection and pagination. Everything here is read-only.

use crate::config::Config;
use crate::env::Env;
use crate::model::{App, Meta, Source, UNTRUSTED_NOTICE};
use crate::store::Store;
use crate::tagger;
use crate::util::{human_bytes, now};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::{IntoParams, ToSchema};

pub struct View {
    pub apps: Vec<App>,
    pub tracking_since: Option<i64>,
}

pub fn tracking_since(store: &Store, cfg: &Config) -> Option<i64> {
    if cfg.tracker_enabled { store.meta_i64("tracking_since") } else { None }
}

/// Load all apps with user tags, tracker usage and dynamic tags merged.
pub fn load_view(store: &Store, cfg: &Config) -> Result<View> {
    let mut apps = store.load_apps()?;
    let ut = store.user_tags()?;
    let usage = store.usage()?;
    let ts = tracking_since(store, cfg);
    tagger::finalize(&mut apps, &ut, &usage, cfg, ts, now());
    Ok(View { apps, tracking_since: ts })
}

pub fn load_app(store: &Store, cfg: &Config, id: &str) -> Result<Option<App>> {
    let Some(a) = store.get_app(id)? else { return Ok(None) };
    let mut v = vec![a];
    let ut = store.user_tags()?;
    let usage = store.usage()?;
    tagger::finalize(&mut v, &ut, &usage, cfg, tracking_since(store, cfg), now());
    Ok(v.pop())
}

/// Freshness metadata for responses.
pub fn freshness(env: &Env, store: Option<&Store>, cfg: &Config, scanning: bool) -> Meta {
    let mut m = Meta { notice: UNTRUSTED_NOTICE.into(), scanning, ..Default::default() };
    let Some(store) = store else {
        m.stale = true;
        m.stale_reasons = vec!["never scanned: run `slens refresh --wait` (or MCP tool `refresh`)".into()];
        return m;
    };
    let t = now();
    let apps_at = store.meta_i64("apps_at");
    m.as_of = apps_at;
    m.age_seconds = apps_at.map(|a| t - a);
    if apps_at.is_none() {
        m.stale_reasons.push("never scanned".into());
    }
    if let Some(age) = m.age_seconds
        && age > cfg.stale_hours as i64 * 3600
    {
        m.stale_reasons.push(format!("older than {} h", cfg.stale_hours));
    }
    if let Some(fp) = store.meta_get("fp")
        && fp != crate::scan::fingerprint(env)
    {
        m.stale_reasons.push("package database changed since last scan".into());
    }
    if store.meta_get("dirs_at").is_none() {
        m.stale_reasons.push("user data not measured yet".into());
    }
    m.stale = !m.stale_reasons.is_empty();
    if m.stale {
        m.warning = Some(format!(
            "Cache is stale ({}). Results are still usable; call refresh (scope apps) if exact current state matters.",
            m.stale_reasons.join("; ")
        ));
    }
    m
}

#[derive(Deserialize, Serialize, Debug, Clone, Default, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Case-insensitive substring match on id, name, display_name, summary.
    pub q: Option<String>,
    /// Comma-separated tags; all must match. Prefix with `!` to exclude (e.g. `gui-app,!system`).
    pub tag: Option<String>,
    /// `apt`, `flatpak`, `snap`, `appimage`, `manual` (comma-separated allowed).
    pub source: Option<String>,
    /// Minimum total size (bytes or `500M`, `2G`).
    pub min_size: Option<String>,
    /// Only apps not used for at least N days (unknown last-use excluded unless `include_unknown`).
    pub unused_days: Option<u32>,
    pub include_unknown: Option<bool>,
    /// `total` (default), `size`, `data`, `cache`, `name`, `last_used`, `installed`.
    pub sort: Option<String>,
    /// `desc` (default for sizes) or `asc`.
    pub order: Option<String>,
    /// Page size, default 50, max 500.
    pub limit: Option<usize>,
    /// Opaque cursor from `meta.next_cursor`.
    pub cursor: Option<String>,
    /// Comma-separated field names, `compact` (default) or `all`.
    pub fields: Option<String>,
    /// Hide libraries, runtimes and kernel packages (default false).
    pub apps_only: Option<bool>,
}

pub const COMPACT_FIELDS: &[&str] = &[
    "id",
    "display_name",
    "source",
    "version",
    "total_bytes",
    "total_human",
    "size_on_disk",
    "user_data_size",
    "cache_size",
    "last_used_at",
    "last_used_source",
    "installed_at",
    "tags",
    "update_available",
    "protected",
];

pub fn filter_sort<'a>(apps: &'a [App], q: &ListQuery) -> Result<Vec<&'a App>, String> {
    let t = now();
    let needle = q.q.as_ref().map(|s| s.to_lowercase());
    let (want_tags, not_tags): (Vec<String>, Vec<String>) = {
        let all: Vec<String> = q.tag.as_deref().unwrap_or("").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let (n, w): (Vec<String>, Vec<String>) = all.into_iter().partition(|s| s.starts_with('!'));
        (w, n.into_iter().map(|s| s[1..].to_string()).collect())
    };
    let sources: Option<Vec<Source>> = match &q.source {
        Some(s) => {
            Some(s.split(',').map(|x| Source::parse(x.trim()).ok_or_else(|| format!("unknown source '{x}'"))).collect::<Result<_, _>>()?)
        }
        None => None,
    };
    let min = match &q.min_size {
        Some(s) => Some(crate::util::parse_size(s).ok_or_else(|| format!("bad min_size '{s}'"))?),
        None => None,
    };
    let mut v: Vec<&App> = apps
        .iter()
        .filter(|a| {
            if let Some(n) = &needle
                && !(a.id.to_lowercase().contains(n)
                    || a.name.to_lowercase().contains(n)
                    || a.display_name.to_lowercase().contains(n)
                    || a.summary.to_lowercase().contains(n))
            {
                return false;
            }
            if !want_tags.iter().all(|t| a.has_tag(t)) || not_tags.iter().any(|t| a.has_tag(t)) {
                return false;
            }
            if let Some(s) = &sources
                && !s.contains(&a.source())
            {
                return false;
            }
            if let Some(m) = min
                && a.total_bytes() < m
            {
                return false;
            }
            if q.apps_only.unwrap_or(false) && !tagger::user_facing(a) {
                return false;
            }
            if let Some(d) = q.unused_days {
                let lim = d as i64 * 86_400;
                match a.last_used_at {
                    Some(lu) => {
                        if t - lu < lim {
                            return false;
                        }
                    }
                    None => {
                        if !q.include_unknown.unwrap_or(false) {
                            return false;
                        }
                    }
                }
            }
            true
        })
        .collect();
    let sort = q.sort.as_deref().unwrap_or("total");
    let asc = match q.order.as_deref() {
        Some("asc") => true,
        Some("desc") => false,
        Some(o) => return Err(format!("bad order '{o}' (asc|desc)")),
        None => matches!(sort, "name" | "last_used" | "installed"),
    };
    let key_u = |a: &App| -> u64 {
        match sort {
            "size" => a.size_on_disk.or(a.installed_size_est).unwrap_or(0),
            "data" => a.user_data_size,
            "cache" => a.cache_size,
            _ => a.total_bytes(),
        }
    };
    match sort {
        "total" | "size" | "data" | "cache" => v.sort_by(|a, b| key_u(a).cmp(&key_u(b)).then(a.id.cmp(&b.id))),
        "name" => v.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()).then(a.id.cmp(&b.id))),
        // Unknown last-use sorts as oldest.
        "last_used" => {
            v.sort_by(|a, b| a.last_used_at.unwrap_or(0).cmp(&b.last_used_at.unwrap_or(0)).then(b.total_bytes().cmp(&a.total_bytes())))
        }
        "installed" => v.sort_by(|a, b| a.installed_at.unwrap_or(0).cmp(&b.installed_at.unwrap_or(0)).then(a.id.cmp(&b.id))),
        other => return Err(format!("bad sort '{other}' (total|size|data|cache|name|last_used|installed)")),
    }
    if !asc {
        v.reverse();
    }
    Ok(v)
}

/// Serialize an app and keep only the requested fields.
pub fn project(a: &App, fields: Option<&str>) -> Value {
    let mut full = serde_json::to_value(a).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut full {
        m.insert("total_bytes".into(), json!(a.total_bytes()));
        m.insert("total_human".into(), json!(human_bytes(a.total_bytes())));
    }
    let names: Vec<&str> = match fields {
        None | Some("") | Some("compact") => COMPACT_FIELDS.to_vec(),
        Some("all") => return full,
        Some(f) => f.split(',').map(str::trim).collect(),
    };
    let mut out = Map::new();
    if let Value::Object(m) = full {
        for n in names {
            if let Some(v) = m.get(n) {
                out.insert(n.to_string(), v.clone());
            }
        }
    }
    Value::Object(out)
}

pub fn page<T: Clone>(items: &[T], q: &ListQuery, meta: &mut Meta) -> Vec<T> {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset: usize = q.cursor.as_deref().and_then(|c| c.trim_start_matches("o:").parse().ok()).unwrap_or(0);
    let end = (offset + limit).min(items.len());
    let slice = if offset < items.len() { items[offset..end].to_vec() } else { Vec::new() };
    meta.total = Some(items.len());
    meta.returned = Some(slice.len());
    meta.next_cursor = (end < items.len()).then(|| format!("o:{end}"));
    slice
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, size: u64, tags: &[&str], lu: Option<i64>) -> App {
        App {
            id: id.into(),
            name: id.into(),
            display_name: id.into(),
            size_on_disk: Some(size),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            last_used_at: lu,
            kind: "app".into(),
            ..Default::default()
        }
    }

    #[test]
    fn filters_sorts_pages() {
        let t = now();
        let apps = vec![
            app("apt:a", 10, &["gui-app"], Some(t - 200 * 86_400)),
            app("apt:b", 30, &["gui-app", "system"], Some(t)),
            app("apt:c", 20, &["cli"], None),
        ];
        let q = ListQuery { tag: Some("gui-app,!system".into()), ..Default::default() };
        let v = filter_sort(&apps, &q).unwrap();
        assert_eq!(v.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["apt:a"]);
        let q = ListQuery::default();
        let v = filter_sort(&apps, &q).unwrap();
        assert_eq!(v[0].id, "apt:b");
        let q = ListQuery { unused_days: Some(90), ..Default::default() };
        assert_eq!(filter_sort(&apps, &q).unwrap().len(), 1);
        let q = ListQuery { unused_days: Some(90), include_unknown: Some(true), ..Default::default() };
        assert_eq!(filter_sort(&apps, &q).unwrap().len(), 2);
        let q = ListQuery { limit: Some(2), ..Default::default() };
        let mut m = Meta::default();
        let all = filter_sort(&apps, &q).unwrap();
        let p = page(&all, &q, &mut m);
        assert_eq!(p.len(), 2);
        assert_eq!(m.next_cursor.as_deref(), Some("o:2"));
        let q2 = ListQuery { limit: Some(2), cursor: m.next_cursor.clone(), ..Default::default() };
        let mut m2 = Meta::default();
        assert_eq!(page(&all, &q2, &mut m2).len(), 1);
        assert!(m2.next_cursor.is_none());
        assert!(filter_sort(&apps, &ListQuery { sort: Some("bogus".into()), ..Default::default() }).is_err());
        let p = project(&apps[0], Some("id,total_human"));
        assert_eq!(p.as_object().unwrap().len(), 2);
    }
}
