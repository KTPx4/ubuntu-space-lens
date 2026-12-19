//! Plan execution. Root steps are batched into ONE `slens-helper` call via
//! `pkexec` (one password prompt). User steps run in-process. Afterwards we
//! re-measure and report the bytes actually freed.

use crate::config::Config;
use crate::env::Env;
use crate::model::*;
use crate::ops::{HELPER_PROTOCOL, HelperOp, HelperRequest, HelperResponse};
use crate::planner;
use crate::util::{InodeSet, alloc_bytes, disk_usage, du, now};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const HELPER_PATH: &str = "/usr/libexec/slens-helper";

/// Runs privileged helper requests.
pub trait RootRunner {
    fn run(&self, req: &HelperRequest) -> Result<HelperResponse>;
}

/// `pkexec /usr/libexec/slens-helper` (or the helper directly when already root).
pub struct PkexecRunner {
    pub helper: PathBuf,
}

impl Default for PkexecRunner {
    fn default() -> Self {
        let helper = std::env::var_os("SLENS_HELPER").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(HELPER_PATH));
        PkexecRunner { helper }
    }
}

impl RootRunner for PkexecRunner {
    fn run(&self, req: &HelperRequest) -> Result<HelperResponse> {
        use std::io::Write;
        // SAFETY: geteuid has no preconditions.
        let is_root = unsafe { libc::geteuid() } == 0;
        if !self.helper.exists() {
            bail!("root helper not found at {} (is SpaceLens installed from the .deb?)", self.helper.display());
        }
        let mut cmd = if is_root {
            Command::new(&self.helper)
        } else {
            let mut c = Command::new("pkexec");
            c.arg(&self.helper);
            c
        };
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("start root helper")?;
        let body = serde_json::to_vec(req)?;
        child.stdin.take().context("helper stdin")?.write_all(&body)?;
        let out = child.wait_with_output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.code() == Some(126) || out.status.code() == Some(127) {
            bail!("authorization was dismissed or denied (pkexec exit {})", out.status.code().unwrap_or(-1));
        }
        serde_json::from_str(stdout.trim()).with_context(|| {
            format!("helper returned invalid output: {}", crate::sanitize::clean_text(&String::from_utf8_lossy(&out.stderr), 300))
        })
    }
}

/// Probe used to measure bytes freed by a step.
#[derive(Debug, Clone)]
enum Probe {
    Files(Vec<PathBuf>),
    Dirs(Vec<PathBuf>),
}

fn probe_bytes(p: &Probe) -> u64 {
    match p {
        Probe::Files(f) => {
            f.iter().filter_map(|x| std::fs::symlink_metadata(x).ok()).filter(|m| !m.is_dir()).map(|m| alloc_bytes(&m)).sum()
        }
        Probe::Dirs(d) => {
            let seen = InodeSet::default();
            d.iter().map(|x| du(x, &seen).bytes).sum()
        }
    }
}

fn apt_files(env: &Env, pkgs: &[String]) -> Vec<PathBuf> {
    let info = env.sys("/var/lib/dpkg/info");
    let mut out = Vec::new();
    for p in pkgs {
        let (name, arch) = p.split_once(':').unwrap_or((p.as_str(), ""));
        let candidates = if arch.is_empty() {
            vec![format!("{name}.list"), format!("{name}:amd64.list"), format!("{name}:arm64.list")]
        } else {
            vec![format!("{name}:{arch}.list")]
        };
        for c in candidates {
            if let Ok(t) = std::fs::read_to_string(info.join(&c)) {
                out.extend(t.lines().filter(|l| !l.is_empty()).map(|l| env.sys(l)));
                break;
            }
        }
    }
    out
}

fn probe_for(env: &Env, cfg: &Config, s: &PlanStep) -> Probe {
    let _ = cfg;
    match s.action {
        StepAction::AptPurge | StepAction::AptRemove | StepAction::AptAutoremove | StepAction::CleanKernels => {
            let mut pk: Vec<String> = s.targets.clone();
            pk.extend(s.cascade.iter().cloned());
            pk.extend(s.autoremove.iter().cloned());
            Probe::Files(apt_files(env, &pk))
        }
        StepAction::AptClean => Probe::Dirs(vec![env.sys("/var/cache/apt/archives")]),
        StepAction::CleanJournal => Probe::Dirs(vec![env.sys("/var/log/journal")]),
        StepAction::SnapRemoveRevision | StepAction::SnapRemove => {
            Probe::Files(s.paths.iter().map(|p| PathBuf::from(&p.path)).chain(snap_files(env, s)).collect())
        }
        StepAction::FlatpakUninstall => {
            let refs = crate::scan::flatpak::list(env);
            Probe::Dirs(refs.iter().filter(|r| s.app_ids.contains(&r.app_id())).map(|r| r.dir.clone()).collect())
        }
        StepAction::FlatpakUninstallUnused => {
            let refs = crate::scan::flatpak::list(env);
            let unused = crate::scan::flatpak::unused_runtimes(&refs);
            Probe::Dirs(unused.into_iter().map(|i| refs[i].dir.clone()).collect())
        }
        StepAction::DeletePaths | StepAction::BackupPaths | StepAction::CleanUserCache | StepAction::EmptyTrash => {
            Probe::Dirs(s.paths.iter().map(|p| PathBuf::from(&p.path)).collect())
        }
        StepAction::DeleteDevArtifacts => Probe::Dirs(s.paths.iter().map(|p| PathBuf::from(&p.path)).collect()),
        _ => Probe::Files(Vec::new()),
    }
}

fn snap_files(env: &Env, s: &PlanStep) -> Vec<PathBuf> {
    if s.action != StepAction::SnapRemove {
        return Vec::new();
    }
    crate::scan::snap::list(env)
        .into_iter()
        .filter(|x| s.targets.contains(&x.name))
        .flat_map(|x| x.revisions.into_iter().map(|r| PathBuf::from(r.path)))
        .collect()
}

/// Convert a root step into helper operations.
fn helper_ops(s: &PlanStep) -> Result<Vec<HelperOp>> {
    Ok(match s.action {
        StepAction::AptPurge => vec![HelperOp::AptPurge { packages: s.targets.clone() }],
        StepAction::AptRemove => vec![HelperOp::AptRemove { packages: s.targets.clone() }],
        StepAction::AptAutoremove => vec![HelperOp::AptAutoremove {}],
        StepAction::AptClean => vec![HelperOp::AptClean {}],
        StepAction::AptUpgrade => vec![HelperOp::AptUpgrade { packages: s.targets.clone() }],
        StepAction::CleanKernels => vec![HelperOp::CleanKernels { packages: s.targets.clone() }],
        StepAction::CleanJournal => {
            let mb = s.targets.first().and_then(|t| t.parse().ok()).unwrap_or(200);
            vec![HelperOp::CleanJournal { max_size_mb: mb }]
        }
        StepAction::SnapRemove => vec![HelperOp::SnapRemove { names: s.targets.clone(), purge: true }],
        StepAction::SnapRefresh => vec![HelperOp::SnapRefresh { names: s.targets.clone() }],
        StepAction::SnapRemoveRevision => {
            let mut v = Vec::new();
            for t in &s.targets {
                let (name, rev) = t.split_once('=').context("bad snap revision target")?;
                v.push(HelperOp::SnapRemoveRevision { name: name.into(), revision: rev.parse().context("bad revision")? });
            }
            v
        }
        StepAction::FlatpakUninstall => {
            let refs: Vec<String> = s.targets.iter().filter_map(|t| t.strip_prefix("system:")).map(str::to_string).collect();
            vec![HelperOp::FlatpakUninstall { refs, delete_data: s.notes.iter().any(|n| n.contains("--delete-data")) }]
        }
        StepAction::FlatpakUninstallUnused => vec![HelperOp::FlatpakUninstallUnused {}],
        StepAction::StopSystemUnits => vec![HelperOp::SystemdStop { units: s.targets.clone() }],
        StepAction::FlatpakUpdate => {
            vec![HelperOp::FlatpakUpdate { refs: s.targets.iter().filter_map(|t| t.strip_prefix("system:")).map(str::to_string).collect() }]
        }
        _ => bail!("step {} is not a root step", s.id),
    })
}

/// Paths a user step may touch: inside $HOME (or the SpaceLens data dir), never $HOME itself
/// or a never-touch directory.
pub fn check_user_path(env: &Env, p: &Path) -> Result<()> {
    let home = &env.home;
    if !p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        bail!("refusing non-normalized path {}", p.display());
    }
    if !p.starts_with(home) || p == home.as_path() {
        bail!("refusing path outside home: {}", p.display());
    }
    let rel = p.strip_prefix(home).unwrap_or(p);
    let first = rel.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
    let protected_roots = [".ssh", ".gnupg", ".pki", ".password-store", "Documents", "Pictures", "Music", "Videos", "Desktop"];
    if protected_roots.contains(&first.as_str()) && !p.extension().is_some_and(|e| e == "desktop") {
        bail!("refusing protected location {}", p.display());
    }
    for top in [".config", ".cache", ".local/share", ".local/state", ".var/app", "snap", ".local"] {
        if p == home.join(top) {
            bail!("refusing to touch the whole {top} directory");
        }
    }
    Ok(())
}

fn remove_path(p: &Path) -> Result<()> {
    let md = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if md.is_dir() {
        std::fs::remove_dir_all(p).with_context(|| format!("remove {}", p.display()))
    } else {
        std::fs::remove_file(p).with_context(|| format!("remove {}", p.display()))
    }
}

fn clear_dir_contents(p: &Path) -> Result<()> {
    let Ok(rd) = std::fs::read_dir(p) else { return Ok(()) };
    for e in rd.flatten() {
        remove_path(&e.path())?;
    }
    Ok(())
}

/// Backup manifest stored with each backup.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, utoipa::ToSchema)]
pub struct BackupManifest {
    pub created_at: i64,
    pub plan_id: String,
    /// (original path, path inside the backup)
    pub entries: Vec<(String, String)>,
}

fn backup_paths(env: &Env, plan_id: &str, paths: &[PathBuf]) -> Result<PathBuf> {
    let dir = env.trash_dir().join(format!("{}-{}", now(), plan_id));
    std::fs::create_dir_all(&dir)?;
    let mut entries = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        if std::fs::symlink_metadata(p).is_err() {
            continue;
        }
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "item".into());
        let dest = dir.join(format!("{i:03}-{name}"));
        std::fs::rename(p, &dest).with_context(|| format!("move {} to backup (must be on the same filesystem)", p.display()))?;
        entries.push((p.to_string_lossy().into_owned(), dest.to_string_lossy().into_owned()));
    }
    let m = BackupManifest { created_at: now(), plan_id: plan_id.into(), entries };
    std::fs::write(dir.join("manifest.json"), serde_json::to_vec_pretty(&m)?)?;
    Ok(dir)
}

/// Restore a backup created by a plan (undo).
pub fn restore_backup(env: &Env, name: &str) -> Result<usize> {
    if name.contains('/') || name.contains("..") {
        bail!("bad backup name");
    }
    let dir = env.trash_dir().join(name);
    let m: BackupManifest = serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).context("read manifest")?)?;
    let mut n = 0;
    for (orig, inside) in &m.entries {
        let o = PathBuf::from(orig);
        if o.exists() {
            bail!("{orig} exists again; refusing to overwrite");
        }
        if let Some(parent) = o.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(inside, &o)?;
        n += 1;
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(n)
}

pub fn list_backups(env: &Env) -> Vec<(String, BackupManifest, u64)> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir(env.trash_dir()) else { return v };
    for e in rd.flatten() {
        if let Ok(b) = std::fs::read(e.path().join("manifest.json"))
            && let Ok(m) = serde_json::from_slice::<BackupManifest>(&b)
        {
            let bytes = du(&e.path(), &InodeSet::default()).bytes;
            v.push((e.file_name().to_string_lossy().into_owned(), m, bytes));
        }
    }
    v.sort_by_key(|a| std::cmp::Reverse(a.1.created_at));
    v
}

/// Delete backups older than `days`. Returns bytes freed.
pub fn purge_backups(env: &Env, days: u32) -> u64 {
    let limit = now() - days as i64 * 86_400;
    let mut freed = 0;
    for (name, m, bytes) in list_backups(env) {
        if m.created_at <= limit && std::fs::remove_dir_all(env.trash_dir().join(&name)).is_ok() {
            freed += bytes;
        }
    }
    freed
}

fn run_user_cmd(program: &str, args: &[&str]) -> Result<String> {
    let out =
        Command::new(program).args(args).env("LC_ALL", "C").stdin(Stdio::null()).output().with_context(|| format!("run {program}"))?;
    if !out.status.success() {
        bail!("{program} {} failed: {}", args.join(" "), crate::sanitize::clean_text(&String::from_utf8_lossy(&out.stderr), 400));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_user_step(env: &Env, plan: &Plan, s: &PlanStep, dry_run: bool, backup_dir: &mut Option<String>) -> Result<String> {
    if let Some(r) = crate::ram::stop::run_user_step(env, s, dry_run) {
        return r;
    }
    let paths: Vec<PathBuf> = s.paths.iter().map(|p| PathBuf::from(&p.path)).collect();
    match s.action {
        StepAction::DeletePaths | StepAction::BackupPaths | StepAction::CleanUserCache | StepAction::EmptyTrash => {
            for p in &paths {
                if !(s.action == StepAction::DeletePaths && p.starts_with(env.trash_dir())) {
                    check_user_path(env, p)?;
                }
            }
        }
        StepAction::RemoveShortcuts => {
            for t in &s.targets {
                let p = Path::new(t);
                check_user_path(env, p)?;
                if p.extension().is_none_or(|e| e != "desktop") {
                    bail!("refusing to remove non-.desktop file {t}");
                }
            }
        }
        StepAction::DeleteDevArtifacts => return crate::dev::run_step(env, s, dry_run),
        _ => {}
    }
    if dry_run {
        return Ok(format!("dry-run: would {:?} {}", s.action, s.targets.join(", ")));
    }
    match s.action {
        StepAction::DeletePaths => {
            for p in &paths {
                remove_path(p)?;
            }
            Ok(format!("deleted {} path(s)", paths.len()))
        }
        StepAction::BackupPaths => {
            let d = backup_paths(env, &plan.id, &paths)?;
            *backup_dir = Some(d.to_string_lossy().into_owned());
            Ok(format!("moved {} path(s) to {}", paths.len(), d.display()))
        }
        StepAction::CleanUserCache => {
            for p in &paths {
                clear_dir_contents(p)?;
            }
            Ok(format!("cleared {} cache dir(s)", paths.len()))
        }
        StepAction::EmptyTrash => {
            for p in &paths {
                for sub in ["files", "info", "expunged"] {
                    clear_dir_contents(&p.join(sub))?;
                }
            }
            Ok("trash emptied".into())
        }
        StepAction::RemoveShortcuts => {
            for t in &s.targets {
                remove_path(Path::new(t))?;
            }
            Ok(format!("removed {} launcher(s)", s.targets.len()))
        }
        StepAction::FlatpakUninstall => {
            let refs: Vec<&str> = s.targets.iter().filter_map(|t| t.strip_prefix("user:")).collect();
            for r in &refs {
                if !crate::sanitize::is_valid_flatpak_ref(r) {
                    bail!("bad flatpak ref {r}");
                }
            }
            let mut args = vec!["uninstall", "--user", "-y", "--noninteractive"];
            if s.notes.iter().any(|n| n.contains("--delete-data")) {
                args.push("--delete-data");
            }
            args.extend(refs.iter().copied());
            run_user_cmd("flatpak", &args)
        }
        StepAction::FlatpakUninstallUnused => run_user_cmd("flatpak", &["uninstall", "--user", "--unused", "-y", "--noninteractive"]),
        StepAction::FlatpakUpdate => {
            let refs: Vec<&str> = s.targets.iter().filter_map(|t| t.strip_prefix("user:")).collect();
            let mut args = vec!["update", "--user", "-y", "--noninteractive"];
            args.extend(refs.iter().copied());
            run_user_cmd("flatpak", &args)
        }
        _ => bail!("unexpected user step {:?}", s.action),
    }
}

/// Is this step executed through the root helper?
fn is_root_step(s: &PlanStep) -> bool {
    match s.action {
        StepAction::FlatpakUninstall | StepAction::FlatpakUninstallUnused | StepAction::FlatpakUpdate => {
            s.targets.iter().any(|t| t.starts_with("system:"))
        }
        _ => s.requires_root,
    }
}

/// Execute an approved plan. The caller persists the returned plan.
pub fn execute(env: &Env, cfg: &Config, mut plan: Plan, dry_run: bool, runner: &dyn RootRunner) -> Result<Plan> {
    if !dry_run {
        planner::check_executable(&plan).map_err(|e| anyhow::anyhow!(e))?;
        // Re-verify protected packages against the live system (never trust stored plans).
        let (protect, _) = planner::protect_ctx(env, cfg);
        for s in &plan.steps {
            if matches!(s.action, StepAction::AptPurge | StepAction::AptRemove | StepAction::AptAutoremove | StepAction::CleanKernels) {
                for p in s.targets.iter().chain(s.cascade.iter()).chain(s.autoremove.iter()) {
                    if let Some(r) = protect.apt_reason(p) {
                        bail!("refused: {r}");
                    }
                }
            }
        }
    }
    crate::ram::stop::preflight(env, &plan, dry_run)?;
    let started = now();
    let root_mount = env.sys("/");
    let free_before = disk_usage(&root_mount).avail_bytes
        + if disk_usage(&env.home).total_bytes != disk_usage(&root_mount).total_bytes { disk_usage(&env.home).avail_bytes } else { 0 };
    let probes: Vec<Probe> = plan.steps.iter().map(|s| probe_for(env, cfg, s)).collect();
    let before: Vec<u64> = probes.iter().map(probe_bytes).collect();
    if !dry_run {
        plan.status = PlanStatus::Executing;
    }

    let mut results: HashMap<usize, StepResult> = HashMap::new();
    let mut backup_dir = None;

    // 1. User steps that must happen before uninstall (backups of data).
    // 2. Root steps in one helper call. 3. Remaining user steps.
    let order: Vec<usize> = {
        let mut pre: Vec<usize> = Vec::new();
        let mut rest: Vec<usize> = Vec::new();
        for (i, s) in plan.steps.iter().enumerate() {
            if s.action == StepAction::BackupPaths { pre.push(i) } else { rest.push(i) }
        }
        pre.into_iter().chain(rest).collect()
    };
    let root_idx: Vec<usize> = order.iter().copied().filter(|&i| is_root_step(&plan.steps[i])).collect();
    let mut root_done = false;
    for &i in &order {
        let s = plan.steps[i].clone();
        if is_root_step(&s) {
            if root_done {
                continue;
            }
            root_done = true;
            let mut ops = Vec::new();
            let mut map = Vec::new();
            for &ri in &root_idx {
                match helper_ops(&plan.steps[ri]) {
                    Ok(o) => {
                        for op in o {
                            map.push(plan.steps[ri].id);
                            ops.push(op);
                        }
                    }
                    Err(e) => {
                        results.insert(
                            plan.steps[ri].id,
                            StepResult { id: plan.steps[ri].id, ok: false, message: e.to_string(), freed_bytes: 0 },
                        );
                    }
                }
            }
            if ops.is_empty() {
                continue;
            }
            if dry_run {
                // No password prompt for a dry run: the planner already simulated apt.
                for (k, op) in ops.iter().enumerate() {
                    let id = map[k];
                    let e = results.entry(id).or_insert(StepResult { id, ok: true, message: String::new(), freed_bytes: 0 });
                    if !e.message.is_empty() {
                        e.message.push_str("; ");
                    }
                    e.message
                        .push_str(&format!("dry-run: would ask the root helper to run {}", serde_json::to_string(op).unwrap_or_default()));
                }
                continue;
            }
            match runner.run(&HelperRequest { version: HELPER_PROTOCOL, dry_run, ops }) {
                Ok(resp) => {
                    for (k, r) in resp.results.iter().enumerate() {
                        let id = map[k];
                        let msg = match (&r.refused, r.ok) {
                            (Some(why), _) => format!("refused by helper: {why}"),
                            (None, true) => format!("{} ok", r.op),
                            (None, false) => {
                                format!("{} failed (exit {:?}): {}", r.op, r.exit_code, crate::sanitize::clean_text(&r.stderr_tail, 300))
                            }
                        };
                        let e = results.entry(id).or_insert(StepResult { id, ok: true, message: String::new(), freed_bytes: 0 });
                        e.ok &= r.ok;
                        if !e.message.is_empty() {
                            e.message.push_str("; ");
                        }
                        e.message.push_str(&msg);
                    }
                    for &ri in &root_idx {
                        let id = plan.steps[ri].id;
                        results.entry(id).or_insert(StepResult {
                            id,
                            ok: false,
                            message: resp.error.clone().unwrap_or_else(|| "not run (an earlier operation failed)".into()),
                            freed_bytes: 0,
                        });
                    }
                }
                Err(e) => {
                    for &ri in &root_idx {
                        let id = plan.steps[ri].id;
                        results.insert(id, StepResult { id, ok: false, message: format!("{e:#}"), freed_bytes: 0 });
                    }
                }
            }
        } else {
            let r = run_user_step(env, &plan, &s, dry_run, &mut backup_dir);
            results.insert(
                s.id,
                StepResult {
                    id: s.id,
                    ok: r.is_ok(),
                    message: match r {
                        Ok(m) => m,
                        Err(e) => format!("{e:#}"),
                    },
                    freed_bytes: 0,
                },
            );
        }
    }

    let after: Vec<u64> = probes.iter().map(probe_bytes).collect();
    let mut steps_out = Vec::new();
    let mut measured = 0u64;
    for (i, s) in plan.steps.iter().enumerate() {
        let mut r = results.remove(&s.id).unwrap_or(StepResult { id: s.id, ok: false, message: "not run".into(), freed_bytes: 0 });
        r.freed_bytes = if s.action == StepAction::BackupPaths { 0 } else { before[i].saturating_sub(after[i]) };
        measured += r.freed_bytes;
        steps_out.push(r);
    }
    let free_after = disk_usage(&root_mount).avail_bytes
        + if disk_usage(&env.home).total_bytes != disk_usage(&root_mount).total_bytes { disk_usage(&env.home).avail_bytes } else { 0 };
    let ok = steps_out.iter().all(|r| r.ok);
    let any_ok = steps_out.iter().any(|r| r.ok);
    plan.result = Some(PlanResult {
        started_at: started,
        finished_at: now(),
        ok,
        dry_run,
        disk_free_before: free_before,
        disk_free_after: free_after,
        freed_bytes_df: free_after as i64 - free_before as i64,
        freed_bytes_measured: measured,
        steps: steps_out,
        backup_dir,
    });
    if !dry_run {
        plan.status = if ok {
            PlanStatus::Done
        } else if any_ok {
            PlanStatus::Partial
        } else {
            PlanStatus::Failed
        };
    }
    plan.updated_at = now();
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_path_rules() {
        let d = tempfile::tempdir().unwrap();
        let env = Env::detect(crate::env::EnvOverrides { root: Some(d.path().into()), ..Default::default() });
        let h = env.home.clone();
        assert!(check_user_path(&env, &h.join(".cache/foo")).is_ok());
        assert!(check_user_path(&env, &h).is_err());
        assert!(check_user_path(&env, &h.join(".cache")).is_err());
        assert!(check_user_path(&env, &h.join(".ssh/id_rsa")).is_err());
        assert!(check_user_path(&env, Path::new("/etc/passwd")).is_err());
        assert!(check_user_path(&env, &h.join(".cache/../.ssh")).is_err());
        assert!(check_user_path(&env, &h.join("Documents/x")).is_err());
    }

    #[test]
    fn backup_and_restore() {
        let d = tempfile::tempdir().unwrap();
        let env = Env::detect(crate::env::EnvOverrides { root: Some(d.path().into()), ..Default::default() });
        let p = env.home.join(".config/app");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("x"), b"hello").unwrap();
        let dir = backup_paths(&env, "pl_test", std::slice::from_ref(&p)).unwrap();
        assert!(!p.exists());
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(list_backups(&env).len(), 1);
        assert_eq!(restore_backup(&env, &name).unwrap(), 1);
        assert_eq!(std::fs::read(p.join("x")).unwrap(), b"hello");
    }
}
