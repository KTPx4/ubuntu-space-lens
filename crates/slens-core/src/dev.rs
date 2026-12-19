//! Dev projects: find dependency and build folders of developer projects
//! (`node_modules`, `target`, `.venv`, `build`, ...), size them, keep them in
//! the `dev_projects` / `dev_artifacts` tables (schema v2), and delete them
//! only through a plan step (`delete_dev_artifacts`) with its own guard.
//!
//! Safety (docs/DECISIONS.md D-45..D-54): a folder is an artifact only when its
//! NAME is on the allow-list AND its parent holds the matching MARKER file.
//! Symlinks are never followed or deleted, hidden dirs are not entered, git
//! tracked folders, folders owned by another user and folders in use are never
//! deleted, and every rule is checked again right before deletion.

use crate::config::Config;
use crate::env::Env;
use crate::model::{Confidence, Meta, PathItem, Plan, PlanKind, PlanStep, Progress, Risk, StepAction, UNTRUSTED_NOTICE, ts_opt};
use crate::planner::{self, PlanError};
use crate::sanitize::{clean_path, clean_text};
use crate::scan::ScanReport;
use crate::store::Store;
use crate::util::{InodeSet, du, now, sha256_hex};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use utoipa::ToSchema;

/// A project counts as recently modified (not selected by default) for this long.
pub const RECENT_SECS: i64 = 24 * 3600;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DevKind {
    /// Installed packages (`node_modules`, `vendor`).
    Dependencies,
    /// Build output (`target`, `build`, `dist`, `.next`, `obj`, ...).
    Build,
    /// Tool caches (`.gradle`, `.angular`, `__pycache__`, `.pytest_cache`, ...).
    Cache,
    /// Python virtual environments (`.venv`, `venv`, `.tox`).
    Env,
}

/// One dependency/build folder of a project.
#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct DevArtifact {
    /// `da_` + 12 hex of sha256(path); stable across scans.
    pub id: String,
    pub project_id: String,
    /// Folder name (`node_modules`, `target`, `__pycache__`, ...).
    pub name: String,
    /// The folder, or `<project>/**/__pycache__` for the per-project aggregate.
    pub path: String,
    /// Number of folders this artifact covers (more than 1 only for `__pycache__`).
    pub path_count: usize,
    /// Every folder that is deleted. Only filled for a single project (`GET /v1/dev/projects/{id}`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathItem>,
    pub kind: DevKind,
    /// Stack whose marker matched: `node`, `angular`, `nextjs`, `nuxt`, `rust`, `maven`, `gradle`, `python`, `dotnet`, `php`, `flutter`, `cpp`.
    pub stack: String,
    pub bytes: u64,
    pub files: u64,
    #[serde(with = "ts_opt", default)]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub newest_mtime: Option<i64>,
    /// `high`: allow-listed name next to its marker (or `CACHEDIR.TAG` inside).
    /// `medium`: generic names (`build`, `dist`, `bin`, `vendor`, `cmake-build-*`); never selected by default.
    pub confidence: Confidence,
    /// Why it counts as an artifact. Untrusted text (contains paths).
    pub reason: String,
    /// Command that recreates it.
    pub regen: String,
    /// false = SpaceLens never deletes it (see `blocked`).
    pub deletable: bool,
    /// Why not deletable: `tracked` (git tracks files inside), `owner` (owned by another user, e.g. root
    /// from a Docker build), `git_error` (git status cannot be checked), `in_use` (a process runs inside it).
    pub blocked: Option<String>,
    pub blocked_detail: Option<String>,
    /// In a new plan unless the caller chooses: deletable, high confidence and the project is not active.
    pub default_selected: bool,
}

/// A folder with at least one marker file and at least one artifact.
#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct DevProject {
    /// `dp_` + 12 hex of sha256(path).
    pub id: String,
    /// Folder name. Untrusted text.
    pub name: String,
    pub path: String,
    /// Stack ids, main one first: `angular`, `nextjs`, `nuxt`, `spring-boot`, `android`, `flutter`, `dart`,
    /// `rust`, `maven`, `gradle`, `dotnet`, `php`, `python`, `cpp`, `node`.
    pub types: Vec<String>,
    /// `types[0]`.
    pub project_type: String,
    /// Marker files found (`package.json`, `Cargo.toml`, ...).
    pub markers: Vec<String>,
    /// Sum of all artifacts.
    pub total_bytes: u64,
    /// Sum of the artifacts selected by default.
    pub default_bytes: u64,
    /// Newest mtime of the project folder, its top-level entries, `.git/index` and its artifacts.
    #[serde(with = "ts_opt", default)]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub last_modified: Option<i64>,
    /// Modified in the last 24 h.
    pub recent: bool,
    /// Processes whose working directory is inside (`<pid> <name>`).
    pub in_use_by: Vec<String>,
    /// `recent` or in use: nothing is selected by default.
    pub active: bool,
    /// Root of the git repository that contains it.
    pub git_root: Option<String>,
    pub artifacts: Vec<DevArtifact>,
}

/// `POST /v1/plans` with `kind: "dev_clean"`.
#[derive(Deserialize, Serialize, Clone, Debug, Default, ToSchema)]
pub struct DevCleanRequest {
    /// Exact artifact ids (`da_…`) to delete; may include medium-confidence ones.
    #[serde(default)]
    pub artifact_ids: Option<Vec<String>>,
    /// Project ids (`dp_…`) or paths: their artifacts with `default_selected: true`.
    #[serde(default)]
    pub project_ids: Option<Vec<String>>,
}

// ---------------------------------------------------------------- rules

#[derive(Default, Clone, Copy, Debug)]
struct Markers {
    node: bool,
    angular: bool,
    next: bool,
    nuxt: bool,
    cargo: bool,
    maven: bool,
    gradle: bool,
    python: bool,
    dotnet_proj: bool,
    dotnet_sln: bool,
    composer: bool,
    gomod: bool,
    pubspec: bool,
    cmake: bool,
    /// A JavaScript lockfile (proof that `node_modules` was installed by a package manager here).
    lock: bool,
}

/// Files that mark a packaged app (Electron/Chromium bundle, JetBrains IDE): its `node_modules`,
/// `dist` or `bin` are the app itself, so nothing inside is ever walked.
const APP_SENTINELS: [&str; 6] = ["chrome-sandbox", "resources.pak", "icudtl.dat", "app.asar", "node_modules.asar", "product-info.json"];
const JS_LOCKS: [&str; 6] = ["package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml", "bun.lockb", "bun.lock"];
/// Package-manager state inside `node_modules` (npm 7+, pnpm, yarn 1, yarn 2+).
const NM_STATE: [&str; 4] = [".package-lock.json", ".modules.yaml", ".yarn-integrity", ".yarn-state.yml"];

impl Markers {
    /// Record a file name; returns true if it is a marker.
    fn add(&mut self, n: &str) -> bool {
        if JS_LOCKS.contains(&n) {
            self.lock = true;
            return false;
        }
        match n {
            "package.json" => self.node = true,
            "angular.json" => self.angular = true,
            "Cargo.toml" => self.cargo = true,
            "pom.xml" => self.maven = true,
            "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts" => self.gradle = true,
            "pyproject.toml" | "setup.py" | "setup.cfg" | "Pipfile" => self.python = true,
            "composer.json" => self.composer = true,
            "go.mod" => self.gomod = true,
            "pubspec.yaml" => self.pubspec = true,
            "CMakeLists.txt" => self.cmake = true,
            _ if n.starts_with("next.config.") => self.next = true,
            _ if n.starts_with("nuxt.config.") => self.nuxt = true,
            _ if n.starts_with("requirements") && n.ends_with(".txt") => self.python = true,
            _ if n.ends_with(".csproj") || n.ends_with(".fsproj") || n.ends_with(".vbproj") => self.dotnet_proj = true,
            _ if n.ends_with(".sln") => self.dotnet_sln = true,
            _ => return false,
        }
        true
    }

    fn any(&self) -> bool {
        self.node
            || self.cargo
            || self.maven
            || self.gradle
            || self.python
            || self.dotnet_proj
            || self.dotnet_sln
            || self.composer
            || self.pubspec
            || self.cmake
    }

    fn of_dir(dir: &Path) -> Markers {
        let mut m = Markers::default();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                if e.file_type().is_ok_and(|t| !t.is_dir())
                    && let Some(n) = e.file_name().to_str()
                {
                    m.add(n);
                }
            }
        }
        m
    }
}

#[derive(Clone, Copy, Debug)]
struct Rule {
    kind: DevKind,
    stack: &'static str,
    confidence: Confidence,
    regen: &'static str,
    /// Must contain `pyvenv.cfg`.
    venv: bool,
}

/// Is a folder called `name` an artifact of a project with markers `m`? The allow-list.
fn classify(name: &str, m: &Markers) -> Option<Rule> {
    use Confidence::{High, Medium};
    use DevKind::*;
    let r = |kind, stack, confidence, regen| Some(Rule { kind, stack, confidence, regen, venv: false });
    match name {
        "node_modules" if m.node => r(Dependencies, "node", High, "npm install (or pnpm / yarn install)"),
        ".angular" if m.node => r(Cache, "angular", High, "ng build (recreated by the Angular CLI)"),
        ".next" if m.node => r(Build, "nextjs", High, "next build (or next dev)"),
        ".nuxt" if m.node => r(Build, "nuxt", High, "nuxt build (or nuxt dev)"),
        ".svelte-kit" if m.node => r(Build, "node", High, "vite build (or vite dev)"),
        ".turbo" | ".parcel-cache" if m.node => r(Cache, "node", High, "recreated by the next build"),
        "target" if m.cargo => r(Build, "rust", High, "cargo build"),
        "target" if m.maven => r(Build, "maven", High, "mvn package"),
        "build" if m.gradle => r(Build, "gradle", High, "gradle build"),
        ".gradle" if m.gradle => r(Cache, "gradle", High, "gradle build"),
        "build" if m.pubspec => r(Build, "flutter", High, "flutter build"),
        ".dart_tool" if m.pubspec => r(Cache, "flutter", High, "flutter pub get (or dart pub get)"),
        ".venv" | "venv" if m.python => Some(Rule {
            kind: Env,
            stack: "python",
            confidence: High,
            regen: "python3 -m venv <dir> && pip install -r requirements.txt (or uv sync / poetry install)",
            venv: true,
        }),
        ".tox" if m.python => r(Env, "python", High, "tox"),
        ".pytest_cache" | ".mypy_cache" | ".ruff_cache" if m.python => r(Cache, "python", High, "recreated on the next run"),
        "obj" if m.dotnet_proj => r(Build, "dotnet", High, "dotnet build"),
        "bin" if m.dotnet_proj => r(Build, "dotnet", Medium, "dotnet build"),
        "vendor" if m.composer && !m.gomod => r(Dependencies, "php", Medium, "composer install"),
        "build" | "dist" if m.node => r(Build, "node", Medium, "npm run build"),
        "build" if m.cmake => r(Build, "cpp", Medium, "cmake -B build && cmake --build build"),
        n if m.cmake && n.starts_with("cmake-build-") => r(Build, "cpp", Medium, "rebuild in the IDE"),
        _ => None,
    }
}

/// Confidence of a matched folder: `node_modules` without a lockfile or package-manager state
/// (e.g. a copied or vendored app) drops to medium; a medium folder with `CACHEDIR.TAG` is high.
fn confidence_of(rule: &Rule, name: &str, m: &Markers, path: &Path) -> (Confidence, &'static str) {
    if name == "node_modules" && !m.lock && !NM_STATE.iter().any(|f| path.join(f).exists()) {
        return (Confidence::Medium, " (no lockfile, medium confidence)");
    }
    if rule.confidence == Confidence::Medium {
        if path.join("CACHEDIR.TAG").is_file() {
            return (Confidence::High, " (CACHEDIR.TAG inside)");
        }
        return (Confidence::Medium, " (generic name, medium confidence)");
    }
    (rule.confidence, "")
}

const PYCACHE: &str = "__pycache__";
const PYCACHE_RULE: Rule =
    Rule { kind: DevKind::Cache, stack: "python", confidence: Confidence::High, regen: "recreated by Python", venv: false };
/// Never entered (huge and never a project).
const NEVER_DESCEND: [&str; 3] = ["node_modules", PYCACHE, "site-packages"];
/// Top-level entries of $HOME that are not walked.
const HOME_SKIP: [&str; 1] = ["snap"];
/// Main type first.
const TYPE_ORDER: [&str; 15] = [
    "angular",
    "nextjs",
    "nuxt",
    "spring-boot",
    "android",
    "flutter",
    "dart",
    "rust",
    "maven",
    "gradle",
    "dotnet",
    "php",
    "python",
    "cpp",
    "node",
];

fn stack_label(st: &str) -> &'static str {
    match st {
        "node" => "package.json",
        "angular" => "package.json (Angular)",
        "nextjs" => "package.json (Next.js)",
        "nuxt" => "package.json (Nuxt)",
        "rust" => "Cargo.toml",
        "maven" => "pom.xml",
        "gradle" => "build.gradle / settings.gradle",
        "python" => "a Python project file",
        "dotnet" => "a .NET project file",
        "php" => "composer.json",
        "flutter" => "pubspec.yaml",
        "cpp" => "CMakeLists.txt",
        _ => "a project file",
    }
}

// ---------------------------------------------------------------- roots

/// Resolved dev roots and exclusions (all canonical, all inside $HOME).
#[derive(Debug, Clone)]
pub struct Roots {
    pub home: PathBuf,
    pub roots: Vec<PathBuf>,
    /// Configured roots that were ignored, with the reason.
    pub skipped: Vec<String>,
    pub exclude_names: HashSet<String>,
    pub exclude_paths: Vec<PathBuf>,
}

fn expand(home: &Path, s: &str) -> Option<PathBuf> {
    let s = s.trim();
    let p = if s == "~" {
        home.to_path_buf()
    } else if let Some(rest) = s.strip_prefix("~/") {
        home.join(rest)
    } else if s.starts_with('/') {
        PathBuf::from(s)
    } else {
        return None;
    };
    p.components().all(|c| !matches!(c, Component::ParentDir | Component::CurDir)).then_some(p)
}

pub fn resolve_roots(env: &Env, cfg: &Config) -> Roots {
    let home = std::fs::canonicalize(&env.home).unwrap_or_else(|_| env.home.clone());
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut skipped = Vec::new();
    for r in &cfg.dev_roots {
        let Some(p) = expand(&env.home, r) else {
            skipped.push(format!("{r}: not an absolute or ~ path"));
            continue;
        };
        match std::fs::canonicalize(&p) {
            Ok(c) if !c.is_dir() => skipped.push(format!("{r}: not a directory")),
            Ok(c) if !c.starts_with(&home) => skipped.push(format!("{r}: outside the home folder")),
            Ok(c) => roots.push(c),
            Err(_) => skipped.push(format!("{r}: does not exist")),
        }
    }
    roots.sort();
    roots.dedup();
    let mut kept: Vec<PathBuf> = Vec::new();
    for r in roots {
        if !kept.iter().any(|k| r.starts_with(k)) {
            kept.push(r);
        }
    }
    let mut exclude_names = HashSet::new();
    let mut exclude_paths = Vec::new();
    for e in &cfg.dev_exclude {
        if e.contains('/') || e.starts_with('~') {
            if let Some(p) = expand(&env.home, e) {
                exclude_paths.push(std::fs::canonicalize(&p).unwrap_or(p));
            }
        } else if !e.trim().is_empty() {
            exclude_names.insert(e.trim().to_string());
        }
    }
    Roots { home, roots: kept, skipped, exclude_names, exclude_paths }
}

/// Mount points from `/proc/self/mounts` (bind mounts included).
fn mount_points() -> Vec<PathBuf> {
    let text = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .map(|m| PathBuf::from(m.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")))
        .filter(|p| p != Path::new("/"))
        .collect()
}

/// Mount points below the roots that are another filesystem (different `st_dev` than their root).
/// Bind mounts of the same filesystem (e.g. `~/Documents` bound from the same disk) are walked.
fn foreign_mounts(roots: &[PathBuf]) -> HashSet<PathBuf> {
    let dev = |p: &Path| std::fs::metadata(p).ok().map(|m| m.dev());
    mount_points()
        .into_iter()
        .filter(|mp| match roots.iter().find(|r| mp.starts_with(r) && mp != *r) {
            Some(r) => dev(mp).is_none() || dev(mp) != dev(r),
            None => false,
        })
        .collect()
}

/// `git -C <repo>` with the caller's GIT_* overrides removed and no optional locks.
fn git(repo: &Path) -> std::process::Command {
    let mut c = std::process::Command::new("git");
    c.arg("-C").arg(repo).args(["-c", "core.fsmonitor=false"]);
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_COMMON_DIR"] {
        c.env_remove(v);
    }
    c.env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C");
    c
}

/// Which of `rels` (relative to `repo`) are ignored by `.gitignore` & co.
fn git_ignored(repo: &Path, rels: &[String]) -> Result<HashSet<String>> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = git(repo)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("git is not available")?;
    let mut stdin = child.stdin.take().context("git stdin")?;
    let input: Vec<u8> = rels.iter().flat_map(|r| r.bytes().chain([0u8])).collect();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let o = child.wait_with_output()?;
    let _ = writer.join();
    // Exit 1 = nothing ignored; anything else but 0 is an error.
    if !matches!(o.status.code(), Some(0) | Some(1)) {
        bail!("git check-ignore failed: {}", clean_text(String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or(""), 200));
    }
    Ok(String::from_utf8_lossy(&o.stdout).split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect())
}

const NO_GIT: &str = "not in a git repository, so a generic name cannot be told apart from source";
const NOT_IGNORED: &str = "not ignored by .gitignore, so it may be source";

/// Settings checks for the dev keys (called from `Config::validate`).
pub fn validate_config(cfg: &Config) -> Result<(), String> {
    if cfg.dev_roots.len() > 32 {
        return Err("dev_roots: at most 32 entries".into());
    }
    for r in &cfg.dev_roots {
        if r.len() > 512 || expand(Path::new("/h"), r).is_none() {
            return Err(format!("dev_roots: '{}' must be an absolute path or start with ~ (no '..')", clean_text(r, 80)));
        }
    }
    if cfg.dev_exclude.len() > 200 || cfg.dev_exclude.iter().any(|e| e.trim().is_empty() || e.len() > 512) {
        return Err("dev_exclude: at most 200 entries, each 1..512 chars".into());
    }
    if !(1..=12).contains(&cfg.dev_max_depth) {
        return Err("dev_max_depth must be 1..12".into());
    }
    if cfg.dev_refresh_hours > 24 * 365 {
        return Err("dev_refresh_hours must be 0..8760".into());
    }
    Ok(())
}

// ---------------------------------------------------------------- walker

struct Hit {
    project: PathBuf,
    path: PathBuf,
    name: String,
    rule: Rule,
    confidence: Confidence,
    note: &'static str,
}

#[derive(Default, Clone)]
struct Seed {
    markers: Markers,
    marker_names: Vec<String>,
}

struct Walk<'a> {
    roots: &'a Roots,
    max_depth: usize,
    mounts: HashSet<PathBuf>,
    hits: Mutex<Vec<Hit>>,
    projects: Mutex<HashMap<PathBuf, Seed>>,
    dirs: AtomicU64,
}

fn push<T>(m: &Mutex<Vec<T>>, v: T) {
    if let Ok(mut g) = m.lock() {
        g.push(v);
    }
}

/// Pruned walk: `read_dir` + dirent file types only (no stat per file).
fn walk(w: &Walk, dir: &Path, depth: usize, py: Option<&Path>) {
    w.dirs.fetch_add(1, Ordering::Relaxed);
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut m = Markers::default();
    let mut marker_names: Vec<String> = Vec::new();
    let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let os = e.file_name();
        let Some(name) = os.to_str() else { continue };
        if ft.is_dir() {
            subdirs.push((name.to_string(), e.path()));
        } else if name == "pyvenv.cfg" || name == "CACHEDIR.TAG" || APP_SENTINELS.contains(&name) {
            return; // a virtualenv, a cache folder or a packaged app: nothing inside is a project
        } else if m.add(name) && marker_names.len() < 8 {
            marker_names.push(name.to_string());
        }
    }
    let is_project = m.any() && dir != w.roots.home.as_path();
    if is_project && let Ok(mut g) = w.projects.lock() {
        g.insert(dir.to_path_buf(), Seed { markers: m, marker_names });
    }
    let py_here: Option<&Path> = if is_project && m.python { Some(dir) } else { py };
    let mut next: Vec<PathBuf> = Vec::new();
    for (name, path) in subdirs {
        if is_project && let Some(rule) = classify(&name, &m) {
            if !rule.venv || path.join("pyvenv.cfg").is_file() {
                let (confidence, note) = confidence_of(&rule, &name, &m, &path);
                push(&w.hits, Hit { project: dir.to_path_buf(), path, name, rule, confidence, note });
            }
            continue;
        }
        if name == PYCACHE {
            if let Some(p) = py_here {
                let h = Hit { project: p.to_path_buf(), path, name, rule: PYCACHE_RULE, confidence: Confidence::High, note: "" };
                push(&w.hits, h);
            }
            continue;
        }
        if name.starts_with('.')
            || NEVER_DESCEND.contains(&name.as_str())
            || depth + 1 > w.max_depth
            || (dir == w.roots.home.as_path() && HOME_SKIP.contains(&name.as_str()))
            || w.roots.exclude_names.contains(&name)
            || w.roots.exclude_paths.iter().any(|x| path.starts_with(x))
            || w.mounts.contains(&path)
        {
            continue;
        }
        next.push(path);
    }
    if next.len() > 1 {
        next.par_iter().for_each(|p| walk(w, p, depth + 1, py_here));
    } else {
        for p in &next {
            walk(w, p, depth + 1, py_here);
        }
    }
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// Nearest folder at or above `dir` that contains `.git` (dir or file).
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|a| std::fs::symlink_metadata(a.join(".git")).is_ok()).map(Path::to_path_buf)
}

/// Files under `rels` (relative to `repo`) that git tracks.
fn git_tracked(repo: &Path, rels: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for chunk in rels.chunks(400) {
        let o = git(repo)
            .args(["--literal-pathspecs", "ls-files", "-z", "--"])
            .args(chunk)
            .stdin(std::process::Stdio::null())
            .output()
            .context("git is not available")?;
        if !o.status.success() {
            bail!("git ls-files failed: {}", clean_text(String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or(""), 200));
        }
        out.extend(String::from_utf8_lossy(&o.stdout).split('\0').filter(|s| !s.is_empty()).map(str::to_string));
    }
    Ok(out)
}

fn read_head(p: &Path) -> String {
    use std::io::Read;
    let mut s = String::new();
    if let Ok(f) = std::fs::File::open(p) {
        let _ = f.take(256 * 1024).read_to_string(&mut s);
    }
    s
}

fn project_types(dir: &Path, m: &Markers, arts: &[DevArtifact]) -> Vec<String> {
    let mut t: HashSet<&str> = HashSet::new();
    if m.node {
        t.insert("node");
    }
    if m.angular || arts.iter().any(|a| a.stack == "angular") {
        t.insert("angular");
    }
    if m.next || arts.iter().any(|a| a.stack == "nextjs") {
        t.insert("nextjs");
    }
    if m.nuxt || arts.iter().any(|a| a.stack == "nuxt") {
        t.insert("nuxt");
    }
    if m.cargo {
        t.insert("rust");
    }
    if m.maven {
        t.insert("maven");
        if read_head(&dir.join("pom.xml")).contains("spring-boot") {
            t.insert("spring-boot");
        }
    }
    if m.gradle {
        t.insert("gradle");
        for f in ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"] {
            let s = read_head(&dir.join(f));
            if s.contains("org.springframework.boot") {
                t.insert("spring-boot");
            }
            if s.contains("com.android") {
                t.insert("android");
            }
        }
    }
    if m.python {
        t.insert("python");
    }
    if m.dotnet_proj || m.dotnet_sln {
        t.insert("dotnet");
    }
    if m.composer {
        t.insert("php");
    }
    if m.pubspec {
        t.insert(if read_head(&dir.join("pubspec.yaml")).contains("flutter") { "flutter" } else { "dart" });
    }
    if m.cmake {
        t.insert("cpp");
    }
    TYPE_ORDER.iter().filter(|x| t.contains(**x)).map(|x| x.to_string()).collect()
}

/// Newest mtime of the project folder, its top-level entries (artifacts excluded) and `.git/index`.
fn project_mtime(dir: &Path, skip: &HashSet<&str>) -> Option<i64> {
    let mut best = std::fs::symlink_metadata(dir).ok().map(|m| m.mtime());
    let mut see = |t: i64| best = Some(best.map_or(t, |b| b.max(t)));
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name();
            if n == ".git" || n.to_str().is_some_and(|n| skip.contains(n)) {
                continue;
            }
            if let Ok(md) = std::fs::symlink_metadata(e.path()) {
                see(md.mtime());
            }
        }
    }
    if let Ok(md) = std::fs::symlink_metadata(dir.join(".git/index")) {
        see(md.mtime());
    }
    best
}

fn id_of(prefix: &str, s: &str) -> String {
    format!("{prefix}{}", &sha256_hex(s.as_bytes())[..12])
}

/// Paths are stored and deleted verbatim, so only exact, displayable UTF-8 paths are kept.
fn exact_str(p: &Path) -> Option<String> {
    let s = p.to_str()?;
    (clean_path(s) == s).then(|| s.to_string())
}

/// Result of a dev scan (scan-time fields only; see [`finalize`]).
#[derive(Debug, Default)]
pub struct DevScan {
    pub projects: Vec<DevProject>,
    pub dirs_visited: u64,
    pub roots: Vec<String>,
    pub skipped_roots: Vec<String>,
}

/// Walk the dev roots (read-only) and measure every artifact.
pub fn scan(env: &Env, cfg: &Config) -> DevScan {
    crate::util::init_pool();
    let roots = resolve_roots(env, cfg);
    let w = Walk {
        roots: &roots,
        max_depth: cfg.dev_max_depth.clamp(1, 12),
        mounts: foreign_mounts(&roots.roots),
        hits: Mutex::new(Vec::new()),
        projects: Mutex::new(HashMap::new()),
        dirs: AtomicU64::new(0),
    };
    roots.roots.par_iter().for_each(|r| walk(&w, r, 0, None));
    let dirs_visited = w.dirs.into_inner();
    let hits = w.hits.into_inner().unwrap_or_default();
    let seeds = w.projects.into_inner().unwrap_or_default();

    // Measure every folder once (hardlinks counted once across the whole scan).
    let seen = InodeSet::default();
    let hits: Vec<(Hit, String)> = hits.into_iter().filter_map(|h| exact_str(&h.path).map(|s| (h, s))).collect();
    let sized: Vec<(crate::util::DuStats, Option<u32>)> =
        hits.par_iter().map(|(h, _)| (du(&h.path, &seen), std::fs::symlink_metadata(&h.path).ok().map(|m| m.uid()))).collect();

    // Group into artifacts (one aggregate per project for __pycache__).
    let me = euid();
    let mut by_project: BTreeMap<PathBuf, Vec<DevArtifact>> = BTreeMap::new();
    let mut pyc: BTreeMap<PathBuf, DevArtifact> = BTreeMap::new();
    for ((h, ps), (st, uid)) in hits.iter().zip(sized) {
        let Some(proj) = exact_str(&h.project) else { continue };
        let pid = id_of("dp_", &proj);
        let item = PathItem { path: ps.clone(), bytes: st.bytes, confidence: h.confidence };
        let owner_ok = uid.is_none_or(|u| u == me);
        if h.name == PYCACHE {
            let a = pyc.entry(h.project.clone()).or_insert_with(|| {
                let path = format!("{proj}/**/{PYCACHE}");
                DevArtifact {
                    id: id_of("da_", &path),
                    project_id: pid.clone(),
                    name: PYCACHE.into(),
                    path,
                    path_count: 0,
                    paths: Vec::new(),
                    kind: DevKind::Cache,
                    stack: "python".into(),
                    bytes: 0,
                    files: 0,
                    newest_mtime: None,
                    confidence: Confidence::High,
                    reason: "__pycache__ folders inside a Python project (only .pyc files)".into(),
                    regen: PYCACHE_RULE.regen.into(),
                    deletable: true,
                    blocked: None,
                    blocked_detail: None,
                    default_selected: false,
                }
            });
            a.bytes += st.bytes;
            a.files += st.files;
            a.newest_mtime = a.newest_mtime.max((st.newest_mtime > 0).then_some(st.newest_mtime));
            a.paths.push(item);
            a.path_count = a.paths.len();
            if !owner_ok {
                a.deletable = false;
                a.blocked = Some("owner".into());
                a.blocked_detail = Some(format!("{ps} is owned by uid {}", uid.unwrap_or(0)));
            }
            continue;
        }
        let confidence = h.confidence;
        let reason = format!("{} next to {}{}", h.name, stack_label(h.rule.stack), h.note);
        by_project.entry(h.project.clone()).or_default().push(DevArtifact {
            id: id_of("da_", ps),
            project_id: pid,
            name: h.name.clone(),
            path: ps.clone(),
            path_count: 1,
            paths: vec![item],
            kind: h.rule.kind,
            stack: h.rule.stack.into(),
            bytes: st.bytes,
            files: st.files,
            newest_mtime: (st.newest_mtime > 0).then_some(st.newest_mtime),
            confidence,
            reason,
            regen: h.rule.regen.into(),
            deletable: owner_ok,
            blocked: (!owner_ok).then(|| "owner".to_string()),
            blocked_detail: (!owner_ok).then(|| format!("owned by uid {} (e.g. created by Docker as root)", uid.unwrap_or(0))),
            default_selected: false,
        });
    }
    for (p, mut a) in pyc {
        a.paths.sort_by(|x, y| x.path.cmp(&y.path));
        by_project.entry(p).or_default().push(a);
    }

    // Projects.
    let mut projects: Vec<DevProject> = by_project
        .into_par_iter()
        .filter_map(|(dir, mut arts)| {
            let path = exact_str(&dir)?;
            let seed = seeds.get(&dir).cloned().unwrap_or_default();
            arts.sort_by_key(|a| std::cmp::Reverse(a.bytes));
            let skip: HashSet<&str> = arts.iter().map(|a| a.name.as_str()).collect();
            let art_newest = arts.iter().filter_map(|a| a.newest_mtime).max();
            let last_modified = project_mtime(&dir, &skip).max(art_newest);
            let types = project_types(&dir, &seed.markers, &arts);
            Some(DevProject {
                id: id_of("dp_", &path),
                name: clean_text(&dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), 128),
                project_type: types.first().cloned().unwrap_or_else(|| "other".into()),
                types,
                markers: seed.marker_names,
                total_bytes: arts.iter().map(|a| a.bytes).sum(),
                default_bytes: 0,
                last_modified,
                recent: false,
                in_use_by: Vec::new(),
                active: false,
                git_root: repo_root(&dir).and_then(|r| exact_str(&r)),
                path,
                artifacts: arts,
            })
        })
        .collect();

    // Git: tracked files inside an artifact mean it is source, not output; a medium-confidence
    // (generic) name also has to be ignored by .gitignore. One or two git calls per repository.
    let mut by_repo: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for (pi, p) in projects.iter_mut().enumerate() {
        match &p.git_root {
            Some(r) => {
                for ai in 0..p.artifacts.len() {
                    by_repo.entry(r.clone()).or_default().push((pi, ai));
                }
            }
            None => {
                for a in p.artifacts.iter_mut().filter(|a| a.confidence == Confidence::Medium && a.deletable) {
                    a.deletable = false;
                    a.blocked = Some("no_git".into());
                    a.blocked_detail = Some(NO_GIT.into());
                }
            }
        }
    }
    // (project index, artifact index, (blocked code, detail))
    type Verdict = (usize, usize, Option<(String, String)>);
    let verdicts: Vec<Verdict> = by_repo
        .par_iter()
        .flat_map_iter(|(repo, list)| {
            let rel_of = |p: &str| p.strip_prefix(repo.as_str()).unwrap_or(p).trim_start_matches('/').to_string();
            let mut rels: Vec<String> = Vec::new();
            for &(pi, ai) in list {
                for it in &projects[pi].artifacts[ai].paths {
                    rels.push(rel_of(&it.path));
                }
            }
            let tracked = git_tracked(Path::new(repo), &rels);
            let medium: Vec<String> = list
                .iter()
                .map(|&(pi, ai)| &projects[pi].artifacts[ai])
                .filter(|a| a.confidence == Confidence::Medium)
                .map(|a| rel_of(&a.path))
                .collect();
            let ignored = if medium.is_empty() { Ok(HashSet::new()) } else { git_ignored(Path::new(repo), &medium) };
            list.iter()
                .map(|&(pi, ai)| {
                    let a = &projects[pi].artifacts[ai];
                    let in_git = match &tracked {
                        Err(e) => Some(("git_error".to_string(), format!("{e:#}"))),
                        Ok(files) => a
                            .paths
                            .iter()
                            .map(|it| rel_of(&it.path))
                            .find_map(|r| files.iter().find(|f| **f == r || f.starts_with(&format!("{r}/"))))
                            .map(|f| ("tracked".to_string(), format!("git tracks {f}"))),
                    };
                    let v = in_git.or_else(|| match (&ignored, a.confidence) {
                        (_, Confidence::High) => None,
                        (Err(e), _) => Some(("git_error".to_string(), format!("{e:#}"))),
                        (Ok(set), _) if set.contains(&rel_of(&a.path)) => None,
                        (Ok(_), _) => Some(("not_ignored".to_string(), NOT_IGNORED.to_string())),
                    });
                    (pi, ai, v)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    for (pi, ai, v) in verdicts {
        if let Some((code, detail)) = v {
            let a = &mut projects[pi].artifacts[ai];
            a.deletable = false;
            a.blocked = Some(code);
            a.blocked_detail = Some(clean_text(&detail, 300));
        }
    }
    projects.sort_by_key(|p| std::cmp::Reverse(p.total_bytes));
    DevScan {
        projects,
        dirs_visited,
        roots: roots.roots.iter().map(|r| r.to_string_lossy().into_owned()).collect(),
        skipped_roots: roots.skipped,
    }
}

// ---------------------------------------------------------------- read time

/// A process of this user and where it runs.
#[derive(Debug, Clone)]
pub struct ProcDir {
    pub pid: u32,
    pub name: String,
    pub cwd: Option<PathBuf>,
    pub exe: Option<PathBuf>,
}

/// Working directory and executable of every process we may inspect (our own user).
pub fn proc_dirs() -> Vec<ProcDir> {
    let me = std::process::id();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == me {
            continue;
        }
        let base = e.path();
        let cwd = std::fs::read_link(base.join("cwd")).ok();
        let exe = std::fs::read_link(base.join("exe")).ok();
        if cwd.is_none() && exe.is_none() {
            continue;
        }
        let name = clean_text(std::fs::read_to_string(base.join("comm")).unwrap_or_default().trim(), 32);
        out.push(ProcDir { pid, name, cwd, exe });
    }
    out
}

fn users_of<'a>(procs: &'a [ProcDir], dir: &Path, exe_too: bool) -> Vec<&'a ProcDir> {
    procs
        .iter()
        .filter(|p| {
            p.cwd.as_deref().is_some_and(|c| c.starts_with(dir)) || (exe_too && p.exe.as_deref().is_some_and(|x| x.starts_with(dir)))
        })
        .collect()
}

/// Read-time fields: recent / in use / active, artifacts in use, default selection.
pub fn finalize(projects: &mut [DevProject], t_now: i64, procs: &[ProcDir]) {
    for p in projects.iter_mut() {
        p.recent = p.last_modified.is_some_and(|t| t_now - t < RECENT_SECS);
        let users = users_of(procs, Path::new(&p.path), false);
        p.in_use_by = users.iter().take(5).map(|u| format!("{} {}", u.pid, u.name)).collect();
        p.active = p.recent || !p.in_use_by.is_empty();
        for a in p.artifacts.iter_mut() {
            if a.deletable {
                let busy: Vec<&ProcDir> = a.paths.iter().flat_map(|it| users_of(procs, Path::new(&it.path), true)).collect();
                if let Some(u) = busy.first() {
                    a.deletable = false;
                    a.blocked = Some("in_use".into());
                    a.blocked_detail = Some(format!("process {} ({}) runs inside", u.pid, u.name));
                }
            }
            a.default_selected = a.deletable && a.confidence == Confidence::High && !p.active;
        }
        p.default_bytes = p.artifacts.iter().filter(|a| a.default_selected).map(|a| a.bytes).sum();
    }
}

/// Hash of the settings that decide what a scan finds (a change makes the cache stale).
pub fn cfg_hash(cfg: &Config) -> String {
    let v = serde_json::json!([cfg.dev_roots, cfg.dev_exclude, cfg.dev_max_depth]);
    sha256_hex(v.to_string().as_bytes())[..16].to_string()
}

/// Freshness of the dev cache.
pub fn meta(store: Option<&Store>, cfg: &Config, scanning: bool) -> Meta {
    let t = now();
    let as_of = store.and_then(|s| s.meta_i64("dev_at"));
    let mut reasons = Vec::new();
    match as_of {
        None => reasons.push("dev projects were never scanned".to_string()),
        Some(a) => {
            let max_h = if cfg.dev_refresh_hours > 0 { cfg.dev_refresh_hours } else { 24 };
            if t - a > max_h as i64 * 3600 {
                reasons.push(format!("older than {max_h} h"));
            }
            if store.and_then(|s| s.meta_get("dev_cfg")).is_some_and(|h| h != cfg_hash(cfg)) {
                reasons.push("dev_roots / dev_exclude / dev_max_depth changed since the scan".into());
            }
        }
    }
    Meta {
        as_of,
        age_seconds: as_of.map(|a| (t - a).max(0)),
        stale: !reasons.is_empty(),
        stale_reasons: reasons,
        scanning,
        warning: as_of.is_none().then(|| "Dev projects were never scanned: refresh with scope 'dev' (slens dev scan).".to_string()),
        notice: UNTRUSTED_NOTICE.into(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------- store

impl Store {
    pub fn replace_dev(&mut self, projects: &[DevProject]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM dev_projects", [])?;
        tx.execute("DELETE FROM dev_artifacts", [])?;
        {
            let mut pst = tx.prepare_cached("INSERT OR REPLACE INTO dev_projects(id,path,total_bytes,json) VALUES(?1,?2,?3,?4)")?;
            let mut ast =
                tx.prepare_cached("INSERT OR REPLACE INTO dev_artifacts(id,project_id,path,bytes,json) VALUES(?1,?2,?3,?4,?5)")?;
            for p in projects {
                let head = DevProject { artifacts: Vec::new(), ..p.clone() };
                pst.execute(params![p.id, p.path, p.total_bytes as i64, serde_json::to_string(&head)?])?;
                for a in &p.artifacts {
                    ast.execute(params![a.id, p.id, a.path, a.bytes as i64, serde_json::to_string(a)?])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// All projects with their artifacts, biggest first (scan-time fields).
    pub fn load_dev(&self) -> Result<Vec<DevProject>> {
        let mut arts: HashMap<String, Vec<DevArtifact>> = HashMap::new();
        let mut st = self.conn.prepare_cached("SELECT project_id, json FROM dev_artifacts ORDER BY bytes DESC")?;
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (pid, j) = r?;
            if let Ok(a) = serde_json::from_str::<DevArtifact>(&j) {
                arts.entry(pid).or_default().push(a);
            }
        }
        let mut st = self.conn.prepare_cached("SELECT id, json FROM dev_projects ORDER BY total_bytes DESC")?;
        let mut out = Vec::new();
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, j) = r?;
            if let Ok(mut p) = serde_json::from_str::<DevProject>(&j) {
                p.artifacts = arts.remove(&id).unwrap_or_default();
                out.push(p);
            }
        }
        Ok(out)
    }
}

/// `Scope::Dev` step of `scan::run`: walk, measure, store.
pub fn scan_into(env: &Env, cfg: &Config, store: &mut Store, progress: &(dyn Fn(&Progress) + Sync), report: &mut ScanReport) -> Result<()> {
    let t = Instant::now();
    progress(&Progress { phase: "dev".into(), done: 0, total: 1, message: "Looking for dev projects".into() });
    let s = scan(env, cfg);
    store.replace_dev(&s.projects)?;
    let ms = t.elapsed().as_millis() as u64;
    store.meta_set("dev_at", &now().to_string())?;
    store.meta_set("dev_ms", &ms.to_string())?;
    store.meta_set("dev_dirs", &s.dirs_visited.to_string())?;
    store.meta_set("dev_cfg", &cfg_hash(cfg))?;
    store.meta_set("dev_roots", &serde_json::to_string(&s.roots)?)?;
    store.meta_set("dev_skipped", &serde_json::to_string(&s.skipped_roots)?)?;
    report.dev_ms = ms;
    report.dev_projects = s.projects.len();
    report.dev_bytes = s.projects.iter().map(|p| p.total_bytes).sum();
    report.dev_dirs = s.dirs_visited;
    progress(&Progress { phase: "dev".into(), done: 1, total: 1, message: format!("{} dev projects", s.projects.len()) });
    Ok(())
}

// ---------------------------------------------------------------- plans

fn tilde(env: &Env, p: &str) -> String {
    let h = env.home.to_string_lossy();
    match p.strip_prefix(h.as_ref()) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => p.to_string(),
    }
}

const RECHECK_NOTE: &str = "Checked again right before deletion: allow-listed name next to its marker, a real folder (no symlink), \
inside the dev roots, not tracked by git, owned by you, no mount point inside, no process running inside.";

/// Build a `dev_clean` plan from the cached scan. Nothing is deleted here.
pub fn create_plan(env: &Env, cfg: &Config, req: &DevCleanRequest, created_by: &str) -> Result<Plan, PlanError> {
    let none = || PlanError::BadRequest("dev projects were never scanned: run `slens dev scan` (refresh scope 'dev') first".into());
    let store = Store::open_ro(env)?.ok_or_else(none)?;
    if store.meta_get("dev_at").is_none() {
        return Err(none());
    }
    let mut projects = store.load_dev()?;
    finalize(&mut projects, now(), &proc_dirs());
    let stale = meta(Some(&store), cfg, false);
    let ids = req.artifact_ids.clone().unwrap_or_default();
    let pids = req.project_ids.clone().unwrap_or_default();
    if ids.is_empty() && pids.is_empty() {
        return Err(PlanError::BadRequest("give artifact_ids or project_ids".into()));
    }
    let mut chosen: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut refused: Vec<String> = Vec::new();
    for id in &ids {
        let found = projects.iter().enumerate().find_map(|(pi, p)| p.artifacts.iter().position(|a| a.id == *id).map(|ai| (pi, ai)));
        let Some((pi, ai)) = found else { return Err(PlanError::BadRequest(format!("unknown artifact id '{}'", clean_text(id, 40)))) };
        let a = &projects[pi].artifacts[ai];
        if !a.deletable {
            refused.push(format!("{}: {}", tilde(env, &a.path), a.blocked_detail.clone().unwrap_or_default()));
            continue;
        }
        let v = chosen.entry(pi).or_default();
        if !v.contains(&ai) {
            v.push(ai);
        }
    }
    for pid in &pids {
        let Some(pi) = projects.iter().position(|p| p.id == *pid || p.path == *pid) else {
            return Err(PlanError::BadRequest(format!("unknown project '{}'", clean_text(pid, 80))));
        };
        let p = &projects[pi];
        let def: Vec<usize> = (0..p.artifacts.len()).filter(|&ai| p.artifacts[ai].default_selected).collect();
        if def.is_empty() {
            let why = if p.active {
                "the project is active (modified in the last 24 h or open in a process)"
            } else {
                "no deletable high-confidence folder"
            };
            return Err(PlanError::BadRequest(format!(
                "nothing in {} is selected by default ({why}); pass artifact_ids to choose folders",
                tilde(env, &p.path)
            )));
        }
        let v = chosen.entry(pi).or_default();
        for ai in def {
            if !v.contains(&ai) {
                v.push(ai);
            }
        }
    }
    if !refused.is_empty() {
        return Err(PlanError::BadRequest(format!("refused: not deletable: {}", refused.join("; "))));
    }
    let mut warnings = Vec::new();
    if stale.stale {
        warnings.push(format!("The dev scan is stale ({}); sizes may have changed.", stale.stale_reasons.join(", ")));
    }
    let mut steps: Vec<PlanStep> = Vec::new();
    for (pi, ais) in &chosen {
        let p = &projects[*pi];
        let arts: Vec<&DevArtifact> = ais.iter().map(|&ai| &p.artifacts[ai]).collect();
        let names: Vec<&str> = arts.iter().map(|a| a.name.as_str()).collect();
        let mut s = planner::step(StepAction::DeleteDevArtifacts, format!("Delete {} in {}", names.join(", "), tilde(env, &p.path)));
        s.targets = vec![p.path.clone()];
        s.paths = arts.iter().flat_map(|a| a.paths.iter().cloned()).collect();
        s.est_bytes = arts.iter().map(|a| a.bytes).sum();
        let medium = arts.iter().any(|a| a.confidence != Confidence::High);
        s.risk = if medium || p.active { Risk::Medium } else { Risk::Low };
        s.notes = arts.iter().map(|a| format!("{}: recreate with `{}`", a.name, a.regen)).collect();
        s.notes.push(RECHECK_NOTE.into());
        if p.active {
            let why = if p.in_use_by.is_empty() {
                "was modified in the last 24 h".to_string()
            } else {
                format!("is open in {}", p.in_use_by.join(", "))
            };
            warnings.push(format!("{} {why}.", tilde(env, &p.path)));
        }
        for a in arts.iter().filter(|a| a.confidence != Confidence::High) {
            warnings.push(format!("{} has a generic name (medium confidence); make sure it is build output.", tilde(env, &a.path)));
        }
        steps.push(s);
    }
    let n: usize = chosen.values().map(Vec::len).sum();
    let title = if chosen.len() == 1 {
        steps.first().map(|s| s.title.clone()).unwrap_or_default()
    } else {
        format!("Delete {n} dev folders in {} projects", chosen.len())
    };
    Ok(planner::finish(PlanKind::DevClean, title, steps, created_by, cfg, warnings))
}

// ---------------------------------------------------------------- execution

struct Checked {
    gone: bool,
    readonly_dirs: Vec<PathBuf>,
}

fn hidden_between(home: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(home) else { return true };
    let comps: Vec<_> = rel.components().collect();
    comps.iter().take(comps.len().saturating_sub(1)).any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
}

/// Every rule again, against the live filesystem, right before deletion.
fn check_artifact(roots: &Roots, project: &Path, path: &Path, procs: &[ProcDir]) -> Result<Checked> {
    let s = path.to_str().context("path is not UTF-8")?;
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) || clean_path(s) != s {
        bail!("not a normalized absolute path");
    }
    let md = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Checked { gone: true, readonly_dirs: Vec::new() }),
        Err(e) => return Err(e).context("cannot read it"),
    };
    if md.file_type().is_symlink() {
        bail!("is a symlink");
    }
    if !md.is_dir() {
        bail!("is not a folder");
    }
    if std::fs::canonicalize(path).ok().as_deref() != Some(path) || std::fs::canonicalize(project).ok().as_deref() != Some(project) {
        bail!("the path goes through a symlink");
    }
    if !path.starts_with(&roots.home) || hidden_between(&roots.home, path) {
        bail!("not inside a visible folder of your home");
    }
    if !roots.roots.iter().any(|r| path.starts_with(r)) {
        bail!("outside the configured dev roots");
    }
    if path.ancestors().any(|a| a.file_name().and_then(|n| n.to_str()).is_some_and(|n| roots.exclude_names.contains(n)))
        || roots.exclude_paths.iter().any(|x| path.starts_with(x))
    {
        bail!("excluded by dev_exclude");
    }
    if path == project || !path.starts_with(project) || project == roots.home.as_path() {
        bail!("is not a folder inside the project");
    }
    let markers = Markers::of_dir(project);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut medium = false;
    if name == PYCACHE {
        if !markers.python {
            bail!("the project has no Python project file");
        }
        for e in std::fs::read_dir(path)?.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if !e.file_type().is_ok_and(|t| t.is_file()) || !(n.ends_with(".pyc") || n.ends_with(".pyo")) {
                bail!("__pycache__ contains something other than .pyc files ({})", clean_text(&n, 60));
            }
        }
    } else {
        if path.parent() != Some(project) {
            bail!("is not directly inside the project");
        }
        let Some(rule) = classify(name, &markers) else {
            bail!("'{}' is not an allow-listed name for this project's markers", clean_text(name, 60))
        };
        if rule.venv && !path.join("pyvenv.cfg").is_file() {
            bail!("no pyvenv.cfg inside (not a virtualenv)");
        }
        medium = confidence_of(&rule, name, &markers, path).0 == Confidence::Medium;
    }
    let repo = repo_root(project);
    if let Some(repo) = &repo {
        let rel = path.strip_prefix(repo).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
        let tracked = git_tracked(repo, std::slice::from_ref(&rel)).context("cannot check git")?;
        if let Some(f) = tracked.first() {
            bail!("git tracks files inside ({})", clean_text(f, 120));
        }
        if medium && !git_ignored(repo, std::slice::from_ref(&rel)).context("cannot check git")?.contains(&rel) {
            bail!(NOT_IGNORED);
        }
    } else if medium {
        bail!(NO_GIT);
    }
    if let Some(mp) = mount_points().into_iter().find(|mp| mp.starts_with(path)) {
        bail!("a mount point is inside ({})", mp.display());
    }
    if let Some(u) = users_of(procs, path, true).first() {
        bail!("process {} ({}) runs inside", u.pid, u.name);
    }
    // Ownership and mount points of every folder inside (files need no check: unlinking them
    // only needs write access to their folder).
    let me = euid();
    let dev = md.dev();
    let mut readonly_dirs = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        let m = std::fs::symlink_metadata(&d)?;
        if m.uid() != me {
            bail!("{} is owned by uid {} (e.g. a Docker build); not deleted", d.display(), m.uid());
        }
        if m.dev() != dev {
            bail!("{} is another filesystem (mount point)", d.display());
        }
        if m.permissions().mode() & 0o700 != 0o700 {
            readonly_dirs.push(d.clone());
        }
        for e in std::fs::read_dir(&d)?.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            }
        }
    }
    Ok(Checked { gone: false, readonly_dirs })
}

/// Executor hook for `StepAction::DeleteDevArtifacts` (user step, never root).
pub fn run_step(env: &Env, s: &PlanStep, dry_run: bool) -> Result<String> {
    let cfg = Config::load(env);
    let roots = resolve_roots(env, &cfg);
    let project = PathBuf::from(s.targets.first().context("step has no project")?);
    let procs = proc_dirs();
    let (mut ok, mut gone) = (0usize, 0usize);
    let mut refused: Vec<String> = Vec::new();
    for it in &s.paths {
        let path = PathBuf::from(&it.path);
        // Ok(true) = deleted (or would be), Ok(false) = already gone.
        let r = check_artifact(&roots, &project, &path, &procs).and_then(|c| {
            if c.gone || dry_run {
                return Ok(!c.gone);
            }
            for d in &c.readonly_dirs {
                if let Ok(m) = std::fs::symlink_metadata(d) {
                    std::fs::set_permissions(d, std::fs::Permissions::from_mode(m.permissions().mode() | 0o700))?;
                }
            }
            std::fs::remove_dir_all(&path).context("delete")?;
            Ok(true)
        });
        match r {
            Ok(true) => ok += 1,
            Ok(false) => gone += 1,
            Err(e) => refused.push(format!("{}: {e:#}", tilde(env, &it.path))),
        }
    }
    let verb = if dry_run { "dry-run: all checks passed for" } else { "deleted" };
    let gone_note = if gone > 0 { format!(" ({gone} already gone)") } else { String::new() };
    if refused.is_empty() {
        Ok(format!("{verb} {ok} folder(s){gone_note}"))
    } else {
        bail!("{verb} {ok} of {} folder(s){gone_note}; refused: {}", s.paths.len(), refused.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn env_at(root: &Path) -> Env {
        Env::detect(crate::env::EnvOverrides { root: Some(root.into()), ..Default::default() })
    }

    fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    fn blob(p: &Path, n: usize) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, vec![7u8; n]).unwrap();
    }

    /// A home with one project per stack plus traps that must not match.
    fn build_home(h: &Path) {
        let p = |r: &str| h.join(r);
        touch(&p("code/web/package.json"));
        touch(&p("code/web/package-lock.json"));
        blob(&p("code/web/node_modules/a/index.js"), 50_000);
        touch(&p("code/nolock/package.json"));
        blob(&p("code/nolock/node_modules/a/index.js"), 1000);
        touch(&p("code/pnpm/package.json"));
        touch(&p("code/pnpm/node_modules/.modules.yaml"));
        // A packaged Electron app: its node_modules is the app.
        touch(&p("Downloads/Tool/chrome-sandbox"));
        touch(&p("Downloads/Tool/resources/app/package.json"));
        touch(&p("Downloads/Tool/resources/app/package-lock.json"));
        blob(&p("Downloads/Tool/resources/app/node_modules/x/i.js"), 1000);
        blob(&p("code/web/dist/app.js"), 10_000);
        touch(&p("code/ng/package.json"));
        touch(&p("code/ng/angular.json"));
        blob(&p("code/ng/.angular/cache/x"), 4000);
        touch(&p("code/nx/package.json"));
        touch(&p("code/nx/next.config.mjs"));
        blob(&p("code/nx/.next/server/x"), 4000);
        touch(&p("code/nu/package.json"));
        touch(&p("code/nu/nuxt.config.ts"));
        blob(&p("code/nu/.nuxt/x"), 4000);
        fs::create_dir_all(p("code/sb")).unwrap();
        fs::write(p("code/sb/pom.xml"), "<artifactId>spring-boot-starter-parent</artifactId>").unwrap();
        blob(&p("code/sb/target/app.jar"), 20_000);
        fs::create_dir_all(p("code/gr")).unwrap();
        fs::write(p("code/gr/build.gradle.kts"), "plugins { id(\"org.springframework.boot\") }").unwrap();
        blob(&p("code/gr/build/libs/a.jar"), 9000);
        blob(&p("code/gr/.gradle/8.0/x"), 3000);
        touch(&p("code/rs/Cargo.toml"));
        blob(&p("code/rs/target/debug/x"), 30_000);
        touch(&p("code/rs/target/CACHEDIR.TAG"));
        touch(&p("code/py/pyproject.toml"));
        touch(&p("code/py/.venv/pyvenv.cfg"));
        blob(&p("code/py/.venv/lib/x.py"), 8000);
        blob(&p("code/py/pkg/__pycache__/m.cpython-312.pyc"), 2000);
        blob(&p("code/py/pkg/sub/__pycache__/n.cpython-312.pyc"), 2000);
        blob(&p("code/py/.pytest_cache/v/x"), 1000);
        touch(&p("code/py/venv/README")); // no pyvenv.cfg: not a venv
        touch(&p("code/net/App.csproj"));
        blob(&p("code/net/obj/x.dll"), 3000);
        blob(&p("code/net/bin/Debug/x.dll"), 3000);
        touch(&p("code/php/composer.json"));
        blob(&p("code/php/vendor/autoload.php"), 2000);
        touch(&p("code/go/go.mod"));
        touch(&p("code/go/composer.json"));
        blob(&p("code/go/vendor/x.go"), 2000); // Go vendor is source
        fs::create_dir_all(p("code/fl")).unwrap();
        fs::write(p("code/fl/pubspec.yaml"), "dependencies:\n  flutter:\n    sdk: flutter\n").unwrap();
        blob(&p("code/fl/build/x"), 3000);
        blob(&p("code/fl/.dart_tool/x"), 1000);
        touch(&p("code/cpp/CMakeLists.txt"));
        blob(&p("code/cpp/build/CMakeCache.txt"), 1000);
        // Traps.
        blob(&p("Music/target/song.mp3"), 5000); // no marker
        touch(&p(".hidden/proj/package.json"));
        blob(&p(".hidden/proj/node_modules/x"), 1000);
        touch(&p("code/link/package.json"));
        std::os::unix::fs::symlink(p("code/web/node_modules"), p("code/link/node_modules")).unwrap();
        touch(&p("a/b/c/d/e/f/g/deep/package.json"));
        blob(&p("a/b/c/d/e/f/g/deep/node_modules/x"), 1000);
        touch(&p("skipme/proj/package.json"));
        blob(&p("skipme/proj/node_modules/x"), 1000);
        touch(&p("package.json")); // home itself is never a project
        blob(&p("node_modules/x"), 1000);
    }

    fn by_path<'a>(s: &'a DevScan, h: &Path, rel: &str) -> Option<&'a DevArtifact> {
        let want = h.join(rel).to_string_lossy().into_owned();
        s.projects.iter().flat_map(|p| p.artifacts.iter()).find(|a| a.path == want)
    }

    #[test]
    fn markers_and_allow_list() {
        let mut m = Markers::default();
        assert!(m.add("package.json") && !m.add("README.md"));
        assert_eq!(classify("node_modules", &m).map(|r| r.confidence), Some(Confidence::High));
        assert_eq!(classify("dist", &m).map(|r| r.confidence), Some(Confidence::Medium));
        assert!(classify("target", &m).is_none() && classify("vendor", &m).is_none() && classify("src", &m).is_none());
        let mut g = Markers::default();
        g.add("composer.json");
        g.add("go.mod");
        assert!(classify("vendor", &g).is_none(), "Go vendor is committed source");
        let mut d = Markers::default();
        d.add("All.sln");
        assert!(classify("bin", &d).is_none(), "bin needs a project file, not only a .sln");
        d.add("A.csproj");
        assert_eq!(classify("bin", &d).map(|r| r.confidence), Some(Confidence::Medium));
        let mut b = Markers::default();
        b.add("build.gradle");
        b.add("package.json");
        assert_eq!(classify("build", &b).map(|r| (r.stack, r.confidence)), Some(("gradle", Confidence::High)));
    }

    #[test]
    fn scan_finds_every_stack_and_skips_traps() {
        let d = tempfile::tempdir().unwrap();
        let env = env_at(d.path());
        build_home(&env.home);
        let h = fs::canonicalize(&env.home).unwrap();
        let cfg = Config { dev_exclude: vec!["skipme".into()], ..Default::default() };
        let s = scan(&env, &cfg);
        let a = |rel: &str| {
            by_path(&s, &h, rel).unwrap_or_else(|| panic!("missing {rel}: {:#?}", s.projects.iter().map(|p| &p.path).collect::<Vec<_>>()))
        };
        for (rel, conf) in [
            ("code/web/node_modules", Confidence::High),
            ("code/nolock/node_modules", Confidence::Medium),
            ("code/pnpm/node_modules", Confidence::High),
            ("code/web/dist", Confidence::Medium),
            ("code/ng/.angular", Confidence::High),
            ("code/nx/.next", Confidence::High),
            ("code/nu/.nuxt", Confidence::High),
            ("code/sb/target", Confidence::High),
            ("code/gr/build", Confidence::High),
            ("code/gr/.gradle", Confidence::High),
            ("code/rs/target", Confidence::High),
            ("code/py/.venv", Confidence::High),
            ("code/py/.pytest_cache", Confidence::High),
            ("code/net/obj", Confidence::High),
            ("code/net/bin", Confidence::Medium),
            ("code/php/vendor", Confidence::Medium),
            ("code/fl/build", Confidence::High),
            ("code/fl/.dart_tool", Confidence::High),
            ("code/cpp/build", Confidence::Medium),
        ] {
            assert_eq!(a(rel).confidence, conf, "{rel}");
            assert!(a(rel).bytes > 0, "{rel} measured");
        }
        let pyc = a("code/py/**/__pycache__");
        assert_eq!(pyc.path_count, 2, "aggregated per project");
        assert_eq!(a("code/web/dist").blocked.as_deref(), Some("no_git"), "medium outside git is never deletable");
        assert!(a("code/web/node_modules").deletable);
        for rel in [
            "Downloads/Tool/resources/app/node_modules",
            "Music/target",
            "code/py/venv",
            "code/go/vendor",
            "code/link/node_modules",
            ".hidden/proj/node_modules",
            "skipme/proj/node_modules",
            "node_modules",
            "a/b/c/d/e/f/g/deep/node_modules",
        ] {
            assert!(by_path(&s, &h, rel).is_none(), "{rel} must not be found");
        }
        let proj = |rel: &str| s.projects.iter().find(|p| p.path == h.join(rel).to_string_lossy()).unwrap();
        assert_eq!(proj("code/sb").types, vec!["spring-boot", "maven"]);
        assert_eq!(proj("code/gr").types, vec!["spring-boot", "gradle"]);
        assert_eq!(proj("code/nx").project_type, "nextjs");
        assert_eq!(proj("code/ng").project_type, "angular");
        assert_eq!(proj("code/fl").project_type, "flutter");
        assert_eq!(proj("code/cpp").project_type, "cpp");
        assert!(proj("code/web").total_bytes >= a("code/web/node_modules").bytes + a("code/web/dist").bytes);

        // Read time: everything was just written, so every project is recent and nothing is selected.
        let mut ps = s.projects.clone();
        finalize(&mut ps, now(), &[]);
        assert!(ps.iter().all(|p| p.recent && p.active && p.default_bytes == 0));
        finalize(&mut ps, now() + 2 * RECENT_SECS, &[]);
        let web = ps.iter().find(|p| p.path.ends_with("code/web")).unwrap();
        assert!(!web.active);
        assert!(web.artifacts.iter().find(|x| x.name == "node_modules").unwrap().default_selected);
        assert!(!web.artifacts.iter().find(|x| x.name == "dist").unwrap().default_selected, "medium is never default");
        let cwd = ProcDir { pid: 42, name: "bash".into(), cwd: Some(PathBuf::from(&web.path)), exe: None };
        finalize(&mut ps, now() + 2 * RECENT_SECS, &[cwd]);
        let web = ps.iter().find(|p| p.path.ends_with("code/web")).unwrap();
        assert!(web.active && web.in_use_by == vec!["42 bash"] && web.default_bytes == 0);
    }

    #[test]
    fn git_tracked_folders_are_not_deletable() {
        if std::process::Command::new("git").arg("--version").output().is_err() {
            eprintln!("git not installed; skipped");
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let env = env_at(d.path());
        let r = env.home.join("repo");
        touch(&r.join("package.json"));
        touch(&r.join("package-lock.json"));
        blob(&r.join("dist/lib.js"), 100);
        blob(&r.join("build/out.js"), 100);
        blob(&r.join("node_modules/x/i.js"), 100);
        touch(&r.join("sub/package.json"));
        blob(&r.join("sub/dist/new-source.js"), 100);
        fs::write(r.join(".gitignore"), "/build/\n").unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&r)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        git(&["add", "package.json", "dist/lib.js"]);
        let s = scan(&env, &Config::default());
        let h = fs::canonicalize(&env.home).unwrap();
        let dist = by_path(&s, &h, "repo/dist").unwrap();
        assert!(!dist.deletable && dist.blocked.as_deref() == Some("tracked"), "{dist:?}");
        assert!(by_path(&s, &h, "repo/node_modules").unwrap().deletable);
        let build = by_path(&s, &h, "repo/build").unwrap();
        assert!(build.deletable && build.confidence == Confidence::Medium, "ignored generic name: {build:?}");
        let sub = by_path(&s, &h, "repo/sub/dist").unwrap();
        assert_eq!(sub.blocked.as_deref(), Some("not_ignored"), "{sub:?}");
        let roots = resolve_roots(&env, &Config::default());
        let rc = fs::canonicalize(&r).unwrap();
        assert!(format!("{:#}", check_artifact(&roots, &rc, &rc.join("dist"), &[]).err().unwrap()).contains("git tracks"));
        assert!(format!("{:#}", check_artifact(&roots, &rc.join("sub"), &rc.join("sub/dist"), &[]).err().unwrap()).contains("ignored"));
        assert!(check_artifact(&roots, &rc, &rc.join("build"), &[]).is_ok());
        assert!(check_artifact(&roots, &rc, &rc.join("node_modules"), &[]).is_ok());
    }

    #[test]
    fn execute_rechecks_every_rule() {
        let d = tempfile::tempdir().unwrap();
        let env = env_at(d.path());
        let h = env.home.clone();
        touch(&h.join("w/app/package.json"));
        touch(&h.join("w/app/yarn.lock"));
        blob(&h.join("w/app/node_modules/a/b.js"), 100);
        blob(&h.join("w/app/dist/x.js"), 100);
        blob(&h.join("w/app/src/x.js"), 100);
        blob(&h.join("w/app/vendor/x"), 100);
        touch(&h.join("w/other/package.json"));
        std::os::unix::fs::symlink(h.join("w/app/src"), h.join("w/other/node_modules")).unwrap();
        touch(&h.join("w/py/setup.py"));
        blob(&h.join("w/py/m/__pycache__/a.pyc"), 10);
        blob(&h.join("w/py/m/__pycache__/evil.py"), 10);
        let cfg = Config::default();
        let roots = resolve_roots(&env, &cfg);
        let app = fs::canonicalize(h.join("w/app")).unwrap();
        let other = fs::canonicalize(h.join("w/other")).unwrap();
        let py = fs::canonicalize(h.join("w/py")).unwrap();
        let err = |proj: &Path, p: &Path| format!("{:#}", check_artifact(&roots, proj, p, &[]).err().expect("must be refused"));
        assert!(err(&app, &app.join("src")).contains("allow-listed"));
        assert!(err(&app, &app.join("vendor")).contains("allow-listed"));
        assert!(err(&app, &app.join("dist")).contains("git repository"), "medium needs git proof");
        assert!(err(&app, &app).contains("inside the project"));
        assert!(err(&other, &other.join("node_modules")).contains("symlink"));
        assert!(err(&app, Path::new("/etc")).contains("home"));
        assert!(err(&py, &py.join("m/__pycache__")).contains(".pyc"));
        let busy = ProcDir { pid: 7, name: "node".into(), cwd: None, exe: Some(app.join("node_modules/a/b.js")) };
        assert!(format!("{:#}", check_artifact(&roots, &app, &app.join("node_modules"), &[busy]).err().unwrap()).contains("runs inside"));
        let narrow = Config { dev_roots: vec!["~/elsewhere".into()], ..Default::default() };
        fs::create_dir_all(h.join("elsewhere")).unwrap();
        let nr = resolve_roots(&env, &narrow);
        assert!(format!("{:#}", check_artifact(&nr, &app, &app.join("node_modules"), &[]).err().unwrap()).contains("dev roots"));

        // A step deletes what passes and reports the rest; read-only folders inside are handled.
        let ro = app.join("node_modules/a");
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
        let mut s = planner::step(StepAction::DeleteDevArtifacts, "t".into());
        s.targets = vec![app.to_string_lossy().into_owned()];
        s.paths = ["node_modules", "src"]
            .iter()
            .map(|n| PathItem { path: app.join(n).to_string_lossy().into_owned(), bytes: 1, confidence: Confidence::High })
            .collect();
        let dry = run_step(&env, &s, true).unwrap_err().to_string();
        assert!(dry.contains("dry-run") && app.join("node_modules").exists());
        let real = run_step(&env, &s, false).unwrap_err().to_string();
        assert!(real.contains("deleted 1 of 2"), "{real}");
        assert!(!app.join("node_modules").exists() && app.join("src/x.js").exists());
        s.paths.truncate(1);
        assert!(run_step(&env, &s, false).unwrap().contains("already gone"));
    }

    #[test]
    fn config_validation() {
        let ok = Config::default();
        assert!(validate_config(&ok).is_ok());
        assert!(validate_config(&Config { dev_roots: vec!["relative".into()], ..Default::default() }).is_err());
        assert!(validate_config(&Config { dev_roots: vec!["~/a/../b".into()], ..Default::default() }).is_err());
        assert!(validate_config(&Config { dev_max_depth: 0, ..Default::default() }).is_err());
        let d = tempfile::tempdir().unwrap();
        let env = env_at(d.path());
        fs::create_dir_all(env.home.join("x")).unwrap();
        let r = resolve_roots(
            &env,
            &Config { dev_roots: vec!["~".into(), "~/x".into(), "/etc".into(), "~/missing".into()], ..Default::default() },
        );
        assert_eq!(r.roots.len(), 1, "nested and outside roots dropped: {r:?}");
        assert_eq!(r.skipped.len(), 2);
    }
}
