//! `slens-helper`: the ONLY privileged part of SpaceLens.
//!
//! Started as root by `pkexec` (polkit action `org.spacelens.helper`). Reads one
//! JSON [`HelperRequest`] from stdin, accepts only whitelisted structured
//! operations, re-checks the protected list itself (it never trusts the
//! client), simulates apt changes before running them, and never runs a shell.

use slens_core::dpkg;
use slens_core::ops::{
    AptSim, HELPER_MAX_INPUT, HELPER_MAX_TARGETS, HELPER_PROTOCOL, HelperOp, HelperRequest, HelperResponse, OpResult, parse_apt_sim, tail,
};
use slens_core::protected::{ProtectCtx, is_valid_system_unit, kernel_pkg_release, unit_reason};
use slens_core::sanitize::{is_valid_deb_name, is_valid_flatpak_ref, is_valid_snap_name};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

const APT_GET: &str = "/usr/bin/apt-get";
const FLATPAK: &str = "/usr/bin/flatpak";
const SNAP: &str = "/usr/bin/snap";
const JOURNALCTL: &str = "/usr/bin/journalctl";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const EXTRA_PROTECTED: &str = "/etc/slens/protected.list";
const LOG: &str = "/var/log/slens-helper.log";
const TAIL: usize = 4000;

struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(program: &str, args: &[String]) -> Out {
    let r = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdin(Stdio::null())
        .output();
    match r {
        Ok(o) => Out {
            code: o.status.code(),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
        Err(e) => Out { code: None, stdout: String::new(), stderr: format!("failed to start {program}: {e}") },
    }
}

fn protect_ctx() -> ProtectCtx {
    let status = std::fs::read_to_string("/var/lib/dpkg/status").unwrap_or_default();
    let pkgs = dpkg::parse_status(&status);
    let extra: Vec<String> = std::fs::read_to_string(EXTRA_PROTECTED)
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect())
        .unwrap_or_default();
    ProtectCtx::from_packages(&pkgs, extra)
}

fn refused(op: &HelperOp, why: impl Into<String>) -> OpResult {
    OpResult { op: op.name().into(), ok: false, refused: Some(why.into()), ..Default::default() }
}

fn result_from(op: &HelperOp, out: Out, removed: Vec<String>) -> OpResult {
    OpResult {
        op: op.name().into(),
        ok: out.code == Some(0),
        refused: None,
        exit_code: out.code,
        stdout_tail: tail(&out.stdout, TAIL),
        stderr_tail: tail(&out.stderr, TAIL),
        removed,
    }
}

fn check_targets(op: &HelperOp, items: &[String], valid: fn(&str) -> bool) -> Result<(), Box<OpResult>> {
    if items.is_empty() {
        return Err(Box::new(refused(op, "no targets given")));
    }
    if items.len() > HELPER_MAX_TARGETS {
        return Err(Box::new(refused(op, "too many targets")));
    }
    for i in items {
        if !valid(i) || i.starts_with('-') {
            return Err(Box::new(refused(op, format!("invalid target '{}'", i.escape_default()))));
        }
    }
    Ok(())
}

/// Simulate with apt-get -s, refuse if anything protected would be removed.
fn apt_simulate(ctx: &ProtectCtx, args: &[String]) -> Result<AptSim, String> {
    let mut a = vec!["-s".to_string(), "-q".to_string()];
    a.extend_from_slice(args);
    let out = run(APT_GET, &a);
    if out.code != Some(0) {
        return Err(format!("simulation failed: {}", tail(&out.stderr, 600)));
    }
    let sim = parse_apt_sim(&out.stdout);
    let blocked: Vec<String> = sim.removed.iter().filter_map(|p| ctx.apt_reason(p)).collect();
    if !blocked.is_empty() {
        return Err(format!("protected packages would be removed: {}", blocked.join("; ")));
    }
    Ok(sim)
}

fn apt_op(ctx: &ProtectCtx, op: &HelperOp, verb: &[&str], pkgs: &[String], dry_run: bool) -> OpResult {
    if !pkgs.is_empty() || !matches!(op, HelperOp::AptAutoremove {}) {
        if let Err(r) = check_targets(op, pkgs, is_valid_deb_name) {
            return *r;
        }
        for p in pkgs {
            if let Some(why) = ctx.apt_reason(p) {
                return refused(op, why);
            }
        }
    }
    let mut args: Vec<String> = verb.iter().map(|s| s.to_string()).collect();
    args.extend(pkgs.iter().cloned());
    let sim = match apt_simulate(ctx, &args) {
        Ok(s) => s,
        Err(e) => return refused(op, e),
    };
    if dry_run {
        return OpResult {
            op: op.name().into(),
            ok: true,
            removed: sim.removed,
            stdout_tail: "simulation only".into(),
            ..Default::default()
        };
    }
    let mut real: Vec<String> = vec![
        "-y".into(),
        "-q".into(),
        "-o".into(),
        "Dpkg::Options::=--force-confdef".into(),
        "-o".into(),
        "Dpkg::Options::=--force-confold".into(),
    ];
    real.extend(args);
    result_from(op, run(APT_GET, &real), sim.removed)
}

fn snap_current(name: &str) -> Option<String> {
    std::fs::read_link(format!("/snap/{name}/current")).ok().map(|p| p.to_string_lossy().into_owned())
}

fn handle(ctx: &ProtectCtx, op: &HelperOp, dry_run: bool) -> OpResult {
    let s = |v: &[&str]| -> Vec<String> { v.iter().map(|x| x.to_string()).collect() };
    match op {
        HelperOp::AptRemove { packages } => apt_op(ctx, op, &["remove"], packages, dry_run),
        HelperOp::AptPurge { packages } => apt_op(ctx, op, &["purge"], packages, dry_run),
        HelperOp::AptAutoremove {} => apt_op(ctx, op, &["autoremove", "--purge"], &[], dry_run),
        HelperOp::AptUpgrade { packages } => apt_op(ctx, op, &["install", "--only-upgrade"], packages, dry_run),
        HelperOp::AptUpdate {} => {
            if dry_run {
                return OpResult { op: op.name().into(), ok: true, stdout_tail: "would run apt-get update".into(), ..Default::default() };
            }
            result_from(op, run(APT_GET, &s(&["update", "-q"])), vec![])
        }
        HelperOp::AptClean {} => {
            if dry_run {
                return OpResult { op: op.name().into(), ok: true, stdout_tail: "would run apt-get clean".into(), ..Default::default() };
            }
            result_from(op, run(APT_GET, &s(&["clean"])), vec![])
        }
        HelperOp::CleanKernels { packages } => {
            if let Err(r) = check_targets(op, packages, is_valid_deb_name) {
                return *r;
            }
            for p in packages {
                let Some(rel) = kernel_pkg_release(p) else {
                    return refused(op, format!("{p} is not a versioned kernel package"));
                };
                if ctx.running_kernel.starts_with(rel) || ctx.newest_kernel.as_deref().is_some_and(|n| n.starts_with(rel)) {
                    return refused(op, format!("{p} belongs to the running or newest kernel"));
                }
            }
            apt_op(ctx, op, &["purge"], packages, dry_run)
        }
        HelperOp::CleanJournal { max_size_mb } => {
            if !(50..=100_000).contains(max_size_mb) {
                return refused(op, "max_size_mb must be 50..100000");
            }
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: format!("would vacuum journal to {max_size_mb}M"),
                    ..Default::default()
                };
            }
            result_from(op, run(JOURNALCTL, &[format!("--vacuum-size={max_size_mb}M")]), vec![])
        }
        HelperOp::FlatpakUninstall { refs, delete_data } => {
            if let Err(r) = check_targets(op, refs, is_valid_flatpak_ref) {
                return *r;
            }
            let mut a = s(&["uninstall", "--system", "-y", "--noninteractive"]);
            if *delete_data {
                a.push("--delete-data".into());
            }
            a.extend(refs.iter().cloned());
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: format!("would run flatpak {}", a.join(" ")),
                    ..Default::default()
                };
            }
            result_from(op, run(FLATPAK, &a), vec![])
        }
        HelperOp::FlatpakUninstallUnused {} => {
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: "would run flatpak uninstall --unused".into(),
                    ..Default::default()
                };
            }
            result_from(op, run(FLATPAK, &s(&["uninstall", "--system", "--unused", "-y", "--noninteractive"])), vec![])
        }
        HelperOp::FlatpakUpdate { refs } => {
            let mut a = s(&["update", "--system", "-y", "--noninteractive"]);
            if !refs.is_empty() {
                if let Err(r) = check_targets(op, refs, is_valid_flatpak_ref) {
                    return *r;
                }
                a.extend(refs.iter().cloned());
            }
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: format!("would run flatpak {}", a.join(" ")),
                    ..Default::default()
                };
            }
            result_from(op, run(FLATPAK, &a), vec![])
        }
        HelperOp::SnapRemove { names, purge } => {
            if let Err(r) = check_targets(op, names, is_valid_snap_name) {
                return *r;
            }
            for n in names {
                if let Some(why) = ctx.snap_reason(n) {
                    return refused(op, why);
                }
            }
            let mut a = s(&["remove"]);
            if *purge {
                a.push("--purge".into());
            }
            a.extend(names.iter().cloned());
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: format!("would run snap {}", a.join(" ")),
                    ..Default::default()
                };
            }
            result_from(op, run(SNAP, &a), names.clone())
        }
        HelperOp::SnapRemoveRevision { name, revision } => {
            if !is_valid_snap_name(name) {
                return refused(op, "invalid snap name");
            }
            if snap_current(name).as_deref() == Some(revision.to_string().as_str()) {
                return refused(op, format!("revision {revision} is the current revision of {name}"));
            }
            let a = vec!["remove".to_string(), name.clone(), format!("--revision={revision}")];
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: format!("would run snap {}", a.join(" ")),
                    ..Default::default()
                };
            }
            result_from(op, run(SNAP, &a), vec![])
        }
        HelperOp::SystemdStop { units } => {
            if let Err(r) = check_targets(op, units, is_valid_system_unit) {
                return *r;
            }
            for u in units {
                if let Some(why) = unit_reason(u, &ctx.extra) {
                    return refused(op, why);
                }
            }
            let mut a = s(&["stop", "--no-ask-password", "--"]);
            a.extend(units.iter().cloned());
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: format!("would run systemctl {}", a.join(" ")),
                    ..Default::default()
                };
            }
            result_from(op, run(SYSTEMCTL, &a), vec![])
        }
        HelperOp::SnapRefresh { names } => {
            let mut a = s(&["refresh"]);
            if !names.is_empty() {
                if let Err(r) = check_targets(op, names, is_valid_snap_name) {
                    return *r;
                }
                a.extend(names.iter().cloned());
            }
            if dry_run {
                return OpResult {
                    op: op.name().into(),
                    ok: true,
                    stdout_tail: format!("would run snap {}", a.join(" ")),
                    ..Default::default()
                };
            }
            result_from(op, run(SNAP, &a), vec![])
        }
    }
}

fn log(line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(LOG) {
        let _ = writeln!(f, "{line}");
    }
}

fn respond(resp: &HelperResponse) -> ! {
    let s = serde_json::to_string(resp).unwrap_or_else(|_| "{\"ok\":false}".into());
    let mut out = std::io::stdout();
    let _ = out.write_all(s.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    std::process::exit(if resp.ok { 0 } else { 1 });
}

fn fail(msg: &str) -> ! {
    respond(&HelperResponse { ok: false, dry_run: false, results: vec![], error: Some(msg.into()) })
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("slens-helper {}", slens_core::VERSION);
        return;
    }
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        fail("slens-helper must run as root (via pkexec)");
    }
    let mut buf = Vec::new();
    if std::io::stdin().take(HELPER_MAX_INPUT as u64 + 1).read_to_end(&mut buf).is_err() || buf.len() > HELPER_MAX_INPUT {
        fail("input too large or unreadable");
    }
    let req: HelperRequest = match serde_json::from_slice(&buf) {
        Ok(r) => r,
        Err(e) => fail(&format!("invalid request: {e}")),
    };
    if req.version != HELPER_PROTOCOL {
        fail("unsupported protocol version");
    }
    if req.ops.is_empty() || req.ops.len() > 32 {
        fail("1..32 operations required");
    }
    let caller = std::env::var("PKEXEC_UID").unwrap_or_else(|_| "root".into());
    let ctx = protect_ctx();
    let mut results = Vec::new();
    let mut ok = true;
    for op in &req.ops {
        let r = handle(&ctx, op, req.dry_run);
        log(&format!(
            "{} uid={caller} op={} dry_run={} ok={} refused={:?}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            serde_json::to_string(op).unwrap_or_default(),
            req.dry_run,
            r.ok,
            r.refused
        ));
        ok &= r.ok;
        let stop = !r.ok;
        results.push(r);
        if stop {
            break;
        }
    }
    respond(&HelperResponse { ok, dry_run: req.dry_run, results, error: None });
}
