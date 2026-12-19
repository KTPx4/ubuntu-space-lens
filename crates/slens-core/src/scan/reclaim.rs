//! Reclaimable space ("junk") scanner. Every item has a byte estimate, a
//! risk level and the plan action that cleans it.

use super::flatpak::FlatpakRef;
use super::snap::SnapInfo;
use crate::config::Config;
use crate::env::Env;
use crate::model::{App, DataKind, Reclaimable, Risk};
use crate::protected::kernel_pkg_release;
use crate::store::UserDir;
use crate::util::{InodeSet, du};
use std::collections::{BTreeMap, HashSet};

pub struct ReclaimInput<'a> {
    pub env: &'a Env,
    pub cfg: &'a Config,
    pub apps: &'a [App],
    pub fp_refs: &'a [FlatpakRef],
    pub fp_unused: &'a [usize],
    pub snaps: &'a [SnapInfo],
    pub user_dirs: &'a [UserDir],
    pub removed_pkgs: &'a HashSet<String>,
    pub running_kernel: &'a str,
    pub newest_kernel: Option<&'a str>,
}

const MIB: u64 = 1024 * 1024;

/// Known developer caches outside `~/.cache` (safe to delete; re-downloaded on demand).
pub const DEV_CACHES: &[(&str, &str)] = &[
    (".npm/_cacache", "npm download cache"),
    (".cargo/registry/cache", "Cargo crate archive cache"),
    (".gradle/caches", "Gradle caches"),
    (".local/share/pnpm/store", "pnpm content store"),
    (".nuget/packages", "NuGet package cache"),
    (".m2/repository", "Maven local repository (re-downloadable)"),
];

fn item(id: &str, kind: &str, title: String, bytes: u64, action: &str, risk: Risk, root: bool) -> Reclaimable {
    Reclaimable {
        id: id.to_string(),
        kind: kind.to_string(),
        title,
        bytes,
        estimate: false,
        paths: Vec::new(),
        requires_root: root,
        risk,
        action: action.to_string(),
        reversible: false,
        details: String::new(),
        targets: Vec::new(),
    }
}

pub fn scan(inp: &ReclaimInput) -> Vec<Reclaimable> {
    let env = inp.env;
    let seen = InodeSet::default();
    let mut out: Vec<Reclaimable> = Vec::new();
    let home = |rel: &str| env.home.join(rel);

    // apt archive cache.
    let archives = env.sys("/var/cache/apt/archives");
    let mut deb_bytes = 0u64;
    let mut debs = 0usize;
    if let Ok(rd) = std::fs::read_dir(&archives) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "deb")
                && let Ok(md) = e.metadata()
            {
                deb_bytes += crate::util::alloc_bytes(&md);
                debs += 1;
            }
        }
    }
    let mut it = item("apt_cache", "apt_cache", "Downloaded .deb packages (apt cache)".into(), deb_bytes, "apt_clean", Risk::Low, true);
    it.paths = vec![archives.to_string_lossy().into_owned()];
    it.details = format!("{debs} package files; apt downloads them again if needed (`apt-get clean`).");
    out.push(it);

    // systemd journal.
    let journal = env.sys("/var/log/journal");
    let j = du(&journal, &seen);
    let keep = inp.cfg.journal_keep_mb * MIB;
    let mut it = item(
        "journal",
        "journal",
        format!("System journal above {} MB", inp.cfg.journal_keep_mb),
        j.bytes.saturating_sub(keep),
        "clean_journal",
        Risk::Low,
        true,
    );
    it.estimate = true;
    it.paths = vec![journal.to_string_lossy().into_owned()];
    it.details = format!(
        "Journal uses {}; `journalctl --vacuum-size={}M` keeps the newest logs.",
        crate::util::human_bytes(j.bytes),
        inp.cfg.journal_keep_mb
    );
    it.targets = vec![inp.cfg.journal_keep_mb.to_string()];
    out.push(it);

    // Old kernels (never the running or newest one).
    let mut by_rel: BTreeMap<String, (u64, Vec<String>)> = BTreeMap::new();
    let images: Vec<String> = inp
        .apps
        .iter()
        .filter(|a| a.source() == crate::model::Source::Apt && a.name.starts_with("linux-image-"))
        .filter_map(|a| kernel_pkg_release(&a.name).map(str::to_string))
        .collect();
    for rel in &images {
        if rel == inp.running_kernel || Some(rel.as_str()) == inp.newest_kernel {
            continue;
        }
        for a in inp.apps.iter().filter(|a| a.source() == crate::model::Source::Apt) {
            if let Some(r) = kernel_pkg_release(&a.name)
                && (r == rel || (a.name.starts_with("linux-headers-") && rel.starts_with(&format!("{r}-"))))
            {
                let e = by_rel.entry(rel.clone()).or_default();
                e.0 += a.size_on_disk.or(a.installed_size_est).unwrap_or(0);
                e.1.push(a.name.clone());
            }
        }
    }
    if !by_rel.is_empty() {
        let bytes = by_rel.values().map(|v| v.0).sum();
        let mut it =
            item("old_kernels", "old_kernels", format!("{} old kernel(s)", by_rel.len()), bytes, "clean_kernels", Risk::Medium, true);
        it.targets = by_rel.values().flat_map(|v| v.1.clone()).collect();
        it.details = format!(
            "Releases: {}. The running kernel ({}) and the newest one are kept.",
            by_rel.keys().cloned().collect::<Vec<_>>().join(", "),
            inp.running_kernel
        );
        out.push(it);
    }

    // Snap: disabled revisions.
    let mut snap_targets = Vec::new();
    let mut snap_bytes = 0;
    let mut snap_paths = Vec::new();
    for s in inp.snaps {
        for r in s.disabled_revisions() {
            snap_targets.push(format!("{}={}", s.name, r.revision));
            snap_bytes += r.bytes;
            snap_paths.push(r.path.clone());
        }
    }
    if !snap_targets.is_empty() {
        let mut it = item(
            "snap_old_revisions",
            "snap_old_revisions",
            format!("{} disabled snap revision(s)", snap_targets.len()),
            snap_bytes,
            "snap_remove_revision",
            Risk::Low,
            true,
        );
        it.targets = snap_targets;
        it.paths = snap_paths;
        it.details = "snapd keeps old revisions for rollback; removing them drops the rollback option.".into();
        out.push(it);
    }

    // Flatpak: unused runtimes, one item per installation (system needs root, user does not).
    for inst in ["system", "user"] {
        let mut bytes = 0;
        let mut targets = Vec::new();
        for &i in inp.fp_unused {
            let r = &inp.fp_refs[i];
            if r.installation != inst {
                continue;
            }
            let id = r.app_id();
            bytes += inp.apps.iter().find(|a| a.id == id).and_then(|a| a.size_on_disk).unwrap_or(0);
            targets.push(format!("{}:{}", r.installation, r.ref_string()));
        }
        if targets.is_empty() {
            continue;
        }
        let id = if inst == "system" { "flatpak_unused".to_string() } else { "flatpak_unused:user".to_string() };
        let title = format!("{} unused Flatpak runtime(s) ({inst})", targets.len());
        let mut it = item(&id, "flatpak_unused", title, bytes, "flatpak_uninstall_unused", Risk::Low, inst == "system");
        it.estimate = true;
        it.targets = targets;
        it.details =
            format!("Runtimes no installed app needs (`flatpak uninstall --{inst} --unused`). Estimate: flatpak decides the final set.");
        out.push(it);
    }

    // apt orphans.
    let orphans: Vec<&App> = inp.apps.iter().filter(|a| a.is_orphan && !a.protected).collect();
    if !orphans.is_empty() {
        let mut it = item(
            "apt_orphans",
            "apt_orphans",
            format!("{} auto-installed package(s) nothing depends on", orphans.len()),
            orphans.iter().map(|a| a.size_on_disk.or(a.installed_size_est).unwrap_or(0)).sum(),
            "apt_autoremove",
            Risk::Medium,
            true,
        );
        it.targets = orphans.iter().map(|a| a.name.clone()).collect();
        it.details = "What `apt autoremove --purge` would remove.".into();
        out.push(it);
    }

    // Thumbnails.
    let thumbs = home(".cache/thumbnails");
    let t = du(&thumbs, &seen);
    let mut it = item("thumbnails", "thumbnails", "Thumbnail cache".into(), t.bytes, "clean_user_cache", Risk::Low, false);
    it.paths = vec![thumbs.to_string_lossy().into_owned()];
    it.details = "Regenerated by the file manager when needed.".into();
    out.push(it);

    // Trash.
    let trash = home(".local/share/Trash");
    let t = du(&trash, &seen);
    let mut it = item("trash", "trash", "Trash".into(), t.bytes, "empty_trash", Risk::Medium, false);
    it.paths = vec![trash.to_string_lossy().into_owned()];
    it.details = "Files you deleted. Emptying is permanent.".into();
    out.push(it);

    // Big ~/.cache entries.
    let min = inp.cfg.user_cache_min_mb * MIB;
    for d in inp.user_dirs.iter().filter(|d| d.kind == DataKind::Cache && d.bytes >= min) {
        let name = std::path::Path::new(&d.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name == "thumbnails" || name == "slens" {
            continue;
        }
        let mut it =
            item(&format!("user_cache:{name}"), "user_cache", format!("~/.cache/{name}"), d.bytes, "clean_user_cache", Risk::Low, false);
        it.paths = vec![d.path.clone()];
        it.details = match &d.app_id {
            Some(a) => format!("Cache of {a}; the app rebuilds it. Close the app first."),
            None => "Cache directory; programs rebuild it when needed.".into(),
        };
        out.push(it);
    }

    // Developer caches outside ~/.cache.
    for (rel, title) in DEV_CACHES {
        let p = home(rel);
        if !p.exists() {
            continue;
        }
        let s = du(&p, &seen);
        if s.bytes < min {
            continue;
        }
        let mut it =
            item(&format!("dev_cache:{rel}"), "dev_cache", format!("{title} (~/{rel})"), s.bytes, "clean_user_cache", Risk::Low, false);
        it.paths = vec![p.to_string_lossy().into_owned()];
        it.details = "Re-downloaded by the tool on next use.".into();
        out.push(it);
    }

    // Leftover data of apps that are no longer installed.
    let fp_ids: HashSet<&str> = inp.fp_refs.iter().map(|r| r.id.as_str()).collect();
    let snap_names: HashSet<&str> = inp.snaps.iter().map(|s| s.name.as_str()).collect();
    for d in inp.user_dirs.iter().filter(|d| d.app_id.is_none() && d.bytes >= MIB) {
        let name = std::path::Path::new(&d.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (leftover, why) = match d.kind {
            DataKind::FlatpakData => (!fp_ids.contains(name.as_str()), "Flatpak app is no longer installed"),
            DataKind::SnapData => (!snap_names.contains(name.as_str()) && name != "bin", "snap is no longer installed"),
            DataKind::Config | DataKind::Data | DataKind::Dotdir => (
                inp.removed_pkgs.contains(name.trim_start_matches('.').to_lowercase().as_str()),
                "package with this name was removed (dpkg.log)",
            ),
            _ => (false, ""),
        };
        if leftover {
            let mut it = item(
                &format!("leftover:{}", d.path.trim_start_matches(&*env.home.to_string_lossy())),
                "leftover_data",
                format!("Leftover data: {name}"),
                d.bytes,
                "delete_paths",
                Risk::Medium,
                false,
            );
            it.paths = vec![d.path.clone()];
            it.details = format!("{why}. Can be moved to the SpaceLens backup instead of deleted.");
            it.reversible = true;
            out.push(it);
        }
    }

    // SpaceLens backups.
    let backups = env.trash_dir();
    let b = du(&backups, &seen);
    if b.bytes > 0 {
        let mut it = item(
            "slens_backups",
            "slens_backups",
            "SpaceLens backups of removed app data".into(),
            b.bytes,
            "delete_paths",
            Risk::Medium,
            false,
        );
        it.paths = vec![backups.to_string_lossy().into_owned()];
        it.details = format!("Kept for undo; purged automatically after {} days.", inp.cfg.trash_retention_days);
        out.push(it);
    }

    out.retain(|r| r.bytes > 0 || r.id == "trash");
    out.sort_by_key(|a| std::cmp::Reverse(a.bytes));
    out
}
