//! RAM view: live memory totals, apps, processes and systemd units.
//!
//! Stateless API (D-55): nothing is stored and nothing samples in the
//! background. Each call reads `/proc/meminfo`, `/proc/pressure/memory` and,
//! for the lists, one `/proc/<pid>/stat` per process. `exe`, `cgroup` and the
//! app mapping are read only for NEW `(pid, starttime)` pairs and kept in a
//! small in-process cache (the tracker's "new pids only" trick). `smaps` is
//! never read here.

pub mod http;
pub mod procfs;
pub mod resolve;
mod service;
pub mod stop;

use crate::env::Env;
use crate::protected::{process_reason, unit_reason};
use crate::sanitize::{clean_path, clean_text};
use crate::util::now;
use procfs::{Manager, Stat};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use utoipa::{IntoParams, ToSchema};

/// Rows per list unless `limit` says otherwise; the rest is one "other" bucket.
pub const DEFAULT_LIMIT: usize = 100;
pub const MAX_LIMIT: usize = 500;
/// A group counts as active in an interval when it used at least this much CPU.
const ACTIVE_CPU_PERCENT: f64 = 0.5;
/// Suggest stopping an app only when it is this big and idle this long.
pub const SUGGEST_MIN_BYTES: u64 = 300 * 1024 * 1024;
pub const SUGGEST_MIN_IDLE_SECS: i64 = 600;

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema, Default)]
pub struct MemPressure {
    /// Share of time (percent) in which at least one task waited for memory.
    pub some_avg10: f64,
    pub some_avg60: f64,
    pub some_avg300: f64,
    /// Share of time in which all non-idle tasks waited for memory.
    pub full_avg10: f64,
    pub full_avg60: f64,
    pub full_avg300: f64,
    /// `none` (< 0.5 % some avg10), `low` (< 5 %), `medium` (< 20 %), `high`.
    pub level: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema, Default)]
pub struct MemTotals {
    pub total_bytes: u64,
    pub available_bytes: u64,
    /// `total_bytes - available_bytes`: memory the kernel cannot hand out quickly.
    /// Never a sum of process RSS.
    pub used_bytes: u64,
    pub used_percent: f64,
    pub free_bytes: u64,
    /// Page cache + buffers (mostly reclaimable).
    pub cached_bytes: u64,
    pub shmem_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    /// `null` when the kernel has no PSI (`/proc/pressure/memory`).
    pub pressure: Option<MemPressure>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GroupKind {
    /// An installed app (same mapping as the last-used tracker).
    App,
    /// A systemd unit (instance suffix dropped).
    Unit,
    /// Same process name, nothing else known.
    Process,
}

/// How a stop plan for a group would stop it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StopVia {
    /// `systemctl --user stop` of the group's own units.
    Unit,
    /// `flatpak kill <app id>`.
    Flatpak,
    /// SIGTERM to each process (pidfd, bound to pid + start time + exe).
    Signal,
}

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct RamProcess {
    pub pid: u32,
    /// Start time after boot in clock ticks; `pid` + `starttime` name one process.
    pub starttime: u64,
    /// Executable file name or kernel `comm`. Untrusted text.
    pub name: String,
    pub exe: Option<String>,
    pub uid: u32,
    /// Resident memory (approx: shared pages count in every process that maps them).
    pub rss_bytes: u64,
    /// CPU since the previous sample (percent of one core); `null` on the first sample.
    pub cpu_percent: Option<f64>,
    /// Group id (see `RamGroup.id`).
    pub group: String,
    pub unit: Option<String>,
    pub manager: Option<Manager>,
    pub protected: bool,
    pub protected_reason: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct RamGroup {
    /// `app:<app id>`, `unit:<unit family>` or `proc:<name>`. Stable across samples.
    pub id: String,
    pub kind: GroupKind,
    /// Display name. Untrusted text.
    pub name: String,
    pub app_id: Option<String>,
    /// Sum of member RSS (approx, see `RamProcess.rss_bytes`).
    pub rss_bytes: u64,
    pub processes: usize,
    pub cpu_percent: Option<f64>,
    /// Raw systemd unit names the members run in.
    pub units: Vec<String>,
    /// `null` when the group cannot be stopped (protected).
    pub stop_via: Option<StopVia>,
    pub protected: bool,
    pub protected_reason: Option<String>,
    /// Seconds without CPU use while this process was being sampled (`null` until known).
    pub idle_seconds: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct RamUnit {
    /// Raw unit name (systemd escaping kept), e.g. `app-gnome-google\x2dchrome-219199.scope`.
    pub name: String,
    /// Readable label, e.g. `google-chrome`.
    pub label: String,
    pub manager: Manager,
    /// cgroup `memory.current` (includes page cache charged to the unit).
    pub memory_bytes: u64,
    pub processes: usize,
    pub protected: bool,
    pub protected_reason: Option<String>,
}

/// Everything after the first `limit` rows of a list.
#[derive(Serialize, Deserialize, Clone, Debug, ToSchema, Default)]
pub struct RamRest {
    pub count: usize,
    pub bytes: u64,
}

/// "This app is big and idle": stopping it would give back about `rss_bytes`.
#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct RamSuggestion {
    pub group: String,
    pub name: String,
    pub rss_bytes: u64,
    pub idle_seconds: i64,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema, Default)]
pub struct RamCounts {
    pub processes: usize,
    pub kernel_threads: usize,
    pub groups: usize,
    pub units: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct RamSample {
    #[serde(with = "crate::model::ts")]
    #[schema(value_type = String, format = DateTime)]
    pub as_of: i64,
    pub totals: MemTotals,
    pub counts: RamCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<RamGroup>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups_other: Option<RamRest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processes: Option<Vec<RamProcess>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processes_other: Option<RamRest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<Vec<RamUnit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units_other: Option<RamRest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<RamSuggestion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Wall time spent building this sample, ms.
    pub sample_ms: f64,
}

#[derive(Deserialize, Serialize, IntoParams, ToSchema, Default, Clone, Debug)]
#[into_params(parameter_in = Query)]
pub struct RamQuery {
    /// `totals`, `groups` (default), `processes`, `units` or `all`.
    pub view: Option<String>,
    /// Rows per list (default 100, max 500); the rest is summed in `*_other`.
    pub limit: Option<usize>,
    /// Only processes of this group (`view=processes`).
    pub group: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Totals,
    Groups,
    Processes,
    Units,
    All,
}

impl View {
    pub fn parse(s: Option<&str>) -> Option<View> {
        Some(match s.unwrap_or("groups") {
            "totals" => View::Totals,
            "groups" | "apps" => View::Groups,
            "processes" | "ps" => View::Processes,
            "units" | "services" => View::Units,
            "all" => View::All,
            _ => return None,
        })
    }
}

/// What the cache remembers about one `(pid, starttime)`.
struct Known {
    starttime: u64,
    uid: u32,
    exe: Option<String>,
    name: String,
    cgroup: String,
    unit: Option<(Manager, String)>,
    /// Identity rules decided once per process ([`static_reason`]).
    reason: Option<String>,
    /// The reason also protects the ancestors (not for "runs in a protected unit").
    seed: bool,
    app: Option<String>,
    ticks: u64,
    sampled: Instant,
    first_seen: i64,
    active_at: i64,
}

#[derive(Default)]
struct Cache {
    procs: HashMap<u32, Known>,
    /// Kernel threads (about half of all pids) and when they were last
    /// checked; their `stat` is re-read only every [`KTHREAD_RECHECK`].
    kthreads: HashMap<u32, Instant>,
    resolver: resolve::Resolver,
}

/// A pid seen as a kernel thread is not re-read for this long. A user process
/// that reuses such a pid shows up at most this late (it is never stopped
/// unseen: stop plans only target processes in the snapshot).
const KTHREAD_RECHECK: Duration = Duration::from_secs(30);

fn caches() -> &'static Mutex<HashMap<PathBuf, Cache>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, Cache>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One process in a snapshot, with protection already decided.
#[derive(Debug, Clone)]
pub(crate) struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub starttime: u64,
    pub uid: u32,
    pub rss_bytes: u64,
    pub exe: Option<String>,
    pub name: String,
    pub cgroup: String,
    pub unit: Option<(Manager, String)>,
    pub app: Option<String>,
    pub app_name: Option<String>,
    pub cpu: Option<f64>,
    pub first_seen: i64,
    pub active_at: i64,
    /// Why this process must never be stopped (identity rules), if so.
    pub critical: Option<String>,
    /// `critical` also protects the ancestors.
    pub seed: bool,
    /// Belongs to another user.
    pub foreign: bool,
}

impl Proc {
    pub fn reason(&self) -> Option<String> {
        self.critical.clone().or_else(|| self.foreign.then(|| format!("belongs to another user (uid {})", self.uid)))
    }
}

pub(crate) struct Snapshot {
    pub procs: Vec<Proc>,
    pub kernel_threads: usize,
    pub uid: u32,
    pub at: i64,
}

pub(crate) struct Paths {
    pub proc: PathBuf,
    pub cgroup: PathBuf,
}

pub(crate) fn paths(env: &Env) -> Paths {
    Paths { proc: env.sys("/proc"), cgroup: env.sys("/sys/fs/cgroup") }
}

fn page_size() -> u64 {
    // SAFETY: sysconf has no preconditions.
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 { p as u64 } else { 4096 }
}

fn clk_tck() -> f64 {
    // SAFETY: sysconf has no preconditions.
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 { t as f64 } else { 100.0 }
}

pub(crate) fn my_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

fn read_into(path: &Path, buf: &mut String) -> bool {
    buf.clear();
    match std::fs::File::open(path) {
        Ok(mut f) => f.read_to_string(buf).is_ok(),
        Err(_) => false,
    }
}

/// Units that contain whole sessions; their processes are not protected just
/// because of the unit (the unit itself still cannot be stopped).
fn is_container_unit(u: &str) -> bool {
    u.starts_with("session-") || u == "init.scope" || u.starts_with("user@")
}

/// Identity rules that do not depend on other processes. The flag says
/// whether the ancestors are protected too: a stray child left in a protected
/// unit's cgroup (e.g. a helper an app forked before it moved to its own
/// scope) must not protect the app that spawned it.
fn static_reason(pid: u32, exe: Option<&str>, comm: &str, cgroup: &str, unit: Option<&(Manager, String)>) -> Option<(String, bool)> {
    if pid == 1 {
        return Some(("PID 1 (init)".into(), true));
    }
    let base = exe.and_then(|e| e.rsplit('/').next()).unwrap_or("");
    if let Some(r) = process_reason(base, comm) {
        return Some((r, true));
    }
    if cgroup.split('/').any(|c| c.starts_with("kirocrew")) || exe.is_some_and(|e| e.contains("/.kiro/") || e.contains("/kiro-cli")) {
        return Some(("part of the Kiro gateway (kirocrew / kiro-cli)".into(), true));
    }
    if let Some((_, u)) = unit
        && !is_container_unit(u)
        && let Some(r) = unit_reason(u, &[])
    {
        return Some((format!("runs in a protected unit: {r}"), false));
    }
    None
}

/// Real uid from `/proc/<pid>/status` (the directory owner is root for
/// non-dumpable processes of any user).
fn real_uid(dir: &Path) -> u32 {
    std::fs::read_to_string(dir.join("status"))
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("Uid:")).and_then(|v| v.split_ascii_whitespace().next()?.parse().ok()))
        .or_else(|| std::fs::metadata(dir).ok().map(|m| m.uid()))
        .unwrap_or(u32::MAX)
}

/// Read every process once. Uses and updates the per-root cache.
pub(crate) fn snapshot(env: &Env) -> Snapshot {
    let p = paths(env);
    let uid = my_uid();
    let at = now();
    let page = page_size();
    let tck = clk_tck();
    let mut guard = caches().lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.entry(p.proc.clone()).or_default();
    let mut store: Option<Option<crate::store::Store>> = None;
    let mut seen: HashSet<u32> = HashSet::new();
    let mut procs = Vec::new();
    let mut kernel_threads = 0usize;
    let mut buf = String::with_capacity(512);
    let mut path = String::with_capacity(64);
    let base = p.proc.to_string_lossy().into_owned();
    let mut stats: Vec<(u32, Stat)> = Vec::new();
    let instant = Instant::now();
    let mut kseen: HashSet<u32> = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(&p.proc) {
        for e in rd.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            if cache.kthreads.get(&pid).is_some_and(|t| instant.duration_since(*t) < KTHREAD_RECHECK) {
                kernel_threads += 1;
                kseen.insert(pid);
                continue;
            }
            path.clear();
            path.push_str(&base);
            path.push('/');
            path.push_str(&pid.to_string());
            path.push_str("/stat");
            if !read_into(Path::new(&path), &mut buf) {
                continue;
            }
            let Some(st) = procfs::parse_stat(&buf) else { continue };
            if st.is_kernel_thread(pid) {
                kernel_threads += 1;
                cache.kthreads.insert(pid, instant);
                kseen.insert(pid);
                continue;
            }
            cache.kthreads.remove(&pid);
            seen.insert(pid);
            stats.push((pid, st));
        }
    }
    cache.kthreads.retain(|pid, _| kseen.contains(pid));
    for (pid, st) in stats {
        let fresh = cache.procs.get(&pid).is_none_or(|k| k.starttime != st.starttime);
        if fresh {
            let dir = p.proc.join(pid.to_string());
            let puid = real_uid(&dir);
            let exe = resolve::read_exe(&dir);
            let cg_text = std::fs::read_to_string(dir.join("cgroup")).unwrap_or_default();
            let cgroup = procfs::cgroup_path(&cg_text).to_string();
            let store = store.get_or_insert_with(|| crate::store::Store::open_ro(env).ok().flatten());
            let app = match store {
                Some(s) => {
                    if cache.resolver.needs_reload(Duration::from_secs(600)) {
                        cache.resolver.reload(s);
                    }
                    cache.resolver.resolve_info(s, &resolve::ProcInfo { proc: &dir, cgroup: &cg_text, exe: exe.as_deref() })
                }
                None => None,
            };
            let base = exe.as_deref().and_then(|e| e.rsplit('/').next()).filter(|b| !b.is_empty());
            let name = clean_text(base.unwrap_or(&st.comm), 80);
            let unit = procfs::unit_of(&cgroup, uid).map(|(m, u)| (m, u.to_string()));
            let (reason, seed) = match static_reason(pid, exe.as_deref(), &st.comm, &cgroup, unit.as_ref()) {
                Some((r, s)) => (Some(r), s),
                None => (None, false),
            };
            cache.procs.insert(
                pid,
                Known {
                    starttime: st.starttime,
                    uid: puid,
                    exe: exe.map(|e| clean_path(&e)),
                    name,
                    cgroup,
                    unit,
                    reason,
                    seed,
                    app,
                    ticks: st.ticks,
                    sampled: instant,
                    first_seen: at,
                    active_at: at,
                },
            );
        }
        let Some(k) = cache.procs.get_mut(&pid) else { continue };
        let cpu = if fresh {
            None
        } else {
            let dt = instant.duration_since(k.sampled).as_secs_f64();
            (dt > 0.05).then(|| ((st.ticks.saturating_sub(k.ticks)) as f64 / tck / dt * 100.0 * 10.0).round() / 10.0)
        };
        if cpu.is_some_and(|c| c >= ACTIVE_CPU_PERCENT) {
            k.active_at = at;
        }
        if !fresh {
            k.ticks = st.ticks;
            k.sampled = instant;
        }
        let unit = k.unit.clone();
        let critical = k.reason.clone().or_else(|| {
            (unit.as_ref().is_some_and(|(_, u)| u.starts_with("session-")) && st.session == pid).then(|| "login session leader".into())
        });
        procs.push(Proc {
            pid,
            ppid: st.ppid,
            starttime: st.starttime,
            uid: k.uid,
            rss_bytes: st.rss_pages * page,
            exe: k.exe.clone(),
            name: k.name.clone(),
            cgroup: k.cgroup.clone(),
            unit,
            app: k.app.clone(),
            app_name: k.app.as_deref().and_then(|a| cache.resolver.name(a)).map(|n| clean_text(n, 80)),
            cpu,
            first_seen: k.first_seen,
            active_at: k.active_at,
            seed: k.seed,
            critical,
            foreign: k.uid != uid,
        });
    }
    cache.procs.retain(|pid, _| seen.contains(pid));
    drop(guard);
    protect_ancestors(&mut procs, std::process::id());
    Snapshot { procs, kernel_threads, uid, at }
}

/// Every ancestor of a critical process (and of this process) is critical too:
/// stopping it would take the protected child with it (GUI, terminal of a
/// Kiro CLI, the shell running this command).
fn protect_ancestors(procs: &mut [Proc], self_pid: u32) {
    let idx: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let mut seeds: Vec<(u32, String)> = procs
        .iter()
        .filter(|p| p.critical.is_some() && p.seed)
        .map(|p| (p.ppid, format!("parent of protected {} ({})", p.name, p.pid)))
        .collect();
    if let Some(&i) = idx.get(&self_pid) {
        procs[i].critical.get_or_insert_with(|| "SpaceLens itself".into());
        seeds.push((procs[i].ppid, "parent of SpaceLens".into()));
    }
    let mut done: HashSet<u32> = HashSet::new();
    for (mut pid, why) in seeds {
        let mut hops = 0;
        while pid > 1 && hops < 64 && done.insert(pid) {
            let Some(&i) = idx.get(&pid) else { break };
            procs[i].critical.get_or_insert_with(|| why.clone());
            pid = procs[i].ppid;
            hops += 1;
        }
    }
}

/// User app scopes (`app-*.scope` / `app-*.service`): one launched app each.
fn app_unit(unit: &Option<(Manager, String)>) -> Option<&str> {
    unit.as_ref().filter(|(m, u)| *m == Manager::User && u.starts_with("app-")).map(|(_, u)| u.as_str())
}

/// Group of a process: the app of its app scope's oldest process, else its
/// own app, else its unit family, else its name.
fn group_key(p: &Proc, scope_app: &HashMap<&str, (&str, Option<&str>)>) -> (String, GroupKind, String, Option<String>) {
    if let Some(u) = app_unit(&p.unit)
        && let Some((a, name)) = scope_app.get(u)
    {
        return (format!("app:{a}"), GroupKind::App, name.unwrap_or(a).to_string(), Some(a.to_string()));
    }
    if let Some(a) = &p.app {
        return (format!("app:{a}"), GroupKind::App, p.app_name.clone().unwrap_or_else(|| a.clone()), Some(a.clone()));
    }
    if let Some((_, u)) = &p.unit
        && !is_container_unit(u)
    {
        return (format!("unit:{}", procfs::unit_family(u)), GroupKind::Unit, clean_text(&procfs::unit_label(u), 80), None);
    }
    (format!("proc:{}", p.name), GroupKind::Process, p.name.clone(), None)
}

/// Build groups from a snapshot. Sorted by RSS, largest first.
pub(crate) fn groups(snap: &Snapshot) -> (Vec<RamGroup>, HashMap<String, Vec<usize>>) {
    let mut members: HashMap<String, Vec<usize>> = HashMap::new();
    let mut meta: HashMap<String, (GroupKind, String, Option<String>)> = HashMap::new();
    let mut unit_groups: HashMap<&str, BTreeSet<String>> = HashMap::new();
    // app scope -> (starttime, app, display name) of its oldest process
    let mut leaders: HashMap<&str, (u64, Option<&str>, Option<&str>)> = HashMap::new();
    for p in &snap.procs {
        if let Some(u) = app_unit(&p.unit) {
            let e = leaders.entry(u).or_insert((u64::MAX, None, None));
            if p.starttime < e.0 {
                *e = (p.starttime, p.app.as_deref(), p.app_name.as_deref());
            }
        }
    }
    let scope_app: HashMap<&str, (&str, Option<&str>)> = leaders.into_iter().filter_map(|(u, (_, a, n))| Some((u, (a?, n)))).collect();
    for (i, p) in snap.procs.iter().enumerate() {
        let (id, kind, name, app) = group_key(p, &scope_app);
        if let Some((_, u)) = &p.unit {
            unit_groups.entry(u.as_str()).or_default().insert(id.clone());
        }
        meta.entry(id.clone()).or_insert((kind, name, app));
        members.entry(id).or_default().push(i);
    }
    let mut out = Vec::with_capacity(members.len());
    for (id, idx) in &members {
        let Some((kind, name, app)) = meta.get(id) else { continue };
        let ps: Vec<&Proc> = idx.iter().map(|&i| &snap.procs[i]).collect();
        let reason = ps.iter().find_map(|p| p.reason());
        let units: BTreeSet<String> = ps.iter().filter_map(|p| p.unit.as_ref().map(|(_, u)| u.clone())).collect();
        let cpu: Option<f64> = ps.iter().map(|p| p.cpu).sum::<Option<f64>>().map(|c| (c * 10.0).round() / 10.0);
        let own_units = !units.is_empty()
            && ps.iter().all(|p| {
                p.unit
                    .as_ref()
                    .is_some_and(|(m, u)| *m == Manager::User && !is_container_unit(u) && crate::protected::is_valid_user_unit(u))
            })
            && units.iter().all(|u| unit_groups.get(u.as_str()).is_some_and(|g| g.len() == 1));
        let flatpak = app.as_deref().and_then(|a| a.strip_prefix("flatpak:")).is_some_and(|a| !a.contains('@'));
        let stop_via = match () {
            _ if reason.is_some() => None,
            _ if flatpak => Some(StopVia::Flatpak),
            _ if own_units => Some(StopVia::Unit),
            _ => Some(StopVia::Signal),
        };
        let observed = ps.iter().map(|p| p.first_seen).min().unwrap_or(snap.at);
        let active = ps.iter().map(|p| p.active_at).max().unwrap_or(snap.at);
        out.push(RamGroup {
            id: id.clone(),
            kind: *kind,
            name: name.clone(),
            app_id: app.clone(),
            rss_bytes: ps.iter().map(|p| p.rss_bytes).sum(),
            processes: ps.len(),
            cpu_percent: cpu,
            units: units.into_iter().collect(),
            stop_via,
            protected: reason.is_some(),
            protected_reason: reason,
            idle_seconds: (snap.at > observed).then_some(snap.at - active),
        });
    }
    out.sort_by(|a, b| b.rss_bytes.cmp(&a.rss_bytes).then_with(|| a.id.cmp(&b.id)));
    (out, members)
}

pub(crate) fn process_row(p: &Proc, group: &str) -> RamProcess {
    let reason = p.reason();
    RamProcess {
        pid: p.pid,
        starttime: p.starttime,
        name: p.name.clone(),
        exe: p.exe.clone(),
        uid: p.uid,
        rss_bytes: p.rss_bytes,
        cpu_percent: p.cpu,
        group: group.to_string(),
        unit: p.unit.as_ref().map(|(_, u)| u.clone()),
        manager: p.unit.as_ref().map(|(m, _)| *m),
        protected: reason.is_some(),
        protected_reason: reason,
    }
}

/// List units from the cgroup tree (no `systemctl` calls): `system.slice`
/// and the caller's own `user-<uid>.slice` (session scopes + user manager).
pub(crate) fn units(env: &Env, snap: &Snapshot) -> Vec<RamUnit> {
    let root = paths(env).cgroup;
    let uid = snap.uid;
    let mut found: Vec<(Manager, String, PathBuf)> = Vec::new();
    walk_units(&root.join("system.slice"), Manager::System, 2, &mut found);
    let user_slice = root.join(format!("user.slice/user-{uid}.slice"));
    if let Ok(rd) = std::fs::read_dir(&user_slice) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("session-") && n.ends_with(".scope") {
                found.push((Manager::System, n, e.path()));
            }
        }
    }
    walk_units(&user_slice.join(format!("user@{uid}.service")), Manager::User, 4, &mut found);
    // cgroup path -> (processes inside, first critical process inside), for every ancestor path.
    let mut inside: HashMap<&str, (usize, Option<usize>)> = HashMap::new();
    for (i, p) in snap.procs.iter().enumerate() {
        let cg = p.cgroup.as_str();
        let mut ends: Vec<usize> = cg.match_indices('/').map(|(j, _)| j).skip(1).collect();
        ends.push(cg.len());
        for j in ends {
            let e = inside.entry(&cg[..j]).or_insert((0, None));
            e.0 += 1;
            if e.1.is_none() && p.critical.is_some() {
                e.1 = Some(i);
            }
        }
    }
    let mut out = Vec::with_capacity(found.len());
    let mut buf = String::new();
    for (manager, name, dir) in found {
        let rel = format!("/{}", dir.strip_prefix(&root).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default());
        let memory_bytes = if read_into(&dir.join("memory.current"), &mut buf) { buf.trim().parse().unwrap_or(0) } else { 0 };
        let (count, crit) = inside.get(rel.as_str()).copied().unwrap_or((0, None));
        let reason = unit_reason(&name, &[]).or_else(|| {
            crit.map(|i| &snap.procs[i])
                .map(|p| format!("contains a protected process: {} ({})", p.name, p.critical.as_deref().unwrap_or("")))
        });
        out.push(RamUnit {
            label: clean_text(&procfs::unit_label(&name), 80),
            name: clean_path(&name),
            manager,
            memory_bytes,
            processes: count,
            protected: reason.is_some(),
            protected_reason: reason,
        });
    }
    out.sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes).then_with(|| a.name.cmp(&b.name)));
    out
}

fn walk_units(dir: &Path, manager: Manager, depth: usize, out: &mut Vec<(Manager, String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let n = e.file_name().to_string_lossy().into_owned();
        if n.ends_with(".service") || n.ends_with(".scope") {
            out.push((manager, n, e.path()));
        } else if n.ends_with(".slice") && depth > 1 {
            walk_units(&e.path(), manager, depth - 1, out);
        }
    }
}

pub fn totals(env: &Env) -> MemTotals {
    let mi = procfs::parse_meminfo(&std::fs::read_to_string(env.sys("/proc/meminfo")).unwrap_or_default());
    let used = mi.total.saturating_sub(mi.available);
    let pressure = std::fs::read_to_string(env.sys("/proc/pressure/memory")).ok().and_then(|t| procfs::parse_psi(&t)).map(|p| {
        let level = match p.some[0] {
            x if x < 0.5 => "none",
            x if x < 5.0 => "low",
            x if x < 20.0 => "medium",
            _ => "high",
        };
        MemPressure {
            some_avg10: p.some[0],
            some_avg60: p.some[1],
            some_avg300: p.some[2],
            full_avg10: p.full[0],
            full_avg60: p.full[1],
            full_avg300: p.full[2],
            level: level.into(),
        }
    });
    MemTotals {
        total_bytes: mi.total,
        available_bytes: mi.available,
        used_bytes: used,
        used_percent: if mi.total > 0 { (used as f64 / mi.total as f64 * 1000.0).round() / 10.0 } else { 0.0 },
        free_bytes: mi.free,
        cached_bytes: mi.cached + mi.buffers,
        shmem_bytes: mi.shmem,
        swap_total_bytes: mi.swap_total,
        swap_used_bytes: mi.swap_total.saturating_sub(mi.swap_free),
        pressure,
    }
}

fn top<T>(mut v: Vec<T>, limit: usize, bytes: impl Fn(&T) -> u64) -> (Vec<T>, Option<RamRest>) {
    if v.len() <= limit {
        return (v, None);
    }
    let rest = v.split_off(limit);
    let r = RamRest { count: rest.len(), bytes: rest.iter().map(bytes).sum() };
    (v, Some(r))
}

fn suggestions(groups: &[RamGroup]) -> Vec<RamSuggestion> {
    groups
        .iter()
        .filter(|g| g.stop_via.is_some() && g.rss_bytes >= SUGGEST_MIN_BYTES)
        .filter_map(|g| {
            let idle = g.idle_seconds.filter(|s| *s >= SUGGEST_MIN_IDLE_SECS)?;
            Some(RamSuggestion {
                group: g.id.clone(),
                name: g.name.clone(),
                rss_bytes: g.rss_bytes,
                idle_seconds: idle,
                text: format!(
                    "{} uses about {} and has used no CPU for {} min. Stopping it gives back about that much RAM (approx).",
                    g.name,
                    crate::util::human_bytes(g.rss_bytes),
                    idle / 60
                ),
            })
        })
        .take(5)
        .collect()
}

/// One live sample. `group` filters `processes`.
pub fn sample(env: &Env, view: View, limit: usize, group: Option<&str>) -> RamSample {
    let t0 = Instant::now();
    let limit = limit.clamp(1, MAX_LIMIT);
    let mut s = RamSample {
        as_of: now(),
        totals: totals(env),
        counts: RamCounts::default(),
        groups: None,
        groups_other: None,
        processes: None,
        processes_other: None,
        units: None,
        units_other: None,
        suggestions: Vec::new(),
        notes: Vec::new(),
        sample_ms: 0.0,
    };
    if view != View::Totals {
        let snap = snapshot(env);
        let (gs, members) = groups(&snap);
        s.counts = RamCounts { processes: snap.procs.len(), kernel_threads: snap.kernel_threads, groups: gs.len(), units: 0 };
        s.notes.push(
            "rss_bytes is approximate: shared pages count in every process that maps them, so sums over-count. totals.used_bytes is the real total."
                .into(),
        );
        if matches!(view, View::Groups | View::All) {
            s.suggestions = suggestions(&gs);
        }
        if matches!(view, View::Processes | View::All) {
            let mut rows: Vec<RamProcess> = Vec::new();
            for (gid, idx) in &members {
                if group.is_some_and(|g| g != gid) {
                    continue;
                }
                rows.extend(idx.iter().map(|&i| process_row(&snap.procs[i], gid)));
            }
            rows.sort_by(|a, b| b.rss_bytes.cmp(&a.rss_bytes).then_with(|| a.pid.cmp(&b.pid)));
            let (r, o) = top(rows, limit, |p| p.rss_bytes);
            s.processes = Some(r);
            s.processes_other = o;
        }
        if matches!(view, View::Units | View::All) {
            let us = units(env, &snap);
            s.counts.units = us.len();
            s.notes.push("Unit memory is the cgroup's memory.current and includes page cache charged to it.".into());
            let (r, o) = top(us, limit, |u| u.memory_bytes);
            s.units = Some(r);
            s.units_other = o;
        }
        if matches!(view, View::Groups | View::All) {
            let (r, o) = top(gs, limit, |g| g.rss_bytes);
            s.groups = Some(r);
            s.groups_other = o;
        }
    }
    s.sample_ms = (t0.elapsed().as_secs_f64() * 1e5).round() / 100.0;
    s
}

#[cfg(test)]
mod tests;
