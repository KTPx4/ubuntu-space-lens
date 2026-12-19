use super::stop::{STOP_PLAN_TTL, StopRequest};
use super::*;
use crate::env::EnvOverrides;
use crate::model::{PlanKind, PlanStatus, StepAction};
use std::fs;

struct FakeProc<'a> {
    pid: u32,
    ppid: u32,
    comm: &'a str,
    exe: Option<&'a str>,
    cgroup: &'a str,
    rss_pages: u64,
    flags: u64,
}

fn write_proc(root: &Path, p: &FakeProc) {
    let uid = my_uid();
    let d = root.join(format!("proc/{}", p.pid));
    fs::create_dir_all(&d).unwrap();
    fs::write(
        d.join("stat"),
        format!(
            "{} ({}) S {} {} {} 0 -1 {} 0 0 0 0 10 5 0 0 20 0 1 0 {} 1000 {} 0 0",
            p.pid,
            p.comm,
            p.ppid,
            p.pid,
            p.pid,
            p.flags,
            1000 + p.pid,
            p.rss_pages
        ),
    )
    .unwrap();
    fs::write(d.join("cgroup"), format!("0::{}\n", p.cgroup.replace("UID", &uid.to_string()))).unwrap();
    if let Some(e) = p.exe {
        std::os::unix::fs::symlink(e, d.join("exe")).unwrap();
    }
}

fn fixture() -> (tempfile::TempDir, Env) {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let uid = my_uid();
    let procs = [
        FakeProc {
            pid: 1,
            ppid: 0,
            comm: "systemd",
            exe: Some("/usr/lib/systemd/systemd"),
            cgroup: "/init.scope",
            rss_pages: 3000,
            flags: 0,
        },
        FakeProc { pid: 2, ppid: 0, comm: "kthreadd", exe: None, cgroup: "/", rss_pages: 0, flags: procfs::PF_KTHREAD },
        FakeProc {
            pid: 50,
            ppid: 1,
            comm: "systemd",
            exe: Some("/usr/lib/systemd/systemd"),
            cgroup: "/user.slice/user-UID.slice/user@UID.service/init.scope",
            rss_pages: 2000,
            flags: 0,
        },
        FakeProc {
            pid: 100,
            ppid: 50,
            comm: "gnome-shell",
            exe: Some("/usr/bin/gnome-shell"),
            cgroup: "/user.slice/user-UID.slice/user@UID.service/session.slice/org.gnome.Shell@x11.service",
            rss_pages: 90_000,
            flags: 0,
        },
        FakeProc {
            pid: 200,
            ppid: 100,
            comm: "chrome",
            exe: Some("/opt/google/chrome/chrome"),
            cgroup: "/user.slice/user-UID.slice/user@UID.service/app.slice/app-gnome-google\\x2dchrome-200.scope",
            rss_pages: 50_000,
            flags: 0,
        },
        FakeProc {
            pid: 201,
            ppid: 200,
            comm: "chrome",
            exe: Some("/opt/google/chrome/chrome"),
            cgroup: "/user.slice/user-UID.slice/user@UID.service/app.slice/app-gnome-google\\x2dchrome-200.scope",
            rss_pages: 30_000,
            flags: 0,
        },
        FakeProc {
            pid: 299,
            ppid: 50,
            comm: "gnome-terminal-",
            exe: Some("/usr/libexec/gnome-terminal-server"),
            cgroup: "/user.slice/user-UID.slice/user@UID.service/app.slice/app-gnome-org.gnome.Terminal-299.scope",
            rss_pages: 10_000,
            flags: 0,
        },
        FakeProc {
            pid: 300,
            ppid: 299,
            comm: "kiro-cli",
            exe: Some("/home/u/.local/bin/kiro-cli"),
            cgroup: "/user.slice/user-UID.slice/user@UID.service/app.slice/app-gnome-org.gnome.Terminal-299.scope",
            rss_pages: 5_000,
            flags: 0,
        },
        FakeProc {
            pid: 400,
            ppid: 50,
            comm: "foo",
            exe: Some("/usr/bin/foo"),
            cgroup: "/user.slice/user-UID.slice/user@UID.service/app.slice/foo.service",
            rss_pages: 1_000,
            flags: 0,
        },
    ];
    for p in &procs {
        write_proc(r, p);
    }
    fs::write(r.join("proc/meminfo"), "MemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 400 kB\nSwapTotal: 50 kB\nSwapFree: 20 kB\n")
        .unwrap();
    fs::create_dir_all(r.join("proc/pressure")).unwrap();
    fs::write(
        r.join("proc/pressure/memory"),
        "some avg10=6.00 avg60=1.00 avg300=0.50 total=1\nfull avg10=1.00 avg60=0.10 avg300=0.00 total=1\n",
    )
    .unwrap();
    let cg = r.join("sys/fs/cgroup");
    for (rel, bytes) in [
        ("system.slice/cups.service", 7_000_000u64),
        ("system.slice/dbus.service", 3_000_000),
        ("system.slice/system-getty.slice/getty@tty1.service", 500_000),
        ("user.slice/user-UID.slice/session-2.scope", 9_000_000),
        ("user.slice/user-UID.slice/user@UID.service/init.scope", 8_000_000),
        ("user.slice/user-UID.slice/user@UID.service/app.slice/app-gnome-google\\x2dchrome-200.scope", 400_000_000),
        ("user.slice/user-UID.slice/user@UID.service/app.slice/app-gnome-org.gnome.Terminal-299.scope", 60_000_000),
        ("user.slice/user-UID.slice/user@UID.service/app.slice/foo.service", 5_000_000),
        ("user.slice/user-UID.slice/user@UID.service/session.slice/org.gnome.Shell@x11.service", 300_000_000),
    ] {
        let dir = cg.join(rel.replace("UID", &uid.to_string()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("memory.current"), format!("{bytes}\n")).unwrap();
    }
    let env = Env::detect(EnvOverrides { root: Some(r.into()), ..Default::default() });
    (d, env)
}

#[test]
fn totals_use_mem_available() {
    let (_d, env) = fixture();
    let s = sample(&env, View::Totals, 100, None);
    assert_eq!(s.totals.total_bytes, 1000 * 1024);
    assert_eq!(s.totals.used_bytes, 600 * 1024);
    assert_eq!(s.totals.used_percent, 60.0);
    assert_eq!(s.totals.swap_used_bytes, 30 * 1024);
    assert_eq!(s.totals.pressure.as_ref().unwrap().level, "medium");
    assert!(s.groups.is_none() && s.processes.is_none() && s.units.is_none());
}

#[test]
fn groups_protection_and_stop_methods() {
    let (_d, env) = fixture();
    let s = sample(&env, View::All, 100, None);
    assert_eq!(s.counts.kernel_threads, 1);
    assert_eq!(s.counts.processes, 8);
    let g = |id: &str| s.groups.as_ref().unwrap().iter().find(|g| g.id == id).cloned().unwrap_or_else(|| panic!("no group {id}"));
    let page = page_size();
    let chrome = g("unit:app-gnome-google\\x2dchrome");
    assert_eq!(chrome.kind, GroupKind::Unit);
    assert_eq!(chrome.name, "google-chrome");
    assert_eq!(chrome.processes, 2);
    assert_eq!(chrome.rss_bytes, 80_000 * page);
    assert_eq!(chrome.stop_via, Some(StopVia::Unit));
    assert!(!chrome.protected);
    // The terminal hosts a Kiro CLI, so it is protected as its parent.
    let term = g("unit:app-gnome-org.gnome.Terminal");
    assert!(term.protected, "{term:?}");
    assert_eq!(term.stop_via, None);
    assert!(g("unit:org.gnome.Shell@x11").protected);
    assert!(g("unit:foo").stop_via == Some(StopVia::Unit));
    let ps = s.processes.as_ref().unwrap();
    let p = |pid: u32| ps.iter().find(|p| p.pid == pid).unwrap();
    assert!(p(1).protected);
    assert!(p(50).protected, "systemd --user");
    assert!(p(299).protected_reason.as_deref().unwrap_or("").contains("parent of protected"));
    assert!(p(300).protected);
    assert!(!p(201).protected);
    assert_eq!(p(201).group, "unit:app-gnome-google\\x2dchrome");
    assert_eq!(ps[0].pid, 100, "sorted by RSS");
    let us = s.units.as_ref().unwrap();
    let u = |n: &str| us.iter().find(|u| u.name == n).unwrap_or_else(|| panic!("no unit {n}"));
    assert_eq!(u("cups.service").memory_bytes, 7_000_000);
    assert_eq!(u("cups.service").manager, procfs::Manager::System);
    assert!(!u("cups.service").protected);
    assert!(u("dbus.service").protected);
    assert!(u("getty@tty1.service").protected);
    assert!(u("session-2.scope").protected);
    let chrome_u = u("app-gnome-google\\x2dchrome-200.scope");
    assert_eq!((chrome_u.manager, chrome_u.processes, chrome_u.protected), (procfs::Manager::User, 2, false));
    let term_u = u("app-gnome-org.gnome.Terminal-299.scope");
    assert!(term_u.protected_reason.as_deref().unwrap_or("").contains("protected process"), "{term_u:?}");
    assert_eq!(us[0].name, "app-gnome-google\\x2dchrome-200.scope", "sorted by memory");
    assert!(!s.notes.is_empty());
}

fn mk(pid: u32, ppid: u32, starttime: u64, app: Option<&str>, unit: &str, critical: Option<(&str, bool)>) -> Proc {
    Proc {
        pid,
        ppid,
        starttime,
        uid: my_uid(),
        rss_bytes: 1 << 20,
        exe: Some(format!("/usr/bin/p{pid}")),
        name: format!("p{pid}"),
        cgroup: format!("/user.slice/user-1.slice/user@1.service/app.slice/{unit}"),
        unit: Some((procfs::Manager::User, unit.to_string())),
        app: app.map(str::to_string),
        app_name: app.map(|a| format!("Name of {a}")),
        cpu: Some(0.0),
        first_seen: 0,
        active_at: 0,
        critical: critical.map(|c| c.0.to_string()),
        seed: critical.is_some_and(|c| c.1),
        foreign: false,
    }
}

#[test]
fn scope_leader_names_the_app_and_stray_children_do_not_protect_parents() {
    let mut procs = vec![
        mk(10, 1, 100, Some("apt:foo"), "app-gnome-foo-100.scope", None),
        mk(11, 10, 101, None, "app-gnome-foo-100.scope", None),
        // A child of 10 left in gnome-shell's (protected) unit.
        mk(12, 10, 102, None, "org.gnome.Shell@x11.service", Some(("runs in a protected unit", false))),
        // A protected process (by name) protects its parent 20.
        mk(20, 1, 200, None, "app-gnome-term-200.scope", None),
        mk(21, 20, 201, None, "app-gnome-term-200.scope", Some(("kiro-cli is protected", true))),
    ];
    protect_ancestors(&mut procs, u32::MAX);
    let snap = Snapshot { procs, kernel_threads: 0, uid: my_uid(), at: 1000 };
    let (gs, members) = groups(&snap);
    let foo = gs.iter().find(|g| g.id == "app:apt:foo").unwrap();
    assert_eq!(foo.processes, 2);
    assert_eq!(foo.name, "Name of apt:foo");
    assert!(!foo.protected, "{foo:?}");
    assert_eq!(foo.stop_via, Some(StopVia::Unit));
    assert_eq!(foo.idle_seconds, Some(1000));
    assert_eq!(members["app:apt:foo"].len(), 2);
    let term = gs.iter().find(|g| g.id == "unit:app-gnome-term").unwrap();
    assert!(term.protected);
    assert!(snap.procs[3].critical.as_deref().unwrap().starts_with("parent of protected"));
}

#[test]
fn limit_puts_the_rest_in_other() {
    let (_d, env) = fixture();
    let s = sample(&env, View::Processes, 3, None);
    let ps = s.processes.unwrap();
    assert_eq!(ps.len(), 3);
    let o = s.processes_other.unwrap();
    assert_eq!(o.count, 5);
    assert!(o.bytes > 0);
    let only = sample(&env, View::Processes, 100, Some("unit:app-gnome-google\\x2dchrome")).processes.unwrap();
    assert_eq!(only.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![200, 201]);
}

#[test]
fn json_is_small_and_views_parse() {
    let (_d, env) = fixture();
    let s = sample(&env, View::Groups, 100, None);
    let j = serde_json::to_string(&s).unwrap();
    assert!(j.len() < 64 * 1024);
    assert!(j.contains("\"groups\":[") && !j.contains("\"processes\":["));
    assert_eq!(View::parse(None), Some(View::Groups));
    assert_eq!(View::parse(Some("services")), Some(View::Units));
    assert_eq!(View::parse(Some("x")), None);
}

#[test]
fn stop_plans_refuse_fixtures() {
    let (_d, env) = fixture();
    let e = stop::create(&env, &StopRequest { groups: vec!["unit:foo".into()], ..Default::default() }, "test").unwrap_err();
    assert!(matches!(e, crate::planner::PlanError::BadRequest(_)));
}

fn live_env(d: &Path) -> Env {
    Env::detect(EnvOverrides { data_dir: Some(d.into()), home: Some(d.join("home")), ..Default::default() })
}

struct NoRoot;
impl crate::executor::RootRunner for NoRoot {
    fn run(&self, _: &crate::ops::HelperRequest) -> anyhow::Result<crate::ops::HelperResponse> {
        anyhow::bail!("no root in tests")
    }
}

fn approve_and_run(env: &Env, mut p: crate::model::Plan) -> crate::model::Plan {
    crate::planner::approve(&mut p, "cli-tty", false).unwrap();
    crate::executor::execute(env, &crate::config::Config::default(), p, false, &NoRoot).unwrap()
}

fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

/// Stops a `sleep` this test started (never a host process).
#[test]
fn stop_own_child_by_pid_and_refuse_changed_identity() {
    if is_root() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let env = live_env(d.path());
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let pid = child.id();
    let p = stop::create(&env, &StopRequest { pids: vec![pid], ..Default::default() }, "test").unwrap();
    assert_eq!(p.kind, PlanKind::Stop);
    assert_eq!(p.steps[0].action, StepAction::StopProcesses);
    assert!(p.steps[0].targets[0].starts_with(&format!("{pid}:")));
    assert!(p.steps[0].targets[0].ends_with("sleep"), "{:?}", p.steps[0].targets);
    // A target whose exe does not match is refused and nothing is signalled.
    let mut bad = p.clone();
    let t = bad.steps[0].targets[0].clone();
    bad.steps[0].targets[0] = format!("{}/not-sleep", t.rsplit_once('/').unwrap().0);
    bad.content_hash = crate::planner::recompute_hash(&bad);
    let r = approve_and_run(&env, bad);
    assert_eq!(r.status, PlanStatus::Failed);
    assert!(r.result.unwrap().steps[0].message.contains("refused"));
    assert!(child.try_wait().unwrap().is_none(), "child must still run");
    // The real plan stops it with SIGTERM.
    let r = approve_and_run(&env, p);
    assert_eq!(r.status, PlanStatus::Done, "{:?}", r.result);
    let st = child.wait().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(st.signal(), Some(libc::SIGTERM));
}

#[test]
fn ttl_and_dry_run() {
    if is_root() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let env = live_env(d.path());
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let mut p = stop::create(&env, &StopRequest { pids: vec![child.id()], ..Default::default() }, "test").unwrap();
    let dry = crate::executor::execute(&env, &crate::config::Config::default(), p.clone(), true, &NoRoot).unwrap();
    assert!(dry.result.unwrap().steps[0].message.starts_with("dry-run: would send SIGTERM"));
    assert!(child.try_wait().unwrap().is_none());
    crate::planner::approve(&mut p, "cli-tty", false).unwrap();
    p.created_at -= STOP_PLAN_TTL + 1;
    assert!(crate::planner::check_executable(&p).unwrap_err().contains("expire"));
    child.kill().unwrap();
    child.wait().unwrap();
}

/// SIGTERM is ignored -> the plan reports it; a second, explicit force plan kills it.
#[test]
fn force_is_a_second_plan() {
    if is_root() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let env = live_env(d.path());
    let mut child = std::process::Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 1; done"]).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let req = StopRequest { pids: vec![child.id()], ..Default::default() };
    let r = approve_and_run(&env, stop::create(&env, &req, "test").unwrap());
    assert_eq!(r.status, PlanStatus::Failed);
    assert!(r.result.unwrap().steps[0].message.contains("still running"));
    assert!(child.try_wait().unwrap().is_none());
    let k = stop::create(&env, &StopRequest { force: true, ..req }, "test").unwrap();
    assert_eq!(k.steps[0].action, StepAction::KillProcesses);
    assert!(k.title.starts_with("Force stop"));
    let r = approve_and_run(&env, k);
    assert_eq!(r.status, PlanStatus::Done, "{:?}", r.result);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
}

#[test]
fn refuses_protected_live_targets() {
    if is_root() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let env = live_env(d.path());
    // This test process (SpaceLens itself here) and PID 1 are never stoppable.
    for pid in [std::process::id(), 1] {
        let e = stop::create(&env, &StopRequest { pids: vec![pid], ..Default::default() }, "test").unwrap_err();
        assert!(matches!(e, crate::planner::PlanError::Blocked(_)), "{pid}: {e:?}");
    }
    let e = stop::create(&env, &StopRequest::default(), "test").unwrap_err();
    assert!(matches!(e, crate::planner::PlanError::BadRequest(_)));
}
