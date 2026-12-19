//! `slens doctor` (installation checks) and `slens setup` (first run).

use crate::Ctx;
use anyhow::Result;
use serde_json::{Value, json};
use slens_core::store::Store;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum Lvl {
    Ok,
    Warn,
    Fail,
}

fn check(v: &mut Vec<(Lvl, String, String)>, lvl: Lvl, name: &str, detail: impl Into<String>) {
    v.push((lvl, name.to_string(), detail.into()));
}

fn cmd_ok(prog: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(prog).args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

pub fn run(ctx: &Ctx) -> Result<i32> {
    use std::os::unix::fs::MetadataExt;
    let mut r = Vec::new();
    let env = &ctx.env;
    check(&mut r, Lvl::Ok, "version", format!("slens {}", slens_core::VERSION));
    let helper = Path::new(slens_core::executor::HELPER_PATH);
    match std::fs::metadata(helper) {
        Ok(m) if m.uid() == 0 && m.mode() & 0o022 == 0 => {
            check(&mut r, Lvl::Ok, "root helper", format!("{} (root-owned, not writable by others)", helper.display()))
        }
        Ok(_) => check(&mut r, Lvl::Fail, "root helper", format!("{} has unsafe ownership/permissions", helper.display())),
        Err(_) => {
            check(&mut r, Lvl::Warn, "root helper", format!("{} missing: uninstall/update/clean as root will not work", helper.display()))
        }
    }
    let policy = Path::new("/usr/share/polkit-1/actions/org.spacelens.helper.policy");
    check(&mut r, if policy.exists() { Lvl::Ok } else { Lvl::Warn }, "polkit policy", policy.display().to_string());
    check(&mut r, if Path::new("/usr/bin/pkexec").exists() { Lvl::Ok } else { Lvl::Warn }, "pkexec", "/usr/bin/pkexec");
    let unit = ["/usr/lib/systemd/user/slens.service", "/lib/systemd/user/slens.service"].into_iter().find(|p| Path::new(p).exists());
    check(&mut r, if unit.is_some() { Lvl::Ok } else { Lvl::Warn }, "systemd user unit", unit.unwrap_or("slens.service not installed"));
    let active = cmd_ok("systemctl", &["--user", "is-active", "slens.service"]);
    check(
        &mut r,
        if active.as_deref() == Some("active") { Lvl::Ok } else { Lvl::Warn },
        "service",
        active.unwrap_or_else(|| "inactive (run `slens setup`)".into()),
    );
    let alive = slens_core::client::daemon_alive(&env.socket);
    check(
        &mut r,
        if alive { Lvl::Ok } else { Lvl::Warn },
        "daemon socket",
        format!("{} {}", env.socket.display(), if alive { "responding" } else { "not responding" }),
    );
    match Store::open_ro(env) {
        Ok(Some(s)) => {
            let n = s.count_apps();
            let age = s.meta_i64("apps_at").map(|t| slens_core::util::now() - t);
            check(
                &mut r,
                if n > 0 { Lvl::Ok } else { Lvl::Warn },
                "database",
                format!(
                    "{} · {n} apps · last scan {}",
                    env.db_path().display(),
                    age.map(|a| format!("{}s ago", a)).unwrap_or_else(|| "never".into())
                ),
            );
            check(&mut r, Lvl::Ok, "exe index", format!("{} executables indexed for the tracker", s.exe_count()));
        }
        Ok(None) => check(&mut r, Lvl::Warn, "database", "not created yet (run `slens setup` or `slens refresh --wait`)"),
        Err(e) => check(&mut r, Lvl::Fail, "database", format!("{e:#}")),
    }
    match std::fs::read_to_string(env.snapshot_md()) {
        Ok(t) => {
            let tok = slens_core::snapshot::estimate_tokens(&t);
            check(
                &mut r,
                if tok <= 4500 { Lvl::Ok } else { Lvl::Warn },
                "snapshot.md",
                format!("{} (~{tok} tokens)", env.snapshot_md().display()),
            );
        }
        Err(_) => check(&mut r, Lvl::Warn, "snapshot.md", "missing"),
    }
    let webkit = ["/usr/lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0", "/usr/lib/aarch64-linux-gnu/libwebkit2gtk-4.1.so.0"]
        .iter()
        .any(|p| Path::new(p).exists());
    check(
        &mut r,
        if webkit { Lvl::Ok } else { Lvl::Warn },
        "webkit2gtk-4.1",
        if webkit { "present (GUI can run)" } else { "missing (GUI cannot run)" },
    );
    let gui = Path::new("/usr/bin/spacelens-gui").exists();
    check(&mut r, if gui { Lvl::Ok } else { Lvl::Warn }, "GUI", if gui { "/usr/bin/spacelens-gui" } else { "not installed" });
    let fav = cmd_ok("gsettings", &["get", "org.gnome.shell", "favorite-apps"]);
    check(
        &mut r,
        if fav.is_some() { Lvl::Ok } else { Lvl::Warn },
        "dock (gsettings)",
        if fav.is_some() { "org.gnome.shell favorite-apps available" } else { "not available: dock shortcuts disabled" },
    );
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let at = slens_core::util::atime_mode(&mounts, "/");
    check(
        &mut r,
        if at == "noatime" { Lvl::Warn } else { Lvl::Ok },
        "atime",
        format!("/ is mounted {at}{}", if at == "noatime" { ": atime heuristic off, rely on the tracker" } else { "" }),
    );
    let cfg = slens_core::config::Config::load(env);
    check(
        &mut r,
        Lvl::Ok,
        "config",
        format!("{} (tracker {})", env.config_file().display(), if cfg.tracker_enabled { "on" } else { "off" }),
    );

    let fails = r.iter().filter(|x| x.0 == Lvl::Fail).count();
    if ctx.out.json {
        let v: Vec<Value> = r.iter().map(|(l, n, d)| json!({ "check": n, "status": match l { Lvl::Ok => "ok", Lvl::Warn => "warn", Lvl::Fail => "fail" }, "detail": d })).collect();
        ctx.out.print_json(&json!({ "ok": fails == 0, "checks": v }));
    } else {
        for (l, n, d) in &r {
            let tag = match l {
                Lvl::Ok => ctx.out.good(" OK "),
                Lvl::Warn => ctx.out.warn("WARN"),
                Lvl::Fail => ctx.out.bad("FAIL"),
            };
            println!("[{tag}] {n:<18} {d}");
        }
    }
    Ok(if fails > 0 { 1 } else { 0 })
}

pub fn setup(ctx: &Ctx, no_service: bool) -> Result<i32> {
    let env = &ctx.env;
    env.ensure_dirs()?;
    let cfg = slens_core::config::Config::load(env);
    if !env.config_file().exists() {
        cfg.save(env)?;
        println!("created {}", env.config_file().display());
    }
    let mut daemon = false;
    if !no_service {
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).status();
        match Command::new("systemctl").args(["--user", "enable", "--now", "slens.service"]).status() {
            Ok(s) if s.success() => {
                println!("enabled and started slens.service (systemd user unit)");
                for _ in 0..50 {
                    if slens_core::client::daemon_alive(&env.socket) {
                        daemon = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            _ => println!("could not enable slens.service; continuing without the daemon"),
        }
    }
    println!("running the first full scan…");
    let svc = ctx.svc();
    let caller = ctx.caller();
    let started = std::time::Instant::now();
    if daemon {
        svc.refresh(&slens_core::service::RefreshRequest { scope: Some("all".into()), wait: Some(true), full: None }, &caller, true)
            .map_err(anyhow::Error::new)?;
    } else {
        let p = |p: &slens_core::model::Progress| eprintln!("[{}] {}", p.phase, p.message);
        slens_core::scan::run(
            env,
            &cfg,
            &slens_core::scan::ScanOptions { scope: slens_core::scan::Scope::All, full: false, progress: &p },
        )?;
    }
    println!("scan done in {:.1} s", started.elapsed().as_secs_f64());
    let snap = std::fs::read_to_string(env.snapshot_md()).unwrap_or_default();
    println!("snapshot: {} (~{} tokens)", env.snapshot_md().display(), slens_core::snapshot::estimate_tokens(&snap));
    println!("\nConnect an AI agent:");
    println!("  slens integrate claude-code      # prints the `claude mcp add` command");
    println!("  slens integrate claude-desktop --write");
    println!("  slens integrate cursor --write");
    println!("Open the GUI: spacelens-gui   ·   check: slens doctor");
    Ok(0)
}
