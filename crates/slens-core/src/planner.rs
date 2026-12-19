//! Plans: dry-run → plan → preview → approve → execute → verify.
//!
//! A plan lists concrete steps with estimated bytes, extra packages apt will
//! remove (from `apt-get -s`), risk and what cannot be undone. Plans touching
//! protected packages are refused. Approval is bound to the plan's content hash.

use crate::config::Config;
use crate::env::Env;
use crate::executor;
use crate::model::*;
use crate::protected::ProtectCtx;
use crate::query::View;
use crate::scan::{apt, flatpak};
use crate::util::{human_bytes, now, random_hex, sha256_hex};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use utoipa::ToSchema;

#[derive(Debug)]
pub enum PlanError {
    /// Refused because protected packages would be touched.
    Blocked(Vec<String>),
    BadRequest(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanError::Blocked(r) => write!(f, "refused: plan touches protected items: {}", r.join("; ")),
            PlanError::BadRequest(m) => write!(f, "{m}"),
            PlanError::Internal(e) => write!(f, "internal error: {e:#}"),
        }
    }
}

impl From<anyhow::Error> for PlanError {
    fn from(e: anyhow::Error) -> Self {
        PlanError::Internal(e)
    }
}

/// Size given as bytes (number) or a string like `20G`.
#[derive(Deserialize, Serialize, Clone, Debug, ToSchema)]
#[serde(untagged)]
pub enum SizeArg {
    Bytes(u64),
    Text(String),
}

impl SizeArg {
    pub fn bytes(&self) -> Option<u64> {
        match self {
            SizeArg::Bytes(b) => Some(*b),
            SizeArg::Text(s) => crate::util::parse_size(s),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, ToSchema)]
pub struct CleanupRequest {
    /// Bytes to free (number or `"20G"`). Steps are added until this is reached.
    pub target_bytes: Option<SizeArg>,
    /// Remove exactly these apps instead of choosing automatically.
    pub app_ids: Option<Vec<String>>,
    /// `safe` (caches/junk only, default), `balanced` (+ orphans, old kernels, unused apps keeping their data),
    /// `aggressive` (+ unused apps' user data and apps with unknown last use).
    pub strategy: Option<String>,
    /// Clean exactly these reclaimable item ids (from `list_reclaimable`).
    #[serde(default)]
    pub reclaim_ids: Option<Vec<String>>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, ToSchema)]
pub struct UninstallRequest {
    pub app_ids: Vec<String>,
    /// `none` (default: keep user data), `backup` (move to SpaceLens backup, frees nothing until purged),
    /// `delete` (permanently delete high/medium-confidence data dirs).
    pub purge_data: Option<String>,
    /// Also run `apt autoremove --purge` (default true).
    pub autoremove: Option<bool>,
    /// `true` = full uninstall: also list (`Plan.related_items`) and include dependencies only this app
    /// pulled in and its data dirs. Dependencies and caches are on by default, user data is off.
    #[serde(default)]
    pub full: Option<bool>,
    /// Full uninstall: exact list of related item ids that are on. Omit for the defaults.
    #[serde(default)]
    pub select: Option<Vec<String>>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, ToSchema)]
pub struct UpdateRequest {
    /// Apps to update; omit and set `all: true` for every available update.
    pub app_ids: Option<Vec<String>>,
    pub all: Option<bool>,
}

pub struct PlanCtx<'a> {
    pub env: &'a Env,
    pub cfg: &'a Config,
    pub view: &'a View,
    pub reclaim: &'a [Reclaimable],
    pub updates: &'a [UpdateInfo],
    pub protect: ProtectCtx,
    pub native_arch: String,
}

impl<'a> PlanCtx<'a> {
    pub fn app(&self, id: &str) -> Option<&'a App> {
        self.view.apps.iter().find(|a| a.id == id)
    }
    fn apt_bytes(&self, pkg: &str) -> u64 {
        let key = self.norm_pkg(pkg);
        self.app(&format!("apt:{key}")).map(|a| a.size_on_disk.or(a.installed_size_est).unwrap_or(0)).unwrap_or(0)
    }
    /// `foo:amd64` -> `foo` for the native arch.
    pub fn norm_pkg(&self, pkg: &str) -> String {
        match pkg.split_once(':') {
            Some((n, a)) if a == self.native_arch || a == "all" => n.to_string(),
            _ => pkg.to_string(),
        }
    }
}

/// Build the protection context from the live dpkg status.
pub fn protect_ctx(env: &Env, cfg: &Config) -> (ProtectCtx, String) {
    let text = std::fs::read_to_string(env.sys("/var/lib/dpkg/status")).unwrap_or_default();
    let pkgs = crate::dpkg::parse_status(&text);
    let arch = crate::dpkg::native_arch_from(std::fs::read_to_string(env.sys("/var/lib/dpkg/arch")).ok().as_deref());
    (ProtectCtx::from_packages(&pkgs, cfg.protected.clone()), arch)
}

pub fn content_hash(kind: PlanKind, title: &str, steps: &[PlanStep]) -> String {
    let v = serde_json::json!({ "kind": kind, "title": title, "steps": steps });
    sha256_hex(serde_json::to_string(&v).unwrap_or_default().as_bytes())
}

pub fn recompute_hash(p: &Plan) -> String {
    content_hash(p.kind, &p.title, &p.steps)
}

pub(crate) fn step(action: StepAction, title: String) -> PlanStep {
    PlanStep {
        id: 0,
        action,
        title,
        targets: Vec::new(),
        app_ids: Vec::new(),
        paths: Vec::new(),
        cascade: Vec::new(),
        autoremove: Vec::new(),
        est_bytes: 0,
        requires_root: false,
        risk: Risk::Low,
        reversible: false,
        notes: Vec::new(),
    }
}

pub(crate) fn finish(
    kind: PlanKind,
    title: String,
    mut steps: Vec<PlanStep>,
    created_by: &str,
    cfg: &Config,
    mut warnings: Vec<String>,
) -> Plan {
    for (i, s) in steps.iter_mut().enumerate() {
        s.id = i + 1;
    }
    let est: u64 = steps.iter().map(|s| s.est_bytes).sum();
    let cascade_count: usize = steps.iter().map(|s| s.cascade.len() + s.autoremove.len()).sum();
    let strong = cascade_count > cfg.max_cascade;
    if strong {
        warnings.push(format!(
            "This plan removes {cascade_count} extra packages (limit {}). Approval needs explicit strong confirmation.",
            cfg.max_cascade
        ));
    }
    let mut risk = steps.iter().map(|s| s.risk).max().unwrap_or(Risk::Low);
    if strong {
        risk = Risk::High;
    }
    let irreversible: Vec<String> = steps.iter().filter(|s| !s.reversible).map(|s| s.title.clone()).collect();
    let t = now();
    let hash = content_hash(kind, &title, &steps);
    Plan {
        id: format!("pl_{}", &sha256_hex(format!("{hash}{t}{}", random_hex(8)).as_bytes())[..12]),
        kind,
        title,
        created_at: t,
        created_by: created_by.to_string(),
        status: PlanStatus::Pending,
        requires_root: steps.iter().any(|s| s.requires_root),
        steps,
        est_bytes: est,
        risk,
        irreversible,
        warnings,
        related_items: Vec::new(),
        cascade_count,
        strong_confirm_required: strong,
        content_hash: hash,
        approval: None,
        result: None,
        updated_at: t,
    }
}

/// Simulate an apt removal. Falls back to an internal reverse-dependency walk
/// if `apt-get` is unavailable.
pub fn simulate_removal(ctx: &PlanCtx, pkgs: &[String], autoremove: bool) -> Result<(Vec<String>, Vec<String>), PlanError> {
    let mut args: Vec<&str> = vec!["purge"];
    for p in pkgs {
        args.push(p.as_str());
    }
    let base = match apt::simulate(ctx.env, &args) {
        Ok(s) => s.removed,
        Err(e) => {
            if which("apt-get") {
                return Err(PlanError::BadRequest(format!("{e:#}")));
            }
            internal_cascade(ctx, pkgs)
        }
    };
    let mut auto = Vec::new();
    if autoremove && which("apt-get") {
        let mut a2 = vec!["purge", "--auto-remove"];
        for p in pkgs {
            a2.push(p.as_str());
        }
        if let Ok(s) = apt::simulate(ctx.env, &a2) {
            auto = s.removed.into_iter().filter(|r| !base.contains(r)).collect();
        }
    }
    Ok((base.into_iter().map(|p| ctx.norm_pkg(&p)).collect(), auto.into_iter().map(|p| ctx.norm_pkg(&p)).collect()))
}

pub fn which(bin: &str) -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file())).unwrap_or(false)
}

/// Packages that would become uninstallable: transitively depend on a removed
/// package with no remaining installed alternative.
fn internal_cascade(ctx: &PlanCtx, targets: &[String]) -> Vec<String> {
    let text = std::fs::read_to_string(ctx.env.sys("/var/lib/dpkg/status")).unwrap_or_default();
    let pkgs: Vec<_> = crate::dpkg::parse_status(&text).into_iter().filter(|p| p.installed).collect();
    let mut removed: BTreeSet<String> = targets.iter().map(|t| ctx.norm_pkg(t)).collect();
    loop {
        let mut changed = false;
        for p in &pkgs {
            if removed.contains(&p.name) {
                continue;
            }
            let broken = p.depends.iter().chain(p.pre_depends.iter()).any(|group| {
                group.iter().all(|alt| {
                    removed.contains(alt)
                        || !pkgs.iter().any(|q| (q.name == *alt || q.provides.contains(alt)) && !removed.contains(&q.name))
                }) && group.iter().any(|alt| removed.contains(alt))
            });
            if broken {
                removed.insert(p.name.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    removed.into_iter().collect()
}

fn data_steps(apps: &[&App], mode: &str, skip_flatpak_var: bool) -> Vec<PlanStep> {
    if mode == "none" {
        return Vec::new();
    }
    let mut paths = Vec::new();
    let mut low = Vec::new();
    let mut ids = Vec::new();
    for a in apps {
        for d in &a.data_paths {
            if skip_flatpak_var && d.kind == DataKind::FlatpakData {
                continue;
            }
            if d.confidence >= Confidence::Medium {
                paths.push(PathItem { path: d.path.clone(), bytes: d.bytes, confidence: d.confidence });
                ids.push(a.id.clone());
            } else {
                low.push(format!("{} ({}, low confidence, not included)", d.path, human_bytes(d.bytes)));
            }
        }
    }
    if paths.is_empty() {
        return Vec::new();
    }
    let total: u64 = paths.iter().map(|p| p.bytes).sum();
    let mut s = if mode == "backup" {
        let mut s = step(StepAction::BackupPaths, format!("Move {} of user data to the SpaceLens backup", human_bytes(total)));
        s.reversible = true;
        s.risk = Risk::Medium;
        s.est_bytes = 0;
        s.notes.push("Backup does NOT free space until it is purged (automatic after the retention period).".into());
        s
    } else {
        let mut s = step(StepAction::DeletePaths, format!("Permanently delete {} of user data", human_bytes(total)));
        s.risk = Risk::High;
        s.est_bytes = total;
        s
    };
    ids.sort();
    ids.dedup();
    s.app_ids = ids;
    s.targets = paths.iter().map(|p| p.path.clone()).collect();
    s.paths = paths;
    s.notes.extend(low);
    vec![s]
}

fn flatpak_ref_for(ctx: &PlanCtx, a: &App) -> Option<(String, String)> {
    let installation = if a.id.ends_with("~user") { "user" } else { "system" };
    let refs = flatpak::list(ctx.env);
    refs.iter().find(|r| r.app_id() == a.id).map(|r| (installation.to_string(), r.ref_string()))
}

fn home_owned(ctx: &PlanCtx, p: &str) -> bool {
    let home = ctx.env.home.to_string_lossy();
    p.starts_with(&format!("{home}/")) && p.len() > home.len() + 1
}

/// Uninstall plan ("gỡ hẳn"): apt purge + autoremove, flatpak uninstall + unused,
/// snap remove --purge, user-owned manual apps deleted/backed up.
pub fn create_uninstall(ctx: &PlanCtx, req: &UninstallRequest, created_by: &str) -> Result<Plan, PlanError> {
    let mode = req.purge_data.as_deref().unwrap_or("none");
    if !["none", "backup", "delete"].contains(&mode) {
        return Err(PlanError::BadRequest("purge_data must be none, backup or delete".into()));
    }
    let full = req.full.unwrap_or(false);
    // Full mode: user data is chosen per item (`related_items`), never by `purge_data` alone.
    let backup_data = mode == "backup";
    let mode = if full { "none" } else { mode };
    if req.app_ids.is_empty() || req.app_ids.len() > 100 {
        return Err(PlanError::BadRequest("app_ids must contain 1..100 ids".into()));
    }
    let mut apps = Vec::new();
    for id in &req.app_ids {
        match ctx.app(id) {
            Some(a) => apps.push(a),
            None => return Err(PlanError::BadRequest(format!("unknown app id '{id}'"))),
        }
    }
    let mut blocked = Vec::new();
    for a in &apps {
        if a.protected {
            blocked.push(a.protected_reason.clone().unwrap_or_else(|| format!("{} is protected", a.id)));
        }
    }
    if !blocked.is_empty() {
        return Err(PlanError::Blocked(blocked));
    }
    let mut steps = Vec::new();
    let mut warnings = Vec::new();
    let mut related: Option<Vec<RelatedItem>> = None;
    let path_ok = |p: &std::path::Path| executor::check_user_path(ctx.env, p).is_ok();

    // apt
    let apt_apps: Vec<&App> = apps.iter().copied().filter(|a| a.source() == Source::Apt).collect();
    if !apt_apps.is_empty() {
        let names: Vec<String> = apt_apps.iter().map(|a| a.name.clone()).collect();
        let (mut removed, mut auto) = simulate_removal(ctx, &names, full || req.autoremove.unwrap_or(true))?;
        let mut names = names;
        if full {
            // Dependencies only this app pulled in are items; the selected ones are purged by name,
            // so one `apt-get -s` shows the real final set (anything else apt must remove is `cascade`).
            let deps: Vec<(String, u64)> = auto.iter().map(|p| (p.clone(), ctx.apt_bytes(p))).collect();
            let items = finalize_related(related_candidates(ctx.env, &apps, &deps, &path_ok), req.select.as_deref())?;
            let chosen: Vec<String> =
                items.iter().filter(|i| i.kind == RelatedKind::Dependency && i.selected).filter_map(|i| i.package.clone()).collect();
            names.extend(chosen.iter().cloned());
            removed = simulate_removal(ctx, &names, false)?.0;
            let left: Vec<&String> = auto.iter().filter(|p| !chosen.contains(p) && removed.contains(p)).collect();
            if !left.is_empty() {
                warnings.push(format!(
                    "apt also removes {} because a selected package needs it",
                    left.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
            auto = Vec::new();
            related = Some(items);
        }
        for p in removed.iter().chain(auto.iter()) {
            if let Some(r) = ctx.protect.apt_reason(p) {
                blocked.push(r);
            }
        }
        if !blocked.is_empty() {
            return Err(PlanError::Blocked(blocked));
        }
        let cascade: Vec<String> = removed.iter().filter(|r| !names.contains(r)).cloned().collect();
        let mut s = step(StepAction::AptPurge, format!("Purge apt package(s) {} (config files deleted)", names.join(", ")));
        s.targets = names.clone();
        s.app_ids = apt_apps.iter().map(|a| a.id.clone()).collect();
        s.est_bytes = removed.iter().map(|p| ctx.apt_bytes(p)).sum();
        s.requires_root = true;
        s.risk = if cascade.is_empty() { Risk::Medium } else { Risk::High };
        if !cascade.is_empty() {
            s.notes.push(format!("apt will also remove {} package(s) that depend on these: {}", cascade.len(), cascade.join(", ")));
        }
        s.cascade = cascade;
        steps.push(s);
        if !auto.is_empty() {
            let mut s = step(StepAction::AptAutoremove, format!("Autoremove {} package(s) no longer needed", auto.len()));
            s.est_bytes = auto.iter().map(|p| ctx.apt_bytes(p)).sum();
            s.requires_root = true;
            s.risk = Risk::Medium;
            s.notes.push(format!("Packages: {}", auto.join(", ")));
            s.autoremove = auto;
            steps.push(s);
        }
    }

    // flatpak
    let fp_apps: Vec<&App> = apps.iter().copied().filter(|a| a.source() == Source::Flatpak).collect();
    if !fp_apps.is_empty() {
        // Data: backup -> moved before uninstall. delete -> user installs use --delete-data;
        // system installs get a DeletePaths step (root cannot see the user's ~/.var/app).
        if mode == "backup" {
            steps.extend(data_steps(&fp_apps, "backup", false));
        } else if mode == "delete" {
            let sys: Vec<&App> = fp_apps.iter().copied().filter(|a| !a.id.ends_with("~user")).collect();
            steps.extend(data_steps(&sys, "delete", false));
        }
        let mut by_inst: HashMap<String, (Vec<String>, Vec<String>, u64)> = HashMap::new();
        for a in &fp_apps {
            let Some((inst, r)) = flatpak_ref_for(ctx, a) else {
                warnings.push(format!("{}: flatpak ref not found; skipped", a.id));
                continue;
            };
            let is_user = inst == "user";
            let e = by_inst.entry(inst).or_default();
            e.0.push(r);
            e.1.push(a.id.clone());
            e.2 += a.size_on_disk.unwrap_or(0) + if mode == "delete" && is_user { a.user_data_size + a.cache_size } else { 0 };
        }
        for (inst, (refs, ids, bytes)) in by_inst {
            let delete_data = mode == "delete" && inst == "user";
            let mut s = step(
                StepAction::FlatpakUninstall,
                format!("Uninstall Flatpak {} ({inst}){}", ids.join(", "), if delete_data { " and delete its data" } else { "" }),
            );
            s.targets = refs.iter().map(|r| format!("{inst}:{r}")).collect();
            s.app_ids = ids;
            s.est_bytes = bytes;
            s.requires_root = inst == "system";
            s.risk = Risk::Medium;
            if delete_data {
                s.notes.push("--delete-data removes ~/.var/app/<id>".into());
            }
            steps.push(s);
            let mut u = step(StepAction::FlatpakUninstallUnused, format!("Remove Flatpak runtimes no longer used ({inst})"));
            u.targets = vec![format!("{inst}:unused")];
            u.requires_root = inst == "system";
            u.notes.push("Bytes not estimated: flatpak decides which runtimes become unused.".into());
            steps.push(u);
        }
    }

    // snap
    for a in apps.iter().filter(|a| a.source() == Source::Snap) {
        let mut s = step(StepAction::SnapRemove, format!("Remove snap {} and all its revisions (--purge)", a.name));
        s.targets = vec![a.name.clone()];
        s.app_ids = vec![a.id.clone()];
        s.est_bytes = a.size_on_disk.unwrap_or(0) + a.user_data_size + a.cache_size;
        s.requires_root = true;
        s.risk = if a.kind == "base" { Risk::High } else { Risk::Medium };
        s.notes.push("--purge skips the automatic snapshot of the snap's data.".into());
        steps.push(s);
    }

    // AppImage / manual
    for a in apps.iter().filter(|a| matches!(a.source(), Source::Appimage | Source::Manual)) {
        let Some(loc) = a.location.clone().filter(|l| home_owned(ctx, l)) else {
            warnings.push(format!(
                "{} lives outside your home directory ({}); SpaceLens does not delete unpackaged system files. Remove it with the tool that installed it.",
                a.id,
                a.location.clone().unwrap_or_else(|| "unknown location".into())
            ));
            continue;
        };
        let (action, title, reversible) = if mode == "backup" {
            (StepAction::BackupPaths, format!("Move {} to the SpaceLens backup", a.display_name), true)
        } else {
            (StepAction::DeletePaths, format!("Delete {} ({})", a.display_name, loc), false)
        };
        let mut s = step(action, title);
        s.targets = vec![loc.clone()];
        s.paths = vec![PathItem { path: loc, bytes: a.size_on_disk.unwrap_or(0), confidence: Confidence::High }];
        s.app_ids = vec![a.id.clone()];
        s.est_bytes = if mode == "backup" { 0 } else { a.size_on_disk.unwrap_or(0) };
        s.risk = Risk::Medium;
        s.reversible = reversible;
        steps.push(s);
        let shortcuts: Vec<String> = a.desktop_files.iter().filter(|d| home_owned(ctx, d)).cloned().collect();
        if !shortcuts.is_empty() {
            let mut s = step(StepAction::RemoveShortcuts, format!("Remove launcher(s) of {}", a.display_name));
            s.targets = shortcuts;
            s.app_ids = vec![a.id.clone()];
            s.reversible = false;
            steps.push(s);
        }
    }

    // User data for non-flatpak apps.
    let other: Vec<&App> = apps.iter().copied().filter(|a| a.source() != Source::Flatpak).collect();
    steps.extend(data_steps(&other, mode, true));
    let mut items = Vec::new();
    if full {
        items = match related.take() {
            Some(i) => i,
            None => finalize_related(related_candidates(ctx.env, &apps, &[], &path_ok), req.select.as_deref())?,
        };
        steps.extend(related_data_step(&items, backup_data));
    }
    if steps.is_empty() {
        return Err(PlanError::BadRequest(format!("nothing to do: {}", warnings.join("; "))));
    }
    let what = if apps.len() == 1 { apps[0].display_name.clone() } else { format!("{} apps", apps.len()) };
    let title = if full { format!("Uninstall {what} completely") } else { format!("Uninstall {what}") };
    let mut plan = finish(PlanKind::Uninstall, title, steps, created_by, ctx.cfg, warnings);
    plan.related_items = items;
    Ok(plan)
}

fn related_kind(k: DataKind) -> RelatedKind {
    match k {
        DataKind::Config => RelatedKind::Config,
        DataKind::Cache => RelatedKind::Cache,
        DataKind::Data => RelatedKind::Data,
        DataKind::State => RelatedKind::State,
        DataKind::Dotdir => RelatedKind::Dotdir,
        DataKind::FlatpakData => RelatedKind::FlatpakData,
        DataKind::SnapData => RelatedKind::SnapData,
    }
}

fn item_id(kind: RelatedKind, key: &str) -> String {
    format!("it_{}", &sha256_hex(format!("{}|{key}", kind.as_str()).as_bytes())[..12])
}

/// Every extra of a full uninstall with its default state. `deps` = (package, bytes) apt would
/// autoremove. `path_ok` says whether the executor would accept a user path.
fn related_candidates(env: &Env, apps: &[&App], deps: &[(String, u64)], path_ok: &dyn Fn(&std::path::Path) -> bool) -> Vec<RelatedItem> {
    let mut out = Vec::new();
    if let Some(first) = apps.iter().find(|a| a.source() == Source::Apt) {
        for (pkg, bytes) in deps {
            out.push(RelatedItem {
                id: item_id(RelatedKind::Dependency, pkg),
                kind: RelatedKind::Dependency,
                app_id: first.id.clone(),
                label: pkg.clone(),
                path: None,
                package: Some(pkg.clone()),
                bytes: *bytes,
                confidence: Confidence::High,
                user_data: false,
                selectable: true,
                selected: true,
                note: None,
            });
        }
    }
    let home = env.home.to_string_lossy().into_owned();
    let mut seen = BTreeSet::new();
    for a in apps {
        for d in &a.data_paths {
            if !seen.insert(d.path.clone()) {
                continue;
            }
            let kind = related_kind(d.kind);
            let (selectable, selected, note) = if kind == RelatedKind::SnapData {
                (false, true, Some("Removed by `snap remove --purge` in any case.".to_string()))
            } else if d.confidence < Confidence::Medium {
                (false, false, Some("Low-confidence match; SpaceLens never deletes it.".to_string()))
            } else if !path_ok(std::path::Path::new(&d.path)) {
                (false, false, Some("Protected location; SpaceLens does not delete it.".to_string()))
            } else {
                (true, kind == RelatedKind::Cache, None)
            };
            out.push(RelatedItem {
                id: item_id(kind, &d.path),
                kind,
                app_id: a.id.clone(),
                label: match d.path.strip_prefix(&format!("{home}/")) {
                    Some(rest) => format!("~/{rest}"),
                    None => d.path.clone(),
                },
                path: Some(d.path.clone()),
                package: None,
                bytes: d.bytes,
                confidence: d.confidence,
                user_data: kind != RelatedKind::Cache,
                selectable,
                selected,
                note,
            });
        }
    }
    out
}

/// Apply the client's exact selection. Ids of fixed (not selectable) items are accepted and ignored.
fn finalize_related(mut items: Vec<RelatedItem>, select: Option<&[String]>) -> Result<Vec<RelatedItem>, PlanError> {
    if let Some(sel) = select {
        for id in sel {
            if !items.iter().any(|i| &i.id == id) {
                return Err(PlanError::BadRequest(format!("unknown related item id '{id}'")));
            }
        }
        for i in items.iter_mut().filter(|i| i.selectable) {
            i.selected = sel.contains(&i.id);
        }
    }
    Ok(items)
}

/// One user-level step for the selected data/cache folders (dependencies and snap data are
/// handled by their own root steps).
fn related_data_step(items: &[RelatedItem], backup: bool) -> Option<PlanStep> {
    let chosen: Vec<&RelatedItem> =
        items.iter().filter(|i| i.selected && i.selectable && !matches!(i.kind, RelatedKind::Dependency | RelatedKind::SnapData)).collect();
    if chosen.is_empty() {
        return None;
    }
    let total: u64 = chosen.iter().map(|i| i.bytes).sum();
    let mut s = if backup {
        let mut s = step(StepAction::BackupPaths, format!("Move {} of selected app data to the SpaceLens backup", human_bytes(total)));
        s.reversible = true;
        s.risk = Risk::Medium;
        s.notes.push("Backup does NOT free space until it is purged (automatic after the retention period).".into());
        s
    } else {
        let mut s = step(StepAction::DeletePaths, format!("Permanently delete {} of selected app data", human_bytes(total)));
        s.risk = if chosen.iter().any(|i| i.user_data) { Risk::High } else { Risk::Low };
        s.est_bytes = total;
        s
    };
    let mut ids: Vec<String> = chosen.iter().map(|i| i.app_id.clone()).collect();
    ids.sort();
    ids.dedup();
    s.app_ids = ids;
    s.paths = chosen
        .iter()
        .filter_map(|i| i.path.as_ref().map(|p| PathItem { path: p.clone(), bytes: i.bytes, confidence: i.confidence }))
        .collect();
    s.targets = s.paths.iter().map(|p| p.path.clone()).collect();
    Some(s)
}

fn reclaim_step(ctx: &PlanCtx, r: &Reclaimable) -> Result<Option<PlanStep>, PlanError> {
    let mut s = match r.action.as_str() {
        "apt_clean" => step(StepAction::AptClean, format!("Clean apt cache ({})", human_bytes(r.bytes))),
        "clean_journal" => step(StepAction::CleanJournal, format!("Vacuum system journal to {} MB", ctx.cfg.journal_keep_mb)),
        "clean_kernels" => {
            for p in &r.targets {
                if let Some(reason) = ctx.protect.apt_reason(p) {
                    return Err(PlanError::Blocked(vec![reason]));
                }
            }
            step(StepAction::CleanKernels, format!("Purge old kernel packages ({})", human_bytes(r.bytes)))
        }
        "snap_remove_revision" => {
            step(StepAction::SnapRemoveRevision, format!("Remove disabled snap revisions ({})", human_bytes(r.bytes)))
        }
        "flatpak_uninstall_unused" => {
            step(StepAction::FlatpakUninstallUnused, format!("Remove unused Flatpak runtimes (~{})", human_bytes(r.bytes)))
        }
        "apt_autoremove" => {
            let sim = apt::simulate(ctx.env, &["autoremove", "--purge"]).map(|s| s.removed);
            let list: Vec<String> = match sim {
                Ok(v) => v.into_iter().map(|p| ctx.norm_pkg(&p)).collect(),
                Err(_) => r.targets.clone(),
            };
            let blocked: Vec<String> = list.iter().filter_map(|p| ctx.protect.apt_reason(p)).collect();
            if !blocked.is_empty() {
                return Err(PlanError::Blocked(blocked));
            }
            let mut s = step(StepAction::AptAutoremove, format!("Autoremove {} unneeded package(s)", list.len()));
            s.est_bytes = list.iter().map(|p| ctx.apt_bytes(p)).sum();
            s.notes.push(format!("Packages: {}", list.join(", ")));
            s.autoremove = list;
            s.requires_root = true;
            s.risk = Risk::Medium;
            return Ok(Some(s));
        }
        "clean_user_cache" => step(StepAction::CleanUserCache, format!("Clear {} ({})", r.title, human_bytes(r.bytes))),
        "empty_trash" => step(StepAction::EmptyTrash, format!("Empty Trash ({})", human_bytes(r.bytes))),
        "delete_paths" => step(StepAction::DeletePaths, format!("Delete {} ({})", r.title, human_bytes(r.bytes))),
        _ => return Ok(None),
    };
    s.targets = if r.targets.is_empty() { r.paths.clone() } else { r.targets.clone() };
    s.paths = r.paths.iter().map(|p| PathItem { path: p.clone(), bytes: r.bytes, confidence: Confidence::High }).collect();
    if r.paths.len() != 1 {
        s.paths.iter_mut().for_each(|p| p.bytes = 0);
    }
    s.est_bytes = r.bytes;
    s.requires_root = r.requires_root;
    s.risk = r.risk;
    s.reversible = false;
    s.notes.push(r.details.clone());
    Ok(Some(s))
}

/// Cleanup plan for a byte target using a strategy (or explicit app ids).
pub fn create_cleanup(ctx: &PlanCtx, req: &CleanupRequest, created_by: &str) -> Result<Plan, PlanError> {
    if let Some(ids) = &req.app_ids
        && !ids.is_empty()
    {
        let mut p = create_uninstall(
            ctx,
            &UninstallRequest { app_ids: ids.clone(), purge_data: None, autoremove: Some(true), ..Default::default() },
            created_by,
        )?;
        p.kind = PlanKind::Cleanup;
        p.content_hash = recompute_hash(&p);
        return Ok(p);
    }
    if let Some(ids) = &req.reclaim_ids
        && !ids.is_empty()
    {
        let mut steps = Vec::new();
        let mut warnings = Vec::new();
        for id in ids {
            let r =
                ctx.reclaim.iter().find(|r| &r.id == id).ok_or_else(|| PlanError::BadRequest(format!("unknown reclaimable id '{id}'")))?;
            match reclaim_step(ctx, r)? {
                Some(s) => steps.push(s),
                None => warnings.push(format!("{id}: no cleanup action")),
            }
        }
        if steps.is_empty() {
            return Err(PlanError::BadRequest("nothing to clean".into()));
        }
        let total: u64 = steps.iter().map(|s| s.est_bytes).sum();
        return Ok(finish(
            PlanKind::Cleanup,
            format!("Clean {} item(s) (~{})", steps.len(), human_bytes(total)),
            steps,
            created_by,
            ctx.cfg,
            warnings,
        ));
    }
    let strategy = req.strategy.as_deref().unwrap_or("safe");
    if !["safe", "balanced", "aggressive"].contains(&strategy) {
        return Err(PlanError::BadRequest("strategy must be safe, balanced or aggressive".into()));
    }
    let target = match &req.target_bytes {
        Some(t) => Some(t.bytes().ok_or_else(|| PlanError::BadRequest("bad target_bytes".into()))?),
        None => None,
    };
    let max_risk = match strategy {
        "safe" => Risk::Low,
        _ => Risk::Medium,
    };
    let mut items: Vec<&Reclaimable> = ctx
        .reclaim
        .iter()
        .filter(|r| r.risk <= max_risk && r.bytes > 0)
        .filter(|r| strategy != "safe" || !matches!(r.kind.as_str(), "trash" | "leftover_data" | "slens_backups"))
        .collect();
    items.sort_by(|a, b| a.risk.cmp(&b.risk).then(b.bytes.cmp(&a.bytes)));
    let mut steps = Vec::new();
    let mut warnings = Vec::new();
    let mut total = 0u64;
    let reached = |t: u64| target.is_some_and(|x| t >= x);
    for r in items {
        if reached(total) {
            break;
        }
        match reclaim_step(ctx, r) {
            Ok(Some(s)) => {
                total += s.est_bytes;
                steps.push(s);
            }
            Ok(None) => {}
            Err(PlanError::Blocked(why)) => warnings.push(format!("skipped {}: {}", r.id, why.join("; "))),
            Err(e) => return Err(e),
        }
    }
    if strategy != "safe" && !reached(total) {
        let t = now();
        let mut cands: Vec<&App> = ctx
            .view
            .apps
            .iter()
            .filter(|a| !a.protected && crate::tagger::user_facing(a))
            .filter(|a| {
                a.has_tag("unused")
                    || (strategy == "aggressive"
                        && a.last_used_at.is_none()
                        && a.installed_at.is_some_and(|i| t - i > ctx.cfg.unused_days as i64 * 86_400)
                        && a.total_bytes() > 100 * 1024 * 1024)
            })
            .collect();
        cands.sort_by_key(|a| std::cmp::Reverse(a.total_bytes()));
        let mut chosen = Vec::new();
        let mut est = 0u64;
        for a in cands {
            if target.is_some_and(|x| total + est >= x) {
                break;
            }
            est += a.size_on_disk.unwrap_or(0) + if strategy == "aggressive" { a.user_data_size + a.cache_size } else { 0 };
            chosen.push(a.id.clone());
        }
        if !chosen.is_empty() {
            let mode = if strategy == "aggressive" { "delete" } else { "none" };
            match create_uninstall(
                ctx,
                &UninstallRequest { app_ids: chosen, purge_data: Some(mode.into()), autoremove: Some(false), ..Default::default() },
                created_by,
            ) {
                Ok(p) => {
                    total += p.est_bytes;
                    warnings.extend(p.warnings);
                    steps.extend(p.steps);
                }
                Err(PlanError::Blocked(why)) => warnings.push(format!("skipped app removals: {}", why.join("; "))),
                Err(e) => warnings.push(format!("skipped app removals: {e}")),
            }
        }
    }
    if let Some(t) = target
        && total < t
    {
        warnings.push(format!(
            "Target {} not reached with strategy '{strategy}': plan frees about {}. Try a stronger strategy or pick apps explicitly.",
            human_bytes(t),
            human_bytes(total)
        ));
    }
    if steps.is_empty() {
        return Err(PlanError::BadRequest(format!("nothing to clean with strategy '{strategy}'")));
    }
    let title = match target {
        Some(t) => format!("Free {} ({strategy})", human_bytes(t)),
        None => format!("Cleanup ({strategy})"),
    };
    Ok(finish(PlanKind::Cleanup, title, steps, created_by, ctx.cfg, warnings))
}

pub fn create_update(ctx: &PlanCtx, req: &UpdateRequest, created_by: &str) -> Result<Plan, PlanError> {
    let selected: Vec<&UpdateInfo> = match (&req.app_ids, req.all.unwrap_or(false)) {
        (Some(ids), _) if !ids.is_empty() => {
            let mut v = Vec::new();
            for id in ids {
                match ctx.updates.iter().find(|u| &u.app_id == id) {
                    Some(u) => v.push(u),
                    None => return Err(PlanError::BadRequest(format!("no update available for '{id}' (run refresh --scope updates)"))),
                }
            }
            v
        }
        (_, true) => ctx.updates.iter().collect(),
        _ => return Err(PlanError::BadRequest("give app_ids or all=true".into())),
    };
    if selected.is_empty() {
        return Err(PlanError::BadRequest("no updates available".into()));
    }
    let mut steps = Vec::new();
    let apt: Vec<String> = selected.iter().filter(|u| u.source == "apt").map(|u| u.name.clone()).collect();
    if !apt.is_empty() {
        let mut s = step(StepAction::AptUpgrade, format!("Upgrade {} apt package(s)", apt.len()));
        s.targets = apt.clone();
        s.app_ids = apt.iter().map(|n| format!("apt:{n}")).collect();
        s.requires_root = true;
        s.risk = Risk::Low;
        let mut args = vec!["install", "--only-upgrade"];
        for a in &apt {
            args.push(a.as_str());
        }
        if let Ok(sim) = apt::simulate(ctx.env, &args) {
            let extra: Vec<String> = sim.installed.iter().map(|p| ctx.norm_pkg(p)).filter(|p| !apt.contains(p)).collect();
            if !extra.is_empty() {
                s.notes.push(format!("Also installs/upgrades: {}", extra.join(", ")));
            }
            if !sim.removed.is_empty() {
                s.cascade = sim.removed.iter().map(|p| ctx.norm_pkg(p)).collect();
                s.risk = Risk::High;
                s.notes.push(format!("Upgrade removes: {}", s.cascade.join(", ")));
            }
        }
        steps.push(s);
    }
    let fp: Vec<&UpdateInfo> = selected.iter().copied().filter(|u| u.source == "flatpak").collect();
    if !fp.is_empty() {
        let mut s = step(StepAction::FlatpakUpdate, format!("Update {} Flatpak ref(s)", fp.len()));
        s.targets = fp
            .iter()
            .map(|u| if u.app_id.ends_with("~user") { format!("user:{}", u.name) } else { format!("system:{}", u.name) })
            .collect();
        s.app_ids = fp.iter().map(|u| u.app_id.clone()).collect();
        s.requires_root = fp.iter().any(|u| !u.app_id.ends_with("~user"));
        steps.push(s);
    }
    let sn: Vec<&UpdateInfo> = selected.iter().copied().filter(|u| u.source == "snap").collect();
    if !sn.is_empty() {
        let mut s = step(StepAction::SnapRefresh, format!("Refresh {} snap(s)", sn.len()));
        s.targets = sn.iter().map(|u| u.name.clone()).collect();
        s.app_ids = sn.iter().map(|u| u.app_id.clone()).collect();
        s.requires_root = true;
        steps.push(s);
    }
    for s in steps.iter_mut() {
        s.reversible = false;
    }
    let title = if selected.len() == 1 { format!("Update {}", selected[0].name) } else { format!("Update {} items", selected.len()) };
    Ok(finish(PlanKind::Update, title, steps, created_by, ctx.cfg, Vec::new()))
}

/// Approve a plan. `via` must be a human channel (`gui` or `cli-tty`).
pub fn approve(p: &mut Plan, via: &str, strong_confirmed: bool) -> Result<(), String> {
    if !matches!(via, "gui" | "cli-tty") {
        return Err("plans can only be approved by a human in the GUI or an interactive terminal".into());
    }
    if p.status != PlanStatus::Pending && p.status != PlanStatus::Approved {
        return Err(format!("plan is {}, not pending", p.status.as_str()));
    }
    let h = recompute_hash(p);
    if h != p.content_hash {
        return Err("plan content does not match its hash (modified?); create a new plan".into());
    }
    if p.strong_confirm_required && !strong_confirmed {
        return Err(format!("plan removes {} extra packages; strong confirmation required", p.cascade_count));
    }
    p.approval = Some(Approval { hash: h, approved_at: now(), via: via.into(), strong_confirmed });
    p.status = PlanStatus::Approved;
    p.updated_at = now();
    Ok(())
}

pub fn reject(p: &mut Plan) -> Result<(), String> {
    if !matches!(p.status, PlanStatus::Pending | PlanStatus::Approved) {
        return Err(format!("plan is {}", p.status.as_str()));
    }
    p.status = PlanStatus::Rejected;
    p.approval = None;
    p.updated_at = now();
    Ok(())
}

/// Approval valid for 24 h; plans older than 7 days must be recreated.
pub const APPROVAL_TTL: i64 = 24 * 3600;
pub const PLAN_TTL: i64 = 7 * 24 * 3600;

/// Can this plan be executed right now?
pub fn check_executable(p: &Plan) -> Result<(), String> {
    if p.status != PlanStatus::Approved {
        return Err(format!(
            "plan {} is {} — it must be approved by the user first (GUI or `slens plan approve {}`)",
            p.id,
            p.status.as_str(),
            p.id
        ));
    }
    let Some(a) = &p.approval else { return Err("plan has no approval".into()) };
    let h = recompute_hash(p);
    if a.hash != h || p.content_hash != h {
        return Err("plan changed after approval; approval is void".into());
    }
    let t = now();
    crate::ram::stop::check_ttl(p)?;
    if t - a.approved_at > APPROVAL_TTL {
        return Err("approval expired (24 h); approve again".into());
    }
    if t - p.created_at > PLAN_TTL {
        return Err("plan is older than 7 days; create a new one".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_with(n_cascade: usize) -> Plan {
        let mut s = step(StepAction::AptPurge, "x".into());
        s.cascade = (0..n_cascade).map(|i| format!("p{i}")).collect();
        finish(PlanKind::Uninstall, "t".into(), vec![s], "test", &Config::default(), vec![])
    }

    fn dp(path: &str, kind: DataKind, conf: Confidence, bytes: u64) -> DataPath {
        DataPath { path: path.into(), kind, bytes, confidence: conf, reason: String::new(), newest_mtime: None }
    }

    #[test]
    fn full_uninstall_items_and_selection() {
        let d = tempfile::tempdir().unwrap();
        let env = Env::detect(crate::env::EnvOverrides { root: Some(d.path().into()), ..Default::default() });
        let h = env.home.to_string_lossy().into_owned();
        let app = App {
            id: "apt:foo".into(),
            source: Source::Apt,
            data_paths: vec![
                dp(&format!("{h}/.config/foo"), DataKind::Config, Confidence::High, 10),
                dp(&format!("{h}/.cache/foo"), DataKind::Cache, Confidence::Medium, 20),
                dp(&format!("{h}/.local/share/foo2"), DataKind::Data, Confidence::Low, 30),
                dp(&format!("{h}/snap/foo"), DataKind::SnapData, Confidence::High, 40),
                dp(&format!("{h}/.ssh"), DataKind::Dotdir, Confidence::High, 50),
            ],
            ..Default::default()
        };
        let ok = |p: &std::path::Path| executor::check_user_path(&env, p).is_ok();
        let items = related_candidates(&env, &[&app], &[("libfoo".into(), 5)], &ok);
        let by = |l: &str| items.iter().find(|i| i.label == l).unwrap().clone();
        let dep = by("libfoo");
        assert!(dep.kind == RelatedKind::Dependency && dep.selected && dep.selectable && !dep.user_data);
        let cfg = by("~/.config/foo");
        assert!(cfg.user_data && cfg.selectable && !cfg.selected, "user data is off by default");
        let cache = by("~/.cache/foo");
        assert!(cache.selected && !cache.user_data);
        assert!(!by("~/.local/share/foo2").selectable, "low confidence is never selectable");
        let snap = by("~/snap/foo");
        assert!(!snap.selectable && snap.selected);
        assert!(!by("~/.ssh").selectable && !by("~/.ssh").selected, "protected path");
        assert_eq!(item_id(RelatedKind::Config, "x"), item_id(RelatedKind::Config, "x"));
        assert_ne!(item_id(RelatedKind::Config, "x"), item_id(RelatedKind::Data, "x"));

        // Default step: only the cache (snap data and dependencies have their own root steps).
        let s = related_data_step(&items, false).unwrap();
        assert_eq!(s.targets, vec![cache.path.clone().unwrap()]);
        assert_eq!(s.est_bytes, 20);
        assert_eq!(s.risk, Risk::Low);

        // Exact selection: config on, cache and dependency off; fixed items are ignored.
        let sel = vec![cfg.id.clone(), snap.id.clone()];
        let items2 = finalize_related(items.clone(), Some(&sel)).unwrap();
        assert!(items2.iter().find(|i| i.id == cfg.id).unwrap().selected);
        assert!(!items2.iter().find(|i| i.id == cache.id).unwrap().selected);
        assert!(!items2.iter().find(|i| i.id == dep.id).unwrap().selected);
        let s2 = related_data_step(&items2, false).unwrap();
        assert_eq!(s2.risk, Risk::High);
        let b = related_data_step(&items2, true).unwrap();
        assert!(b.action == StepAction::BackupPaths && b.reversible && b.est_bytes == 0);
        assert!(finalize_related(items, Some(&["it_nope".to_string()])).is_err());
        assert!(related_data_step(&finalize_related(items2, Some(&[])).unwrap(), false).is_none());
    }

    #[test]
    fn approval_bound_to_hash() {
        let mut p = plan_with(1);
        assert!(check_executable(&p).is_err());
        assert!(approve(&mut p, "mcp", false).is_err());
        approve(&mut p, "gui", false).unwrap();
        assert!(check_executable(&p).is_ok());
        // Tamper with a step: approval becomes void.
        p.steps[0].targets.push("libc6".into());
        assert!(check_executable(&p).is_err());
    }

    #[test]
    fn strong_confirmation() {
        let mut p = plan_with(20);
        assert!(p.strong_confirm_required);
        assert_eq!(p.risk, Risk::High);
        assert!(approve(&mut p, "gui", false).is_err());
        approve(&mut p, "gui", true).unwrap();
        reject(&mut p).unwrap();
        assert!(check_executable(&p).is_err());
    }

    #[test]
    fn size_arg() {
        assert_eq!(SizeArg::Text("1G".into()).bytes(), Some(1 << 30));
        assert_eq!(SizeArg::Bytes(5).bytes(), Some(5));
    }
}
