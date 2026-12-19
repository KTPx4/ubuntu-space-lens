//! `snapshot.md` (≤ ~4k tokens, for AI agents) and `snapshot.json`.
//! Regenerated after every scan; reading it requires no scanning at all.

use crate::config::Config;
use crate::env::Env;
use crate::model::{App, Disk, UNTRUSTED_NOTICE, ts_opt::to_rfc3339};
use crate::query::{self, View};
use crate::store::Store;
use crate::tagger::user_facing;
use crate::util::{days_between, human_bytes, now};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;

fn md_escape(s: &str) -> String {
    s.replace('|', "/").replace('`', "'").replace('\n', " ")
}

fn last_used(a: &App, t: i64) -> String {
    match (a.last_used_at, a.last_used_source.as_deref()) {
        (Some(lu), Some(src)) => format!("{}d ago ({src})", days_between(lu, t)),
        _ => "unknown".into(),
    }
}

fn os_name(env: &Env) -> String {
    std::fs::read_to_string(env.sys("/etc/os-release"))
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| "Linux".into())
}

pub struct Built {
    pub md: String,
    pub json: Value,
}

/// Least-recently-used candidates: user-facing, unprotected; known oldest first,
/// then unknown ones by size.
pub fn lru_candidates(view: &View, n: usize) -> Vec<&App> {
    let mut v: Vec<&App> = view.apps.iter().filter(|a| user_facing(a) && !a.protected).collect();
    v.sort_by(|a, b| match (a.last_used_at, b.last_used_at) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.total_bytes().cmp(&a.total_bytes()),
    });
    // Prefer showing big ones: keep the 3n oldest, then order those by size.
    v.truncate(n * 3);
    v.sort_by(|a, b| b.has_tag("unused").cmp(&a.has_tag("unused")).then(b.total_bytes().cmp(&a.total_bytes())));
    v.truncate(n);
    v
}

pub fn build(env: &Env, cfg: &Config, store: &Store) -> Result<Built> {
    let t = now();
    let view = query::load_view(store, cfg)?;
    let meta = query::freshness(env, Some(store), cfg, false);
    let disk: Disk = crate::util::disk_usage(&env.disk_path());
    let home_disk: Disk = crate::util::disk_usage(&env.home);
    let rec = store.load_reclaimable()?;
    let ups = store.load_updates()?;
    let dirs = store.load_user_dirs(200)?;
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let atime = crate::util::atime_mode(&mounts, "/");

    let mut by_src: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for a in &view.apps {
        let e = by_src.entry(a.source().as_str()).or_default();
        e.0 += 1;
        e.1 += a.size_on_disk.or(a.installed_size_est).unwrap_or(0);
    }
    let mut top: Vec<&App> = view.apps.iter().collect();
    top.sort_by_key(|a| std::cmp::Reverse(a.total_bytes()));
    top.truncate(30);
    let lru = lru_candidates(&view, 20);
    let orphans: Vec<&App> = view.apps.iter().filter(|a| a.is_orphan).collect();
    let orphan_bytes: u64 = orphans.iter().map(|a| a.size_on_disk.unwrap_or(0)).sum();
    let rec_total: u64 = rec.iter().map(|r| r.bytes).sum();
    let unattributed: Vec<_> = dirs.iter().filter(|d| d.app_id.is_none()).take(10).collect();

    let mut md = String::with_capacity(12_000);
    let _ = writeln!(md, "# SpaceLens snapshot");
    let _ = writeln!(
        md,
        "Generated {} · cache as of {} · **{}**{}",
        to_rfc3339(t),
        meta.as_of.map(to_rfc3339).unwrap_or_else(|| "never".into()),
        if meta.stale { "STALE" } else { "FRESH" },
        if meta.stale { format!(" ({})", meta.stale_reasons.join("; ")) } else { String::new() }
    );
    let _ = writeln!(
        md,
        "Host: {} · kernel {} · `/` mounted {atime}",
        md_escape(&os_name(env)),
        md_escape(&crate::protected::kernel_release())
    );
    let _ = writeln!(
        md,
        "> {UNTRUSTED_NOTICE}\n> Read this file instead of running `dpkg -l`, `du` or `find`. Use `slens` / MCP for details.\n"
    );

    let _ = writeln!(md, "## Disk");
    let _ = writeln!(
        md,
        "- `/`: {} used of {} ({}%), **{} available**",
        human_bytes(disk.used_bytes),
        human_bytes(disk.total_bytes),
        disk.used_percent,
        human_bytes(disk.avail_bytes)
    );
    if home_disk.total_bytes != disk.total_bytes || home_disk.free_bytes != disk.free_bytes {
        let _ = writeln!(
            md,
            "- home: {} used of {}, {} available",
            human_bytes(home_disk.used_bytes),
            human_bytes(home_disk.total_bytes),
            human_bytes(home_disk.avail_bytes)
        );
    }
    let _ = writeln!(md, "- Reclaimable now (see below): **{}**\n", human_bytes(rec_total));

    let _ = writeln!(md, "## Installed by source");
    let _ = writeln!(md, "| source | count | files on disk |\n|---|---:|---:|");
    for (s, (c, b)) in &by_src {
        let _ = writeln!(md, "| {s} | {c} | {} |", human_bytes(*b));
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Top 30 by total size (files + user data + cache)");
    let _ = writeln!(md, "| id | name | total | files | data | cache | last used | tags |\n|---|---|---:|---:|---:|---:|---|---|");
    for a in &top {
        let tags: Vec<&str> = a.tags.iter().map(String::as_str).filter(|t| !matches!(*t, "auto-installed" | "large")).take(4).collect();
        let _ = writeln!(
            md,
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            md_escape(&a.id),
            md_escape(&a.display_name.chars().take(28).collect::<String>()),
            human_bytes(a.total_bytes()),
            human_bytes(a.size_on_disk.or(a.installed_size_est).unwrap_or(0)),
            human_bytes(a.user_data_size),
            human_bytes(a.cache_size),
            last_used(a, t),
            tags.join(",")
        );
    }
    let _ = writeln!(md);

    let ts = view.tracking_since.map(to_rfc3339).unwrap_or_else(|| "tracker not running yet".into());
    let _ = writeln!(md, "## Least recently used (top 20 removal candidates)");
    let _ = writeln!(
        md,
        "Unused threshold {} days. Tracker since: {ts}. Sources: tracker = process seen (reliable after tracking start); recent_files/atime/data_mtime = heuristics; unknown = no signal.",
        cfg.unused_days
    );
    let _ = writeln!(md, "| id | name | total | last used | installed |\n|---|---|---:|---|---|");
    for a in &lru {
        let _ = writeln!(
            md,
            "| {} | {} | {} | {}{} | {} |",
            md_escape(&a.id),
            md_escape(&a.display_name.chars().take(28).collect::<String>()),
            human_bytes(a.total_bytes()),
            last_used(a, t),
            if a.has_tag("unused") { " **unused**" } else { "" },
            a.installed_at
                .map(|i| format!("{}d ago ({})", days_between(i, t), a.installed_at_source.as_deref().unwrap_or("?")))
                .unwrap_or_else(|| "?".into())
        );
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Orphans: {} packages, {}", orphans.len(), human_bytes(orphan_bytes));
    if !orphans.is_empty() {
        let mut o = orphans.clone();
        o.sort_by_key(|a| std::cmp::Reverse(a.size_on_disk));
        let names: Vec<String> = o.iter().take(25).map(|a| format!("{} ({})", a.name, human_bytes(a.size_on_disk.unwrap_or(0)))).collect();
        let _ = writeln!(md, "{}{}", names.join(", "), if o.len() > 25 { ", …" } else { "" });
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Reclaimable");
    let _ = writeln!(md, "| id | what | bytes | risk | root |\n|---|---|---:|---|---|");
    for r in rec.iter().take(20) {
        let _ = writeln!(
            md,
            "| {} | {} | {}{} | {:?} | {} |",
            md_escape(&r.id),
            md_escape(&r.title),
            human_bytes(r.bytes),
            if r.estimate { " (est.)" } else { "" },
            r.risk,
            if r.requires_root { "yes" } else { "no" }
        );
    }
    let _ = writeln!(md);

    if !unattributed.is_empty() {
        let _ = writeln!(md, "## Largest user dirs not attributed to an app");
        let list: Vec<String> = unattributed
            .iter()
            .map(|d| format!("`{}` {}", md_escape(&d.path.replace(&*env.home.to_string_lossy(), "~")), human_bytes(d.bytes)))
            .collect();
        let _ = writeln!(md, "{}\n", list.join(" · "));
    }

    let _ = writeln!(md, "## Updates available: {}", ups.len());
    if !ups.is_empty() {
        let names: Vec<String> = ups.iter().take(20).map(|u| u.app_id.clone()).collect();
        let _ = writeln!(md, "{}{}", names.join(", "), if ups.len() > 20 { ", …" } else { "" });
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Next steps for AI agents");
    let _ = writeln!(md, "- Details: `slens get <id> --json` · MCP `get_app` (data paths, confidence, protection).");
    let _ = writeln!(md, "- Filter: `slens list --tag gui-app --sort total --limit 20 --json` · `slens unused --days 90 --json`.");
    let _ = writeln!(
        md,
        "- Free space: MCP `create_cleanup_plan {{\"target_bytes\": \"20G\", \"strategy\": \"safe\"}}` → the human approves in the GUI or `slens plan approve` → `execute_plan`."
    );
    let _ = writeln!(
        md,
        "- If STALE and it matters: `slens refresh --scope apps --wait` (incremental, ~1 s). Never `rm -rf`, never `apt remove` outside a plan."
    );

    let json = json!({
        "generated_at": to_rfc3339(t),
        "meta": meta,
        "host": { "os": os_name(env), "kernel": crate::protected::kernel_release(), "root_atime": atime },
        "disk": disk,
        "by_source": by_src.iter().map(|(s, (c, b))| (s.to_string(), json!({"count": c, "bytes": b}))).collect::<serde_json::Map<_, _>>(),
        "top": top.iter().map(|a| query::project(a, None)).collect::<Vec<_>>(),
        "least_recently_used": lru.iter().map(|a| query::project(a, None)).collect::<Vec<_>>(),
        "orphans": { "count": orphans.len(), "bytes": orphan_bytes, "ids": orphans.iter().map(|a| a.id.clone()).collect::<Vec<_>>() },
        "reclaimable": rec,
        "reclaimable_bytes": rec_total,
        "unattributed_dirs": unattributed,
        "updates": ups,
        "tracking_since": view.tracking_since.map(to_rfc3339),
        "unused_days": cfg.unused_days,
    });
    Ok(Built { md, json })
}

pub fn write(env: &Env, cfg: &Config, store: &Store) -> Result<()> {
    let b = build(env, cfg, store)?;
    crate::util::write_atomic(&env.snapshot_md(), b.md.as_bytes(), 0o644)?;
    crate::util::write_atomic(&env.snapshot_json(), serde_json::to_string_pretty(&b.json)?.as_bytes(), 0o644)?;
    Ok(())
}

/// Rough token estimate (≈ 4 characters per token for English/markdown).
pub fn estimate_tokens(s: &str) -> usize {
    s.chars().count().div_ceil(4)
}
