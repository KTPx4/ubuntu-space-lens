//! Last-used tracker: polls `/proc` every few seconds, only looks at NEW pids
//! (cost ~0 when idle), maps the executable to an app via the `exe_index`
//! table, and writes `usage` in batches at most every 30 s.

use slens_core::env::Env;
use slens_core::store::Store;
use slens_core::util::{now, sha256_hex};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const INTERPRETERS: &[&str] = &["python", "perl", "ruby", "node", "bash", "sh", "dash", "zsh", "java", "lua", "php", "gjs"];

struct Resolver {
    cache: HashMap<String, Option<String>>,
    /// (directory prefix, app id) for manual/AppImage apps.
    prefixes: Vec<(String, String)>,
    flatpak_ids: HashSet<String>,
    loaded: Instant,
}

impl Resolver {
    fn new() -> Self {
        Resolver {
            cache: HashMap::new(),
            prefixes: Vec::new(),
            flatpak_ids: HashSet::new(),
            loaded: Instant::now() - Duration::from_secs(3600),
        }
    }

    fn reload(&mut self, store: &Store) {
        self.cache.clear();
        self.prefixes.clear();
        self.flatpak_ids.clear();
        if let Ok(apps) = store.load_apps() {
            for a in apps {
                match a.source() {
                    slens_core::model::Source::Manual | slens_core::model::Source::Appimage => {
                        if let Some(l) = a.location.filter(|l| std::path::Path::new(l).is_dir()) {
                            self.prefixes.push((format!("{}/", l.trim_end_matches('/')), a.id.clone()));
                        }
                    }
                    slens_core::model::Source::Flatpak => {
                        self.flatpak_ids.insert(a.id.clone());
                    }
                    _ => {}
                }
            }
        }
        self.prefixes.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        self.loaded = Instant::now();
    }

    fn lookup_path(&mut self, store: &Store, path: &str) -> Option<String> {
        if let Some(v) = self.cache.get(path) {
            return v.clone();
        }
        let mut r = store.lookup_exe(path);
        if r.is_none() {
            r = self.prefixes.iter().find(|(p, _)| path.starts_with(p.as_str())).map(|(_, id)| id.clone());
        }
        if self.cache.len() > 4096 {
            self.cache.clear();
        }
        self.cache.insert(path.to_string(), r.clone());
        r
    }

    fn resolve(&mut self, store: &Store, pid: u32) -> Option<String> {
        let proc = format!("/proc/{pid}");
        // Flatpak: the cgroup names the app (app-flatpak-<id>-<n>.scope).
        if let Ok(cg) = std::fs::read_to_string(format!("{proc}/cgroup"))
            && let Some(i) = cg.find("app-flatpak-")
        {
            let rest = &cg[i + 12..];
            let end = rest.find(".scope").unwrap_or(rest.len());
            let body = &rest[..end];
            let id = body.rsplit_once('-').map(|(a, _)| a).unwrap_or(body);
            for cand in [format!("flatpak:{id}"), format!("flatpak:{id}~user")] {
                if self.flatpak_ids.contains(&cand) {
                    return Some(cand);
                }
            }
        }
        // /proc/<pid>/exe needs ptrace access; fall back to an absolute argv[0].
        let exe = match std::fs::read_link(format!("{proc}/exe")) {
            Ok(p) => p.to_string_lossy().trim_end_matches(" (deleted)").to_string(),
            Err(_) => {
                let cmd = std::fs::read(format!("{proc}/cmdline")).ok()?;
                let argv0 = String::from_utf8_lossy(cmd.split(|b| *b == 0).next()?).into_owned();
                if !argv0.starts_with('/') {
                    return None;
                }
                argv0
            }
        };
        if let Some(rest) = exe.strip_prefix("/snap/") {
            let name = rest.split('/').next()?;
            return Some(format!("snap:{name}"));
        }
        // AppImage: the runtime exports $APPIMAGE.
        if exe.starts_with("/tmp/.mount_")
            && let Ok(envb) = std::fs::read(format!("{proc}/environ"))
        {
            for kv in envb.split(|b| *b == 0) {
                if let Some(v) = kv.strip_prefix(b"APPIMAGE=") {
                    let p = String::from_utf8_lossy(v).into_owned();
                    return Some(format!("appimage:{}", &sha256_hex(p.as_bytes())[..12]));
                }
            }
        }
        let base = exe.rsplit('/').next().unwrap_or("");
        if INTERPRETERS.iter().any(|i| base.starts_with(i))
            && let Ok(cmd) = std::fs::read(format!("{proc}/cmdline"))
        {
            // First absolute-path argument that is a file (the script).
            for arg in cmd.split(|b| *b == 0).skip(1).take(4) {
                let a = String::from_utf8_lossy(arg);
                if a.starts_with('/')
                    && let Some(id) = self.lookup_path(store, &a)
                {
                    return Some(id);
                }
            }
        }
        self.lookup_path(store, &exe)
    }
}

fn list_pids() -> HashSet<u32> {
    let mut v = HashSet::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            if let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) {
                v.insert(pid);
            }
        }
    }
    v
}

pub fn start(env: Env, interval_secs: u64) {
    std::thread::Builder::new()
        .name("slens-tracker".into())
        .spawn(move || {
            let mut store = match Store::open_rw(&env) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("slens tracker: cannot open db: {e:#}");
                    return;
                }
            };
            let interval = Duration::from_secs(interval_secs.clamp(1, 60));
            let mut res = Resolver::new();
            let mut prev: HashSet<u32> = HashSet::new();
            let mut running: HashMap<u32, String> = HashMap::new();
            let mut pending: HashMap<String, i64> = HashMap::new();
            let mut last_flush = Instant::now();
            loop {
                if res.loaded.elapsed() > Duration::from_secs(600) {
                    res.reload(&store);
                }
                let cur = list_pids();
                let t = now();
                for pid in cur.difference(&prev) {
                    if let Some(id) = res.resolve(&store, *pid) {
                        pending.insert(id.clone(), t);
                        running.insert(*pid, id);
                    }
                }
                running.retain(|pid, _| cur.contains(pid));
                prev = cur;
                if last_flush.elapsed() >= Duration::from_secs(30) {
                    // Apps still running count as used now.
                    for id in running.values() {
                        pending.insert(id.clone(), t);
                    }
                    if !pending.is_empty() {
                        let rows: Vec<(String, i64)> = pending.drain().collect();
                        if let Err(e) = store.record_usage(&rows) {
                            eprintln!("slens tracker: write failed: {e:#}");
                        }
                    }
                    last_flush = Instant::now();
                }
                std::thread::sleep(interval);
            }
        })
        .ok();
}
