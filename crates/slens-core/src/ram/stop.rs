//! Stop plans (D-60..D-62): apps, processes and units are stopped only
//! through the normal plan flow (create -> human approve -> execute).
//!
//! Process targets are bound to `(pid, starttime, exe)` and re-verified at
//! execution; signals go through a pidfd so a reused pid can never be hit.
//! SIGTERM first; SIGKILL only in a new "force" plan. App units stop with
//! `systemctl --user stop`, Flatpak apps with `flatpak kill`, system services
//! through the root helper (`HelperOp::SystemdStop`).

use super::procfs::Manager;
use super::{Proc, Snapshot, StopVia};
use crate::config::Config;
use crate::env::Env;
use crate::model::{Plan, PlanKind, PlanStep, Risk, StepAction};
use crate::planner::PlanError;
use crate::protected::{is_valid_system_unit, is_valid_user_unit, unit_reason};
use crate::util::human_bytes;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

/// Stop plans expire this many seconds after creation (pids go stale fast).
pub const STOP_PLAN_TTL: i64 = 300;
/// How long a SIGTERM stop waits for processes to exit.
pub const TERM_WAIT: Duration = Duration::from_secs(5);
const MAX_TARGETS: usize = 50;

#[derive(Deserialize, Serialize, Clone, Debug, ToSchema, Default)]
pub struct StopRequest {
    /// Group ids from `GET /v1/ram` (`app:…`, `unit:…`, `proc:…`).
    #[serde(default)]
    pub groups: Vec<String>,
    /// Process ids from `GET /v1/ram?view=processes`.
    #[serde(default)]
    pub pids: Vec<u32>,
    /// Raw unit names from `GET /v1/ram?view=units`.
    #[serde(default)]
    pub units: Vec<String>,
    /// SIGKILL instead of SIGTERM: the second, explicit step after a stop left
    /// processes running. Not allowed for system services.
    #[serde(default)]
    pub force: bool,
}

fn is_stop(a: StepAction) -> bool {
    matches!(
        a,
        StepAction::StopProcesses
            | StepAction::KillProcesses
            | StepAction::StopUserUnits
            | StepAction::KillUserUnits
            | StepAction::FlatpakKill
            | StepAction::StopSystemUnits
    )
}

/// Planner hook: stop plans have a short TTL.
pub fn check_ttl(p: &Plan) -> Result<(), String> {
    if p.kind == PlanKind::Stop && crate::util::now() - p.created_at > STOP_PLAN_TTL {
        return Err(format!("stop plans expire {} minutes after creation; create a new one", STOP_PLAN_TTL / 60));
    }
    Ok(())
}

fn target(p: &Proc) -> String {
    format!("{}:{}:{}", p.pid, p.starttime, p.exe.as_deref().unwrap_or(""))
}

fn parse_target(t: &str) -> Option<(u32, u64, &str)> {
    let mut it = t.splitn(3, ':');
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?))
}

fn new_step(action: StepAction, title: String) -> PlanStep {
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
        risk: Risk::Medium,
        reversible: false,
        notes: Vec::new(),
    }
}

fn signal_step(force: bool, title: String, ps: &[&Proc], group: Option<&str>) -> PlanStep {
    let mut s = new_step(if force { StepAction::KillProcesses } else { StepAction::StopProcesses }, title);
    s.targets = ps.iter().map(|p| target(p)).collect();
    s.app_ids = group.map(|g| vec![g.to_string()]).unwrap_or_default();
    s.est_bytes = ps.iter().map(|p| p.rss_bytes).sum();
    s.notes.push(if force {
        "SIGKILL: the processes cannot save anything.".into()
    } else {
        format!("SIGTERM, then up to {} s to exit. Processes still running are reported; Force stop is a new plan.", TERM_WAIT.as_secs())
    });
    s
}

fn unit_step(force: bool, title: String, units: Vec<String>, bytes: u64, group: Option<&str>) -> PlanStep {
    let mut s = new_step(if force { StepAction::KillUserUnits } else { StepAction::StopUserUnits }, title);
    s.targets = units;
    s.app_ids = group.map(|g| vec![g.to_string()]).unwrap_or_default();
    s.est_bytes = bytes;
    s.notes.push(if force { "systemctl --user kill --signal=SIGKILL".into() } else { "systemctl --user stop".into() });
    s
}

/// Build a stop plan from a fresh snapshot. Protected targets refuse the whole plan.
pub fn create(env: &Env, req: &StopRequest, created_by: &str) -> Result<Plan, PlanError> {
    let n = req.groups.len() + req.pids.len() + req.units.len();
    if n == 0 {
        return Err(PlanError::BadRequest("give at least one of groups, pids or units".into()));
    }
    if n > MAX_TARGETS {
        return Err(PlanError::BadRequest(format!("at most {MAX_TARGETS} targets per stop plan")));
    }
    if env.fixture {
        return Err(PlanError::BadRequest("stop plans need the live system (not a --root fixture)".into()));
    }
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return Err(PlanError::BadRequest(
            "run SpaceLens as your own user to stop apps; system services go through the root helper".into(),
        ));
    }
    let snap = super::snapshot(env);
    let (groups, members) = super::groups(&snap);
    let mut steps = Vec::new();
    let mut blocked = Vec::new();
    let mut names = Vec::new();
    let verb = if req.force { "Force stop" } else { "Stop" };
    for gid in &req.groups {
        let Some(g) = groups.iter().find(|g| &g.id == gid) else {
            return Err(PlanError::BadRequest(format!("group '{gid}' is not running (GET /v1/ram lists groups)")));
        };
        let ps: Vec<&Proc> = members.get(gid).map(|v| v.iter().map(|&i| &snap.procs[i]).collect()).unwrap_or_default();
        let title = format!(
            "{verb} {} ({} process{}, about {} RAM)",
            g.name,
            ps.len(),
            if ps.len() == 1 { "" } else { "es" },
            human_bytes(g.rss_bytes)
        );
        match g.stop_via {
            None => blocked.push(format!("{}: {}", g.name, g.protected_reason.as_deref().unwrap_or("protected"))),
            Some(StopVia::Flatpak) => {
                let id = g.app_id.as_deref().and_then(|a| a.strip_prefix("flatpak:")).map(|a| a.trim_end_matches("~user")).unwrap_or("");
                let mut s = new_step(StepAction::FlatpakKill, title);
                s.targets = vec![id.to_string()];
                s.app_ids = vec![gid.clone()];
                s.est_bytes = g.rss_bytes;
                s.notes.push("flatpak kill".into());
                steps.push(s);
            }
            Some(StopVia::Unit) => steps.push(unit_step(req.force, title, g.units.clone(), g.rss_bytes, Some(gid))),
            Some(StopVia::Signal) => {
                if let Some(p) = ps.iter().find(|p| p.exe.is_none()) {
                    blocked.push(format!("{}: executable of pid {} is unreadable, so its identity cannot be checked", g.name, p.pid));
                    continue;
                }
                steps.push(signal_step(req.force, title, &ps, Some(gid)));
            }
        }
        names.push(g.name.clone());
    }
    if !req.pids.is_empty() {
        let by_pid: HashMap<u32, &Proc> = snap.procs.iter().map(|p| (p.pid, p)).collect();
        let mut ps = Vec::new();
        for pid in &req.pids {
            let Some(p) = by_pid.get(pid) else {
                return Err(PlanError::BadRequest(format!("process {pid} is not running")));
            };
            if let Some(r) = p.reason() {
                blocked.push(format!("{} ({pid}): {r}", p.name));
            } else if p.exe.is_none() {
                blocked.push(format!("{} ({pid}): executable unreadable, identity cannot be checked", p.name));
            } else {
                ps.push(*p);
            }
        }
        if !ps.is_empty() {
            let title = if ps.len() == 1 {
                format!("{verb} {} (pid {}, about {} RAM)", ps[0].name, ps[0].pid, human_bytes(ps[0].rss_bytes))
            } else {
                format!("{verb} {} processes", ps.len())
            };
            names.extend(ps.iter().map(|p| p.name.clone()));
            steps.push(signal_step(req.force, title, &ps, None));
        }
    }
    if !req.units.is_empty() {
        let all = super::units(env, &snap);
        let mut user = Vec::new();
        let mut system = Vec::new();
        let mut bytes = (0u64, 0u64);
        for name in &req.units {
            let Some(u) = all.iter().find(|u| &u.name == name) else {
                return Err(PlanError::BadRequest(format!("unit '{name}' is not running (GET /v1/ram?view=units)")));
            };
            if let Some(r) = &u.protected_reason {
                blocked.push(r.clone());
                continue;
            }
            match u.manager {
                Manager::User if is_valid_user_unit(&u.name) => {
                    user.push(u.name.clone());
                    bytes.0 += u.memory_bytes;
                }
                Manager::System if is_valid_system_unit(&u.name) => {
                    if req.force {
                        return Err(PlanError::BadRequest("force (SIGKILL) is not offered for system services".into()));
                    }
                    system.push(u.name.clone());
                    bytes.1 += u.memory_bytes;
                }
                _ => blocked.push(format!("unit {} cannot be stopped by SpaceLens (only .service and user .scope units)", u.name)),
            }
            names.push(u.label.clone());
        }
        if !user.is_empty() {
            let title = format!("{verb} {} user unit{}", user.len(), if user.len() == 1 { "" } else { "s" });
            steps.push(unit_step(req.force, title, user, bytes.0, None));
        }
        if !system.is_empty() {
            let mut s = new_step(
                StepAction::StopSystemUnits,
                format!("Stop {} system service{}", system.len(), if system.len() == 1 { "" } else { "s" }),
            );
            s.targets = system;
            s.requires_root = true;
            s.est_bytes = bytes.1;
            s.notes.push("systemctl stop through the root helper (one password prompt)".into());
            steps.push(s);
        }
    }
    if !blocked.is_empty() {
        return Err(PlanError::Blocked(blocked));
    }
    if steps.is_empty() {
        return Err(PlanError::BadRequest("nothing to stop".into()));
    }
    let title = if names.len() == 1 { format!("{verb} {}", names[0]) } else { format!("{verb} {} items", names.len()) };
    let warnings = vec![format!(
        "est_bytes is resident memory (RSS, approx), not disk space. Unsaved work in these apps is lost. This plan expires {} minutes after creation.",
        STOP_PLAN_TTL / 60
    )];
    Ok(crate::planner::finish(PlanKind::Stop, title, steps, created_by, &Config::load(env), warnings))
}

/// Executor hook, before anything runs: no real signals in fixture mode, and
/// system units re-checked here because the helper only sees names.
pub fn preflight(env: &Env, plan: &Plan, dry_run: bool) -> Result<()> {
    if plan.kind != PlanKind::Stop && !plan.steps.iter().any(|s| is_stop(s.action)) {
        return Ok(());
    }
    if env.fixture && !dry_run {
        bail!("refusing to stop real processes from a --root fixture");
    }
    for s in plan.steps.iter().filter(|s| s.action == StepAction::StopSystemUnits) {
        let snap = super::snapshot(env);
        verify_units(env, &snap, &s.targets, Manager::System)?;
    }
    Ok(())
}

fn verify_units(env: &Env, snap: &Snapshot, units: &[String], manager: Manager) -> Result<()> {
    let live = super::units(env, snap);
    for u in units {
        let ok = match manager {
            Manager::System => is_valid_system_unit(u),
            Manager::User => is_valid_user_unit(u),
        };
        if !ok {
            bail!("refused: invalid unit name {}", u.escape_default());
        }
        if let Some(r) = unit_reason(u, &[]) {
            bail!("refused: {r}");
        }
        let Some(l) = live.iter().find(|l| &l.name == u && l.manager == manager) else {
            bail!("unit {u} is no longer running; create a new plan");
        };
        if let Some(r) = &l.protected_reason {
            bail!("refused: {r}");
        }
    }
    Ok(())
}

/// Executor hook for user-level stop steps. `None` = not a stop step.
pub fn run_user_step(env: &Env, s: &PlanStep, dry_run: bool) -> Option<Result<String>> {
    if !is_stop(s.action) || s.action == StepAction::StopSystemUnits {
        return None;
    }
    Some(run(env, s, dry_run))
}

fn run(env: &Env, s: &PlanStep, dry_run: bool) -> Result<String> {
    if env.fixture && !dry_run {
        bail!("refusing to stop real processes from a --root fixture");
    }
    let snap = super::snapshot(env);
    let before = super::totals(env).available_bytes;
    let msg = match s.action {
        StepAction::StopProcesses | StepAction::KillProcesses => signal(&snap, s, dry_run)?,
        StepAction::StopUserUnits | StepAction::KillUserUnits => {
            verify_units(env, &snap, &s.targets, Manager::User)?;
            let mut args: Vec<&str> = vec!["--user"];
            if s.action == StepAction::KillUserUnits {
                args.extend(["kill", "--signal=SIGKILL", "--"]);
            } else {
                args.extend(["stop", "--"]);
            }
            args.extend(s.targets.iter().map(String::as_str));
            if dry_run {
                return Ok(format!("dry-run: would run systemctl {}", args.join(" ")));
            }
            run_cmd("systemctl", &args)?;
            format!("{} {} unit(s)", if s.action == StepAction::KillUserUnits { "killed" } else { "stopped" }, s.targets.len())
        }
        StepAction::FlatpakKill => {
            for id in &s.targets {
                if !crate::sanitize::is_valid_flatpak_ref(id) || id.contains('/') {
                    bail!("refused: bad flatpak app id {}", id.escape_default());
                }
                let running = snap
                    .procs
                    .iter()
                    .any(|p| p.app.as_deref().is_some_and(|a| a == format!("flatpak:{id}") || a == format!("flatpak:{id}~user")));
                if !running {
                    bail!("{id} is no longer running; create a new plan");
                }
                if let Some(p) = snap.procs.iter().find(|p| {
                    p.critical.is_some() && p.app.as_deref().is_some_and(|a| a.trim_end_matches("~user") == format!("flatpak:{id}"))
                }) {
                    bail!("refused: {} ({})", p.name, p.critical.as_deref().unwrap_or("protected"));
                }
            }
            if dry_run {
                return Ok(format!("dry-run: would run flatpak kill {}", s.targets.join(" ")));
            }
            for id in &s.targets {
                run_cmd("flatpak", &["kill", id])?;
            }
            format!("flatpak kill {}", s.targets.join(" "))
        }
        _ => bail!("not a stop step"),
    };
    let after = super::totals(env).available_bytes;
    let delta = after as i64 - before as i64;
    Ok(format!("{msg}; available memory {}{}", if delta >= 0 { "+" } else { "-" }, human_bytes(delta.unsigned_abs())))
}

fn run_cmd(program: &str, args: &[&str]) -> Result<()> {
    let out =
        Command::new(program).args(args).env("LC_ALL", "C").stdin(Stdio::null()).output().with_context(|| format!("run {program}"))?;
    if !out.status.success() {
        bail!("{program} {} failed: {}", args.join(" "), crate::sanitize::clean_text(&String::from_utf8_lossy(&out.stderr), 300));
    }
    Ok(())
}

/// Read `starttime` and state of a live pid (None = gone).
fn live_identity(pid: u32) -> Option<(u64, char)> {
    let st = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    super::procfs::parse_stat(&st).map(|s| (s.starttime, s.state))
}

/// An open pidfd. Closed on drop.
struct PidFd(i32);

impl PidFd {
    fn open(pid: u32) -> Option<PidFd> {
        // SAFETY: pidfd_open takes a pid and flags and returns a new fd or -1.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        (fd >= 0).then_some(PidFd(fd as i32))
    }
    fn signal(&self, sig: i32) -> std::io::Result<()> {
        // SAFETY: the fd is a valid pidfd owned by self; info may be NULL.
        let r = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, self.0, sig, std::ptr::null::<libc::siginfo_t>(), 0) };
        if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
}

impl Drop for PidFd {
    fn drop(&mut self) {
        // SAFETY: closing an fd we own exactly once.
        unsafe {
            libc::close(self.0);
        }
    }
}

fn gone(pid: u32, starttime: u64) -> bool {
    match live_identity(pid) {
        None => true,
        Some((st, state)) => st != starttime || matches!(state, 'Z' | 'X'),
    }
}

fn signal(snap: &Snapshot, s: &PlanStep, dry_run: bool) -> Result<String> {
    let force = s.action == StepAction::KillProcesses;
    let by_pid: HashMap<u32, &Proc> = snap.procs.iter().map(|p| (p.pid, p)).collect();
    let mut todo: Vec<(u32, u64, String)> = Vec::new();
    let mut already = 0usize;
    for t in &s.targets {
        let Some((pid, starttime, exe)) = parse_target(t) else { bail!("bad process target {}", t.escape_default()) };
        let Some(p) = by_pid.get(&pid).filter(|p| p.starttime == starttime) else {
            // Exited (or the pid now names another process): nothing to do, never signal it.
            already += 1;
            continue;
        };
        if exe.is_empty() || p.exe.as_deref() != Some(exe) {
            bail!("refused: pid {pid} now runs {} instead of {exe}; create a new plan", p.exe.as_deref().unwrap_or("?"));
        }
        if let Some(r) = p.reason() {
            bail!("refused: {} ({pid}): {r}", p.name);
        }
        todo.push((pid, starttime, p.name.clone()));
    }
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    let sig_name = if force { "SIGKILL" } else { "SIGTERM" };
    if dry_run {
        let pids: Vec<String> = todo.iter().map(|t| t.0.to_string()).collect();
        return Ok(format!("dry-run: would send {sig_name} to {} process(es): {}", todo.len(), pids.join(" ")));
    }
    let mut sent = Vec::new();
    for (pid, starttime, name) in &todo {
        let Some(fd) = PidFd::open(*pid) else {
            already += 1;
            continue;
        };
        // The pidfd pins the process; check once more that it is still the one we planned.
        if live_identity(*pid).map(|x| x.0) != Some(*starttime) {
            already += 1;
            continue;
        }
        fd.signal(sig).with_context(|| format!("send {sig_name} to {name} ({pid})"))?;
        sent.push((*pid, *starttime, name.clone()));
    }
    let deadline = Instant::now() + if force { Duration::from_secs(2) } else { TERM_WAIT };
    let mut left: Vec<&(u32, u64, String)> = sent.iter().collect();
    while !left.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        left.retain(|(pid, st, _)| !gone(*pid, *st));
    }
    let mut msg = format!("sent {sig_name} to {} process(es), {} exited", sent.len(), sent.len() - left.len());
    if already > 0 {
        msg.push_str(&format!(", {already} had already exited"));
    }
    if !left.is_empty() {
        let l: Vec<String> = left.iter().map(|(p, _, n)| format!("{n} ({p})")).collect();
        bail!("{msg}; still running after {} s: {}. Use Force stop (a new plan with SIGKILL).", TERM_WAIT.as_secs(), l.join(", "));
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_roundtrip() {
        assert_eq!(parse_target("123:456:/usr/bin/a:b"), Some((123, 456, "/usr/bin/a:b")));
        assert_eq!(parse_target("x:1:/a"), None);
        assert_eq!(parse_target("1:2"), None);
    }
}
