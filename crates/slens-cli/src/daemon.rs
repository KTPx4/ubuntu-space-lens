//! `slens daemon`: keeps the cache fresh (inotify + debounce + incremental
//! scans in a child process), runs the last-used tracker, serves REST on the
//! Unix socket. Heavy scans run in a child `slens refresh --direct` process so
//! the daemon itself stays small.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use slens_core::config::Config;
use slens_core::env::Env;
use slens_core::executor::PkexecRunner;
use slens_core::model::Progress;
use slens_core::scan::Scope;
use slens_core::server::{AppState, router, trim_heap};
use slens_core::service::{ApiError, Service};
use slens_core::store::Store;
use std::io::BufRead;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

#[derive(Default)]
struct ScanState {
    running: bool,
    progress: Option<Progress>,
    queued: Option<(Scope, bool)>,
    /// Incremented when a scan finishes.
    generation: u64,
    last_report: Option<Value>,
}

/// Runs at most one scan at a time; extra requests are merged into one queued scan.
pub struct ScanManager {
    env: Env,
    state: Mutex<ScanState>,
    done: Condvar,
    tx: broadcast::Sender<String>,
}

fn merge(a: Scope, b: Scope) -> Scope {
    if a == b { a } else { Scope::All }
}

impl ScanManager {
    fn new(env: Env, tx: broadcast::Sender<String>) -> Arc<Self> {
        Arc::new(ScanManager { env, state: Mutex::new(ScanState::default()), done: Condvar::new(), tx })
    }

    fn snapshot(&self) -> (bool, Option<Progress>) {
        match self.state.lock() {
            Ok(s) => (s.running, s.progress.clone()),
            Err(_) => (false, None),
        }
    }

    /// Request a scan. With `wait`, block until a scan covering it finishes.
    pub fn request(self: &Arc<Self>, scope: Scope, wait: bool, full: bool) -> Result<Value, ApiError> {
        let target_gen;
        {
            let mut st = self.state.lock().map_err(|_| ApiError::new(500, "scan state poisoned"))?;
            if st.running {
                st.queued = Some(match st.queued {
                    Some((q, f)) => (merge(q, scope), f || full),
                    None => (scope, full),
                });
                target_gen = st.generation + 2;
            } else {
                st.running = true;
                target_gen = st.generation + 1;
                let me = self.clone();
                std::thread::spawn(move || me.worker(scope, full));
            }
            if !wait {
                return Ok(
                    json!({ "started": true, "finished": false, "scope": scope.as_str(), "message": "Refresh started; watch /v1/events or get_status." }),
                );
            }
        }
        let mut st = self.state.lock().map_err(|_| ApiError::new(500, "scan state poisoned"))?;
        while st.generation < target_gen {
            st = self.done.wait(st).map_err(|_| ApiError::new(500, "scan state poisoned"))?;
        }
        Ok(json!({ "started": true, "finished": true, "scope": scope.as_str(), "report": st.last_report }))
    }

    fn worker(self: Arc<Self>, mut scope: Scope, mut full: bool) {
        loop {
            let report = self.run_child(scope, full);
            let next = {
                let Ok(mut st) = self.state.lock() else { return };
                st.generation += 1;
                st.last_report = report;
                st.progress = None;
                let n = st.queued.take();
                if n.is_none() {
                    st.running = false;
                }
                self.done.notify_all();
                n
            };
            let _ = self.tx.send(json!({ "phase": "idle", "scope": scope.as_str() }).to_string());
            trim_heap();
            match next {
                Some((s, f)) => {
                    scope = s;
                    full = f;
                }
                None => return,
            }
        }
    }

    fn run_child(&self, scope: Scope, full: bool) -> Option<Value> {
        let exe = std::env::current_exe().ok()?;
        let mut cmd = std::process::Command::new(exe);
        cmd.args(["refresh", "--direct", "--progress-json", "--scope", scope.as_str()]);
        if full {
            cmd.arg("--full");
        }
        if self.env.fixture {
            cmd.arg("--root").arg(&self.env.root);
        }
        cmd.env("SLENS_HOME", &self.env.home);
        if self.env.config_dir == self.env.data_dir.join("config") {
            cmd.env("SLENS_DATA_DIR", &self.env.data_dir);
        }
        cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::inherit()).stdin(std::process::Stdio::null());
        // Scans are background work: be nice to the foreground.
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("slens daemon: cannot start scan: {e}");
                return None;
            }
        };
        // SAFETY: setpriority on our own child; harmless if it fails.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, child.id(), 10);
        }
        let mut report = None;
        if let Some(out) = child.stdout.take() {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if v.get("phase").and_then(Value::as_str) == Some("report") {
                        report = v.get("report").cloned();
                        continue;
                    }
                    if let Ok(p) = serde_json::from_value::<Progress>(v.clone())
                        && let Ok(mut st) = self.state.lock()
                    {
                        st.progress = Some(p);
                    }
                    let _ = self.tx.send(line);
                }
            }
        }
        let _ = child.wait();
        report
    }
}

fn watch_paths(env: &Env) -> Vec<std::path::PathBuf> {
    let mut v = vec![
        env.sys("/var/lib/dpkg"),
        env.sys("/var/lib/apt"),
        env.sys("/var/lib/snapd/snaps"),
        env.sys("/usr/share/applications"),
        env.home.join(".local/share/applications"),
        env.home.join(".local/bin"),
    ];
    for (_, base) in slens_core::scan::flatpak::installations(env) {
        v.push(base.join("app"));
        v.push(base.join("runtime"));
    }
    v
}

/// inotify watcher thread: any change -> debounce 2 s -> incremental `apps` scan.
fn start_inotify(env: Env, mgr: Arc<ScanManager>) {
    std::thread::Builder::new()
        .name("slens-inotify".into())
        .spawn(move || {
            use inotify::{Inotify, WatchMask};
            let Ok(mut ino) = Inotify::init() else {
                eprintln!("slens daemon: inotify unavailable; relying on periodic checks");
                return;
            };
            let mask = WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO | WatchMask::MOVED_FROM | WatchMask::CREATE | WatchMask::DELETE;
            let mut n = 0;
            for p in watch_paths(&env) {
                if p.is_dir() && ino.watches().add(&p, mask).is_ok() {
                    n += 1;
                }
            }
            eprintln!("slens daemon: watching {n} directories");
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let mgr2 = mgr.clone();
            std::thread::spawn(move || {
                // Debounce: wait for 2 s of quiet after the last event.
                while rx.recv().is_ok() {
                    loop {
                        match rx.recv_timeout(Duration::from_secs(2)) {
                            Ok(()) => continue,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                            Err(_) => return,
                        }
                    }
                    let _ = mgr2.request(Scope::Apps, false, false);
                }
            });
            let mut buf = [0u8; 4096];
            loop {
                match ino.read_events_blocking(&mut buf) {
                    Ok(events) => {
                        let mut any = false;
                        for e in events {
                            let name = e.name.map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            // dpkg writes many temp files; the status file and .list files matter.
                            if name.ends_with("-old") || name == "lock" || name == "lock-frontend" || name.starts_with(".#") {
                                continue;
                            }
                            any = true;
                        }
                        if any {
                            let _ = tx.send(());
                        }
                    }
                    Err(e) => {
                        eprintln!("slens daemon: inotify read failed: {e}");
                        std::thread::sleep(Duration::from_secs(5));
                    }
                }
            }
        })
        .ok();
}

/// Periodic maintenance: dirs/updates refresh, backup retention, heap trim.
fn start_periodic(env: Env, mgr: Arc<ScanManager>) {
    std::thread::Builder::new()
        .name("slens-periodic".into())
        .spawn(move || {
            let mut last_purge = Instant::now() - Duration::from_secs(86_400);
            loop {
                std::thread::sleep(Duration::from_secs(60));
                let cfg = Config::load(&env);
                if let Ok(Some(s)) = Store::open_ro(&env) {
                    let now = slens_core::util::now();
                    let age_of = |k: &str| s.meta_i64(k).map(|t| now - t).unwrap_or(i64::MAX);
                    let (dirs_age, updates_age, dev_age) = (age_of("dirs_at"), age_of("updates_at"), age_of("dev_at"));
                    let fp_changed = s.meta_get("fp").is_some_and(|fp| fp != slens_core::scan::fingerprint(&env));
                    drop(s);
                    let age = |k: &str| if k == "dirs_at" { dirs_age } else { updates_age };
                    if fp_changed {
                        let _ = mgr.request(Scope::Apps, false, false);
                    } else if age("dirs_at") > cfg.dirs_refresh_hours as i64 * 3600 {
                        let _ = mgr.request(Scope::Dirs, false, false);
                    } else if cfg.updates_refresh_hours > 0 && age("updates_at") > cfg.updates_refresh_hours as i64 * 3600 {
                        let _ = mgr.request(Scope::Updates, false, false);
                    } else if cfg.dev_refresh_hours > 0 && dev_age > cfg.dev_refresh_hours as i64 * 3600 {
                        let _ = mgr.request(Scope::Dev, false, false);
                    }
                }
                if last_purge.elapsed() > Duration::from_secs(86_400) {
                    let freed = slens_core::executor::purge_backups(&env, cfg.trash_retention_days);
                    if freed > 0 {
                        slens_core::audit::record(
                            &env,
                            "daemon",
                            "backup_retention",
                            &json!({ "days": cfg.trash_retention_days }),
                            &format!("freed {freed}"),
                        );
                    }
                    last_purge = Instant::now();
                }
                trim_heap();
            }
        })
        .ok();
}

fn limit_arenas() {
    // Fewer malloc arenas = lower idle RSS for a mostly idle multi-threaded daemon.
    // SAFETY: mallopt is safe to call at startup.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

fn bind_socket(env: &Env) -> Result<tokio::net::UnixListener> {
    let sock = &env.socket;
    if slens_core::client::daemon_alive(sock) {
        bail!("another slens daemon is already listening on {}", sock.display());
    }
    let _ = std::fs::remove_file(sock);
    if let Some(p) = sock.parent() {
        std::fs::create_dir_all(p)?;
    }
    let l = tokio::net::UnixListener::bind(sock).with_context(|| format!("bind {}", sock.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(sock, std::fs::Permissions::from_mode(0o600))?;
    Ok(l)
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(_) => return std::future::pending().await,
    };
    tokio::select! {
        _ = term.recv() => {},
        _ = tokio::signal::ctrl_c() => {},
    }
}

pub fn run(env: Env, tracker_flag: bool) -> Result<()> {
    limit_arenas();
    env.ensure_dirs()?;
    let cfg = Config::load(&env);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(4).build()?;
    let (tx, _) = broadcast::channel::<String>(64);
    let mgr = ScanManager::new(env.clone(), tx.clone());
    {
        let store = Store::open_rw(&env)?;
        if cfg.tracker_enabled && tracker_flag && store.meta_get("tracking_since").is_none() {
            store.meta_set("tracking_since", &slens_core::util::now().to_string())?;
        }
        let never = store.meta_get("apps_at").is_none();
        let stale = store.meta_get("fp").is_none_or(|fp| fp != slens_core::scan::fingerprint(&env));
        drop(store);
        if never {
            let _ = mgr.request(Scope::All, false, false);
        } else if stale {
            let _ = mgr.request(Scope::Apps, false, false);
        }
    }
    let mut svc = Service::new(env.clone());
    svc.is_daemon = true;
    let m1 = mgr.clone();
    svc.scan_hook = Some(Arc::new(move |scope, wait, full| m1.request(scope, wait, full)));
    let m2 = mgr.clone();
    svc.state_hook = Some(Arc::new(move || m2.snapshot()));
    start_inotify(env.clone(), mgr.clone());
    start_periodic(env.clone(), mgr.clone());
    if cfg.tracker_enabled && tracker_flag {
        crate::tracker::start(env.clone(), cfg.tracker_interval_secs);
    }
    let state = AppState { svc, events: Some(tx), require_token: false, runner: Arc::new(PkexecRunner::default()) };
    let app = router(state);
    let sock_path = env.socket.clone();
    let sock_print = sock_path.clone();
    rt.block_on(async move {
        let listener = bind_socket(&env)?;
        eprintln!("slens daemon {}: listening on {}", slens_core::VERSION, sock_print.display());
        axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await.context("serve")?;
        Ok::<(), anyhow::Error>(())
    })?;
    let _ = std::fs::remove_file(&sock_path);
    Ok(())
}

/// `slens serve`: REST only (no tracker/inotify), Unix socket and optional localhost TCP.
pub fn serve_only(env: Env, tcp: Option<String>) -> Result<()> {
    limit_arenas();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let svc = Service::new(env.clone());
    let unix_app = router(AppState { svc: svc.clone(), events: None, require_token: false, runner: Arc::new(PkexecRunner::default()) });
    let sock = env.socket.clone();
    rt.block_on(async move {
        let listener = bind_socket(&env)?;
        eprintln!("slens serve: unix socket {}", env.socket.display());
        let u = tokio::spawn(async move { axum::serve(listener, unix_app).await });
        if let Some(addr) = tcp {
            let sa: std::net::SocketAddr = addr.parse().context("bad --tcp address")?;
            if !sa.ip().is_loopback() {
                bail!("--tcp must be a loopback address (127.0.0.1 or ::1)");
            }
            let tcp_app = router(AppState { svc, events: None, require_token: true, runner: Arc::new(PkexecRunner::default()) });
            let l = tokio::net::TcpListener::bind(sa).await?;
            eprintln!("slens serve: http://{sa} (bearer token required; create one with `slens token create`)");
            axum::serve(l, tcp_app).with_graceful_shutdown(shutdown_signal()).await?;
        } else {
            shutdown_signal().await;
        }
        u.abort();
        Ok::<(), anyhow::Error>(())
    })?;
    let _ = std::fs::remove_file(&sock);
    Ok(())
}
