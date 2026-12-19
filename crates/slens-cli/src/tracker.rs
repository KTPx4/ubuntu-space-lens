//! Last-used tracker: polls `/proc` every few seconds, only looks at NEW pids
//! (cost ~0 when idle), maps the executable to an app via the `exe_index`
//! table (resolver shared with the RAM view: `slens_core::ram::resolve`), and
//! writes `usage` in batches at most every 30 s.

use slens_core::env::Env;
use slens_core::ram::resolve::Resolver;
use slens_core::store::Store;
use slens_core::util::now;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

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
                if res.needs_reload(Duration::from_secs(600)) {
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
