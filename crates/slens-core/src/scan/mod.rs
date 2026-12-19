//! Two-phase, incremental scanner.
//!
//! * Phase 1 (metadata, target < 1 s): dpkg status, extended_states, `.list`
//!   files, dpkg.log, flatpak/snap metadata, `.desktop` files, tags. Written to
//!   the DB immediately so readers get a list right away.
//! * Phase 2 (sizes): `lstat` every file of every changed package, `du` of
//!   flatpak/snap/manual apps. Unchanged packages (same version + `.list`
//!   mtime/size) reuse their previous measurement.
//! * Dirs: user data attribution + sizes, last-used heuristics, reclaimable.
//! * Updates: apt/flatpak/snap update checks.

pub mod apt;
pub mod desktop;
pub mod flatpak;
pub mod reclaim;
pub mod snap;
pub mod updates;
pub mod userdata;

use crate::config::Config;
use crate::dpkg::DepGraph;
use crate::env::Env;
use crate::model::{App, Confidence, DataKind, DataPath, Progress, Source};
use crate::protected::ProtectCtx;
use crate::sanitize::{NAME_MAX, SUMMARY_MAX, clean_ident, clean_path, clean_text};
use crate::store::{Store, UserDir};
use crate::tagger::{TagInput, static_tags};
use crate::util::{InodeSet, du, now, sha256_hex};
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;
use utoipa::ToSchema;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Apps,
    Dirs,
    Updates,
    All,
    /// Dev projects only (`dev.rs`); `all` includes it.
    Dev,
}

impl Scope {
    pub fn parse(s: &str) -> Option<Scope> {
        Some(match s {
            "apps" => Scope::Apps,
            "dirs" => Scope::Dirs,
            "updates" => Scope::Updates,
            "all" => Scope::All,
            "dev" => Scope::Dev,
            _ => return None,
        })
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Scope::Apps => "apps",
            Scope::Dirs => "dirs",
            Scope::Updates => "updates",
            Scope::All => "all",
            Scope::Dev => "dev",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, ToSchema)]
pub struct ScanReport {
    pub scope: String,
    pub duration_ms: u64,
    pub phase1_ms: u64,
    pub sizes_ms: u64,
    pub dirs_ms: u64,
    pub updates_ms: u64,
    pub apps: usize,
    /// Packages/apps whose files were measured in this run.
    pub measured: usize,
    /// Apps whose previous measurement was reused (unchanged).
    pub reused: usize,
    pub user_dirs: usize,
    pub updates: usize,
    pub reclaimable_bytes: u64,
    pub files_statted: u64,
    pub dev_ms: u64,
    pub dev_projects: usize,
    pub dev_bytes: u64,
    /// Directories read by the dev walker.
    pub dev_dirs: u64,
}

pub struct ScanOptions<'a> {
    pub scope: Scope,
    /// Re-measure everything, ignoring fingerprints.
    pub full: bool,
    pub progress: &'a (dyn Fn(&Progress) + Sync),
}

/// Fingerprint of the package databases. Cheap: a handful of `stat` calls.
pub fn fingerprint(env: &Env) -> String {
    let mut s = String::new();
    let mut paths: Vec<PathBuf> = vec![
        env.sys("/var/lib/dpkg/status"),
        env.sys("/var/lib/apt/extended_states"),
        env.sys("/var/lib/dpkg/info"),
        env.sys("/var/lib/snapd/snaps"),
        env.sys("/snap"),
    ];
    for (_, base) in flatpak::installations(env) {
        paths.push(base.join("app"));
        paths.push(base.join("runtime"));
    }
    for (d, _) in desktop::dirs(env) {
        paths.push(d);
    }
    for p in paths {
        if let Ok(m) = std::fs::metadata(&p) {
            s.push_str(&format!("{}:{}:{};", m.mtime(), m.mtime_nsec(), m.len()));
        } else {
            s.push_str("-;");
        }
    }
    sha256_hex(s.as_bytes())[..16].to_string()
}

#[derive(Debug, Clone)]
enum Origin {
    Apt(usize),
    Flatpak(usize),
    Snap(usize),
    Manual { location: PathBuf },
}

struct Inventory {
    apt: apt::AptData,
    fp: Vec<flatpak::FlatpakRef>,
    fp_unused: Vec<usize>,
    snaps: Vec<snap::SnapInfo>,
    apps: Vec<App>,
    origin: Vec<Origin>,
    keys: Vec<userdata::AppKeys>,
    history: apt::DpkgHistory,
    protect: ProtectCtx,
}

#[derive(Default)]
struct ManualApp {
    source: Option<Source>,
    display_name: String,
    summary: String,
    exec: Option<String>,
    location: PathBuf,
    desktop_files: Vec<String>,
    wm_class: Option<String>,
    desktop_ids: Vec<String>,
    gui: bool,
}

fn file_name(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn slug(s: &str) -> String {
    let mut out: String =
        s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '-' }).collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    out.trim_matches('-').chars().take(64).collect()
}

/// Dock favourites (GNOME Shell). Empty in fixture mode or if unavailable.
pub fn dock_favorites(env: &Env) -> Vec<String> {
    if env.fixture {
        return Vec::new();
    }
    let out = updates::run_timeout(
        std::process::Command::new("gsettings").args(["get", "org.gnome.shell", "favorite-apps"]),
        std::time::Duration::from_secs(3),
    );
    out.map(|s| {
        s.trim()
            .trim_start_matches("@as ")
            .trim_matches(|c| c == '[' || c == ']')
            .split(',')
            .map(|x| x.trim().trim_matches('\'').to_string())
            .filter(|x| !x.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

fn timing(label: &str, t: &Instant) {
    if std::env::var_os("SLENS_TIMING").is_some() {
        eprintln!("timing {label}: {} ms", t.elapsed().as_millis());
    }
}

fn phase1(env: &Env, cfg: &Config, prev: &HashMap<String, App>) -> Result<Inventory> {
    let t_now = now();
    let tt = Instant::now();
    let apt = apt::load(env)?;
    timing("apt.load", &tt);
    let history = apt::dpkg_history(env, &apt.native_arch);
    timing("dpkg_history", &tt);
    let protect = ProtectCtx::from_packages(&apt.pkgs, cfg.protected.clone());
    let graph = DepGraph::new(&apt.pkgs);
    let n = apt.pkgs.len();

    let sys_closure =
        graph.reachable(graph.indices_of(["pop-desktop", "ubuntu-desktop", "ubuntu-desktop-minimal", "ubuntu-minimal"]), true);
    let kernel_keep = apt_kept_kernel_versions(&apt.pkgs, &protect.running_kernel);
    let roots: Vec<usize> = (0..n)
        .filter(|&i| {
            let p = &apt.pkgs[i];
            !apt.auto[i]
                || p.essential
                || protect.apt_reason(&p.name).is_some()
                || (is_versioned_kernel_pkg(&p.name) && kernel_keep.iter().any(|v| p.name.contains(v.as_str())))
        })
        .collect();
    let kept = graph.reachable(roots, false);

    // Desktop entries first: they tell us which paths we need owners for.
    let fav_thread = {
        let env2 = env.clone();
        std::thread::spawn(move || dock_favorites(&env2))
    };
    let desktops = desktop::scan(env);
    let mut wanted: HashSet<&str> = HashSet::with_capacity(desktops.len() * 2);
    for d in &desktops {
        wanted.insert(d.logical.as_str());
        if let Some(e) = &d.exec_bin {
            wanted.insert(e.as_str());
        }
    }

    // One pass over all package files: owners of wanted paths + per-package flags.
    let mut owner: HashMap<&str, usize> = HashMap::with_capacity(wanted.len());
    let mut opt_owned: HashSet<String> = HashSet::new();
    let mut has_service = vec![false; n];
    let mut has_bin = vec![false; n];
    let mut pkg_desktops: Vec<Vec<String>> = vec![Vec::new(); n];
    for (i, files) in apt.files.iter().enumerate() {
        for f in files {
            if wanted.contains(f.as_str()) {
                owner.entry(f.as_str()).or_insert(i);
            }
            if let Some(rest) = f.strip_prefix("/opt/") {
                if let Some(top) = rest.split('/').next()
                    && !top.is_empty()
                    && !opt_owned.contains(top)
                {
                    opt_owned.insert(top.to_string());
                }
            } else if let Some(rest) = f.strip_prefix("/lib/systemd/system/").or_else(|| f.strip_prefix("/usr/lib/systemd/system/")) {
                if rest.ends_with(".service") && !rest.contains('/') {
                    has_service[i] = true;
                }
            } else if f.starts_with("/usr/share/applications/") && f.ends_with(".desktop") {
                pkg_desktops[i].push(f.clone());
            } else if !has_bin[i] && apt::is_bin_path(f) {
                has_bin[i] = true;
            }
        }
    }
    timing("owner maps", &tt);
    let fp = flatpak::list(env);
    timing("flatpak", &tt);
    let fp_unused = flatpak::unused_runtimes(&fp);
    let fp_by_id: HashMap<&str, usize> =
        fp.iter().enumerate().filter(|(_, r)| r.kind == flatpak::RefKind::App).map(|(i, r)| (r.id.as_str(), i)).collect();
    let snaps = snap::list(env);
    timing("snap", &tt);
    let favorites = fav_thread.join().unwrap_or_default();
    timing("favorites", &tt);
    let desktop_dir = env.home.join("Desktop");

    // Attribute desktop entries.
    let mut apt_desk: Vec<Vec<&desktop::DesktopEntry>> = vec![Vec::new(); n];
    let mut fp_desk: HashMap<usize, Vec<&desktop::DesktopEntry>> = HashMap::new();
    let mut snap_desk: HashMap<String, Vec<&desktop::DesktopEntry>> = HashMap::new();
    let mut manual: BTreeMap<String, ManualApp> = BTreeMap::new();
    let system_ids: HashMap<&str, &desktop::DesktopEntry> =
        desktops.iter().filter(|d| d.dir_kind == desktop::DirKind::System).map(|d| (d.id.as_str(), d)).collect();
    let mut user_override: HashMap<String, String> = HashMap::new();

    for d in &desktops {
        match d.dir_kind {
            desktop::DirKind::Flatpak => {
                let id = d.flatpak_id.clone().unwrap_or_else(|| d.id.clone());
                if let Some(&i) = fp_by_id.get(id.as_str()) {
                    fp_desk.entry(i).or_default().push(d);
                }
                continue;
            }
            desktop::DirKind::Snap => {
                let name = d.snap_name.clone().unwrap_or_else(|| d.id.split('_').next().unwrap_or("").to_string());
                snap_desk.entry(name).or_default().push(d);
                continue;
            }
            desktop::DirKind::System => {
                if let Some(&i) = owner.get(d.logical.as_str()) {
                    apt_desk[i].push(d);
                    continue;
                }
            }
            desktop::DirKind::User => {
                if system_ids.contains_key(d.id.as_str()) {
                    user_override.insert(d.id.clone(), d.logical.clone());
                    continue;
                }
            }
        }
        if !d.is_application {
            continue;
        }
        // Unowned entry: resolve by executable.
        if let Some(fid) = &d.flatpak_id
            && let Some(&i) = fp_by_id.get(fid.as_str())
        {
            fp_desk.entry(i).or_default().push(d);
            continue;
        }
        let Some(exec) = d.exec_bin.clone() else {
            continue;
        };
        if let Some(&i) = owner.get(exec.as_str())
            && !exec.starts_with("/usr/bin/flatpak")
            && !exec.starts_with("/usr/bin/snap")
        {
            apt_desk[i].push(d);
            continue;
        }
        let real = if exec.starts_with(&*env.home.to_string_lossy()) { PathBuf::from(&exec) } else { env.sys(&exec) };
        let (key, source, location) = if desktop::is_appimage(&real) {
            (format!("appimage:{}", &sha256_hex(exec.as_bytes())[..12]), Source::Appimage, real.clone())
        } else if let Some(rest) = exec.strip_prefix("/opt/") {
            let top = rest.split('/').next().unwrap_or("").to_string();
            if opt_owned.contains(&top) {
                continue;
            }
            (format!("manual:opt-{}", slug(&top)), Source::Manual, env.sys(&format!("/opt/{top}")))
        } else {
            let home_s = env.home.to_string_lossy().into_owned();
            let loc = if !real.exists() {
                PathBuf::new()
            } else if let Some(rest) = exec.strip_prefix(&format!("{home_s}/.local/share/")) {
                env.home.join(".local/share").join(rest.split('/').next().unwrap_or(""))
            } else {
                let parent = real.parent().map(Path::to_path_buf).unwrap_or_else(|| real.clone());
                let pn = parent.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let shared_dirs = [
                    env.sys("/usr/bin"),
                    env.sys("/usr/local/bin"),
                    env.sys("/bin"),
                    env.sys("/usr/games"),
                    env.sys("/tmp"),
                    env.home.join(".local/bin"),
                    env.home.join("bin"),
                    env.home.clone(),
                    env.home.join("Downloads"),
                    env.home.join("Desktop"),
                ];
                if shared_dirs.contains(&parent) {
                    real.clone()
                } else if pn == "bin" {
                    parent.parent().map(Path::to_path_buf).unwrap_or(parent)
                } else {
                    parent
                }
            };
            (format!("manual:{}", slug(&d.id)), Source::Manual, loc)
        };
        let m = manual.entry(key).or_default();
        m.source = Some(source);
        if m.display_name.is_empty() {
            m.display_name = d.name.clone();
            m.summary = d.comment.clone();
        }
        m.exec = Some(exec.clone());
        m.location = location;
        m.desktop_files.push(d.logical.clone());
        m.desktop_ids.push(d.id.clone());
        if d.wm_class.is_some() {
            m.wm_class = d.wm_class.clone();
        }
        m.gui |= d.visible();
    }

    // /opt directories not owned by any package.
    if let Ok(rd) = std::fs::read_dir(env.sys("/opt")) {
        for e in rd.flatten() {
            let top = e.file_name().to_string_lossy().into_owned();
            if opt_owned.contains(&top) || !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let key = format!("manual:opt-{}", slug(&top));
            let m = manual.entry(key).or_default();
            if m.source.is_none() {
                m.source = Some(Source::Manual);
                m.display_name = top.clone();
                m.summary = format!("Unpackaged software in /opt/{top}");
                m.location = e.path();
            }
        }
    }
    // ~/.local/bin and ~/Applications: AppImages and big ELF binaries.
    for dir in [env.home.join(".local/bin"), env.home.join("Applications")] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            if !md.is_file() {
                continue;
            }
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let ps = p.to_string_lossy().into_owned();
            let appimage = desktop::is_appimage(&p);
            if !appimage && !(md.len() >= 1024 * 1024 && desktop::is_elf(&p)) {
                continue;
            }
            if manual.values().any(|m| m.exec.as_deref() == Some(ps.as_str())) {
                continue;
            }
            let (key, source) = if appimage {
                (format!("appimage:{}", &sha256_hex(ps.as_bytes())[..12]), Source::Appimage)
            } else {
                (format!("manual:bin-{}", slug(&name)), Source::Manual)
            };
            let m = manual.entry(key).or_default();
            m.source = Some(source);
            m.display_name = name.trim_end_matches(".AppImage").trim_end_matches(".appimage").to_string();
            m.summary = if appimage { "AppImage".into() } else { format!("Binary in {}", dir.display()) };
            m.exec = Some(ps.clone());
            m.location = p.clone();
        }
    }

    // ---- Build App records ----
    let mut apps: Vec<App> = Vec::with_capacity(n + fp.len() + snaps.len() + manual.len());
    let mut origin: Vec<Origin> = Vec::with_capacity(apps.capacity());
    let mut keys: Vec<userdata::AppKeys> = Vec::with_capacity(apps.capacity());
    let fav_set: HashSet<&str> = favorites.iter().map(String::as_str).collect();
    let shortcut_for = |ids: &[String]| -> bool {
        ids.iter().any(|id| fav_set.contains(format!("{id}.desktop").as_str()) || desktop_dir.join(format!("{id}.desktop")).exists())
    };

    for i in 0..n {
        let p = &apt.pkgs[i];
        let key = &apt.keys[i];
        let id = format!("apt:{key}");
        let desks = &apt_desk[i];
        let visible: Vec<&&desktop::DesktopEntry> = desks.iter().filter(|d| d.visible()).collect();
        let gui = !visible.is_empty();
        let mut desktop_files: Vec<String> = desks.iter().map(|d| d.logical.clone()).collect();
        for f in &pkg_desktops[i] {
            if !desktop_files.contains(f) {
                desktop_files.push(f.clone());
            }
        }
        let ids: Vec<String> = desks.iter().map(|d| d.id.clone()).collect();
        for idd in &ids {
            if let Some(o) = user_override.get(idd)
                && !desktop_files.contains(o)
            {
                desktop_files.push(o.clone());
            }
        }
        let exec = visible.iter().find_map(|d| d.exec_bin.clone().filter(|e| owner.get(e.as_str()) == Some(&i))).or_else(|| {
            if !has_bin[i] {
                return None;
            }
            let own = format!("/usr/bin/{}", p.name);
            apt.files[i].iter().find(|f| **f == own).or_else(|| apt.files[i].iter().find(|f| apt::is_bin_path(f))).cloned()
        });
        let lib_dir = format!("/usr/lib/{}", p.name);
        let share_dir = format!("/usr/share/{}", p.name);
        let location = apt.files[i]
            .iter()
            .find_map(|f| {
                let rest = f.strip_prefix("/opt/")?;
                let top = rest.split('/').next()?;
                (!top.is_empty()).then(|| format!("/opt/{top}"))
            })
            .or_else(|| apt.files[i].iter().find(|f| **f == lib_dir).cloned())
            .or_else(|| apt.files[i].iter().find(|f| **f == share_dir).cloned())
            .or_else(|| exec.as_ref().and_then(|e| Path::new(e).parent().map(|x| x.to_string_lossy().into_owned())));
        let display_name = visible.first().map(|d| d.name.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| p.name.clone());
        let kind = if gui { "app" } else { "package" };
        let orphan = apt.auto[i] && !kept[i];
        let tags = static_tags(&TagInput {
            source: Source::Apt,
            name: &p.name,
            section: &p.section,
            priority: &p.priority,
            essential: p.essential || p.protected_field,
            auto: apt.auto[i],
            orphan,
            system_closure: sys_closure[i],
            service: has_service[i],
            gui,
            bin: has_bin[i],
            kind,
        });
        let (installed_at, installed_src) = match history.installed.get(key) {
            Some(t) => (Some(*t), Some("dpkg_log".to_string())),
            None if apt.list_meta[i].0 > 0 => (Some(apt.list_meta[i].0), Some("list_mtime".to_string())),
            None => (None, None),
        };
        let reason = protect.apt_reason(&p.name);
        let fpv = format!("{}|{}|{}", p.version, apt.list_meta[i].0, apt.list_meta[i].1);
        let wm: Vec<String> = desks.iter().filter_map(|d| d.wm_class.clone()).collect();
        keys.push(userdata::keys_for(&p.name, &display_name, &ids, &wm, exec.as_deref(), tags.iter().any(|t| t == "library")));
        apps.push(App {
            id,
            source: Source::Apt,
            name: clean_ident(key),
            display_name: clean_text(&display_name, NAME_MAX),
            version: clean_text(&p.version, NAME_MAX),
            summary: clean_text(&p.summary, SUMMARY_MAX),
            tags,
            installed_size_est: p.installed_size_kib.map(|k| k * 1024),
            installed_at,
            installed_at_source: installed_src,
            is_manual: !apt.auto[i],
            is_orphan: orphan,
            protected: reason.is_some(),
            protected_reason: reason,
            desktop_files: desktop_files.iter().map(|s| clean_path(s)).collect(),
            has_shortcut: shortcut_for(&ids),
            kind: kind.into(),
            section: Some(clean_text(&p.section, 64)).filter(|s| !s.is_empty()),
            priority: Some(clean_text(&p.priority, 32)).filter(|s| !s.is_empty()),
            exec: exec.map(|e| clean_path(&e)),
            location: location.map(|l| clean_path(&l)),
            scanned_at: Some(t_now),
            fp: fpv,
            ..Default::default()
        });
        origin.push(Origin::Apt(i));
    }

    for (i, r) in fp.iter().enumerate() {
        let desks = fp_desk.get(&i).cloned().unwrap_or_default();
        let is_app = r.kind == flatpak::RefKind::App;
        let gui = is_app && desks.iter().any(|d| d.visible());
        let kind = if is_app { "app" } else { "runtime" };
        let display = if is_app {
            r.name
                .clone()
                .or_else(|| desks.first().map(|d| d.name.clone()))
                .unwrap_or_else(|| r.id.rsplit('.').next().unwrap_or(&r.id).to_string())
        } else {
            let inst = if r.installation == "user" { " (user)" } else { "" };
            format!("{} {}{inst}", r.id, r.branch)
        };
        let ids: Vec<String> = desks.iter().map(|d| d.id.clone()).collect();
        let mut desktop_files: Vec<String> = desks.iter().map(|d| d.logical.clone()).collect();
        if desktop_files.is_empty() {
            desktop_files = r.desktop_files.iter().map(|p| env.logical(Path::new(p))).collect();
        }
        let tags = static_tags(&TagInput {
            source: Source::Flatpak,
            name: &r.id,
            section: "",
            priority: "",
            essential: false,
            auto: false,
            orphan: false,
            system_closure: false,
            service: false,
            gui,
            bin: false,
            kind,
        });
        let active_target = std::fs::read_link(&r.active).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        keys.push(userdata::AppKeys { flatpak_id: is_app.then(|| r.id.clone()), skip: !is_app, ..Default::default() });
        apps.push(App {
            id: clean_ident(&r.app_id()),
            source: Source::Flatpak,
            name: clean_ident(&r.id),
            display_name: clean_text(&display, NAME_MAX),
            version: clean_text(r.version.as_deref().unwrap_or(&r.branch), NAME_MAX),
            summary: clean_text(r.summary.as_deref().unwrap_or(""), SUMMARY_MAX),
            tags,
            installed_at: r.deployed_at,
            installed_at_source: r.deployed_at.map(|_| "dir_mtime".to_string()),
            is_manual: is_app,
            desktop_files,
            has_shortcut: shortcut_for(&ids),
            kind: kind.into(),
            section: Some(format!("{}/{}", r.installation, r.branch)),
            location: Some(clean_path(&r.dir.to_string_lossy())),
            scanned_at: Some(t_now),
            fp: format!("{}|{}", active_target, r.deployed_at.unwrap_or(0)),
            ..Default::default()
        });
        origin.push(Origin::Flatpak(i));
    }

    for (i, s) in snaps.iter().enumerate() {
        let desks = snap_desk.get(&s.name).cloned().unwrap_or_default();
        let kind = if matches!(s.snap_type.as_str(), "base" | "os" | "snapd" | "core") { "base" } else { "app" };
        let gui = desks.iter().any(|d| d.visible());
        let ids: Vec<String> = desks.iter().map(|d| d.id.clone()).collect();
        let tags = static_tags(&TagInput {
            source: Source::Snap,
            name: &s.name,
            section: "",
            priority: "",
            essential: false,
            auto: false,
            orphan: false,
            system_closure: false,
            service: false,
            gui,
            bin: false,
            kind,
        });
        let reason = protect.snap_reason(&s.name);
        let cur_mtime = s.revisions.iter().find(|r| Some(&r.revision) == s.current.as_ref()).map(|r| r.mtime);
        keys.push(userdata::AppKeys { snap_name: Some(s.name.clone()), ..Default::default() });
        apps.push(App {
            id: format!("snap:{}", clean_ident(&s.name)),
            source: Source::Snap,
            name: clean_ident(&s.name),
            display_name: clean_text(desks.first().map(|d| d.name.as_str()).unwrap_or(&s.name), NAME_MAX),
            version: clean_text(&s.version, NAME_MAX),
            summary: clean_text(&s.summary, SUMMARY_MAX),
            tags,
            installed_at: cur_mtime,
            installed_at_source: cur_mtime.map(|_| "file_mtime".to_string()),
            is_manual: kind == "app",
            protected: reason.is_some(),
            protected_reason: reason,
            desktop_files: desks.iter().map(|d| d.logical.clone()).collect(),
            has_shortcut: shortcut_for(&ids),
            kind: kind.into(),
            section: Some(format!("revision {}", s.current.clone().unwrap_or_default())),
            location: Some(env.logical(&env.sys(&format!("/snap/{}/current", s.name)))),
            scanned_at: Some(t_now),
            fp: s.revisions.iter().map(|r| format!("{}:{}", r.revision, r.bytes)).collect::<Vec<_>>().join(","),
            ..Default::default()
        });
        origin.push(Origin::Snap(i));
    }

    for (key, m) in manual {
        let source = m.source.unwrap_or(Source::Manual);
        let tags = static_tags(&TagInput {
            source,
            name: &key,
            section: "",
            priority: "",
            essential: false,
            auto: false,
            orphan: false,
            system_closure: false,
            service: false,
            gui: m.gui,
            bin: !m.gui && m.exec.is_some(),
            kind: "app",
        });
        let md = std::fs::metadata(&m.location).ok();
        let mtime = md.as_ref().map(|x| x.mtime());
        let name = key.split_once(':').map(|x| x.1.to_string()).unwrap_or_default();
        let wm: Vec<String> = m.wm_class.iter().cloned().collect();
        keys.push(userdata::keys_for(&name, &m.display_name, &m.desktop_ids, &wm, m.exec.as_deref(), false));
        apps.push(App {
            id: key.clone(),
            source,
            name: clean_ident(&name),
            display_name: clean_text(&m.display_name, NAME_MAX),
            version: String::new(),
            summary: clean_text(&m.summary, SUMMARY_MAX),
            tags,
            installed_at: mtime,
            installed_at_source: mtime.map(|_| "file_mtime".to_string()),
            is_manual: true,
            desktop_files: m.desktop_files.clone(),
            has_shortcut: shortcut_for(&m.desktop_ids),
            kind: "app".into(),
            exec: m.exec.as_deref().map(clean_path),
            location: (!m.location.as_os_str().is_empty()).then(|| clean_path(&m.location.to_string_lossy())),
            scanned_at: Some(t_now),
            fp: format!("{}|{}", mtime.unwrap_or(0), md.map(|x| x.len()).unwrap_or(0)),
            ..Default::default()
        });
        origin.push(Origin::Manual { location: m.location });
    }

    timing("build apps", &tt);
    // Carry over measurements and first-seen from the previous scan.
    for a in apps.iter_mut() {
        if let Some(p) = prev.get(&a.id) {
            a.first_seen_at = p.first_seen_at.or(Some(t_now));
            a.user_data_size = p.user_data_size;
            a.cache_size = p.cache_size;
            a.data_paths = p.data_paths.clone();
            a.last_used_at = p.last_used_at;
            a.last_used_source = p.last_used_source.clone();
            if p.fp == a.fp {
                a.size_on_disk = p.size_on_disk;
                a.sized_at = p.sized_at;
            }
        } else {
            a.first_seen_at = Some(t_now);
        }
    }

    Ok(Inventory { apt, fp, fp_unused, snaps, apps, origin, keys, history, protect })
}

/// APT::VersionedKernelPackages emulation: apt never autoremoves the running
/// kernel and the two newest installed ones. Returns version cores like
/// `6.8.0-31` (flavour suffix stripped).
fn apt_kept_kernel_versions(pkgs: &[crate::dpkg::DpkgPackage], running: &str) -> Vec<String> {
    let core = |rel: &str| -> String {
        let mut parts: Vec<&str> = rel.split('-').collect();
        if parts.len() > 2 && parts.last().is_some_and(|l| l.chars().all(|c| c.is_ascii_alphabetic())) {
            parts.pop();
        }
        parts.join("-")
    };
    let mut rels: Vec<String> = pkgs
        .iter()
        .filter(|p| p.installed && p.name.starts_with("linux-image-"))
        .filter_map(|p| crate::protected::kernel_pkg_release(&p.name).map(str::to_string))
        .collect();
    rels.sort_by_key(|r| std::cmp::Reverse(crate::protected::version_key(r)));
    rels.dedup();
    let mut keep: Vec<String> = rels.iter().take(2).map(|r| core(r)).collect();
    if !running.is_empty() {
        keep.push(core(running));
    }
    keep.sort();
    keep.dedup();
    keep
}

fn is_versioned_kernel_pkg(name: &str) -> bool {
    name.starts_with("linux-") || name.ends_with("-modules") || name.ends_with("-kernel")
}

fn checkpoint(store: &mut Store, apps: &[App]) -> Result<()> {
    store.replace_apps(apps)
}

/// Run a scan and update the DB + snapshot.
pub fn run(env: &Env, cfg: &Config, opts: &ScanOptions) -> Result<ScanReport> {
    crate::util::init_pool();
    let t0 = Instant::now();
    let progress = opts.progress;
    let mut store = Store::open_rw(env)?;
    let mut report = ScanReport { scope: opts.scope.as_str().into(), ..Default::default() };
    let prev: HashMap<String, App> = store.load_apps()?.into_iter().map(|a| (a.id.clone(), a)).collect();
    let first_run = prev.is_empty();
    let dev_only = opts.scope == Scope::Dev;
    let do_dirs = !dev_only && (matches!(opts.scope, Scope::Dirs | Scope::All) || store.meta_get("dirs_at").is_none());
    let do_updates = matches!(opts.scope, Scope::Updates | Scope::All);
    let do_apps = !dev_only && (!matches!(opts.scope, Scope::Updates) || first_run);

    if do_apps || do_dirs {
        progress(&Progress { phase: "metadata".into(), done: 0, total: 1, message: "Reading package databases".into() });
        let fp_before = fingerprint(env);
        let mut inv = phase1(env, cfg, &prev)?;
        report.phase1_ms = t0.elapsed().as_millis() as u64;
        report.apps = inv.apps.len();
        apply_updates(&store, &mut inv.apps);
        let tw = Instant::now();
        checkpoint(&mut store, &inv.apps)?;
        timing("db write", &tw);
        store.meta_set("apps_at", &now().to_string())?;
        store.meta_set("fp", &fp_before)?;
        store.meta_set("running_kernel", &inv.protect.running_kernel)?;
        progress(&Progress { phase: "metadata".into(), done: 1, total: 1, message: format!("{} apps listed", inv.apps.len()) });

        // ---- Phase 2: sizes ----
        let t2 = Instant::now();
        let need: Vec<usize> = (0..inv.apps.len()).filter(|&i| opts.full || inv.apps[i].size_on_disk.is_none()).collect();
        report.reused = inv.apps.len() - need.len();
        report.measured = need.len();
        let total = need.len() as u64;
        let apt_need: Vec<usize> = need.iter().filter_map(|&i| if let Origin::Apt(p) = inv.origin[i] { Some(p) } else { None }).collect();
        let apt_app_idx: HashMap<usize, usize> =
            inv.origin.iter().enumerate().filter_map(|(ai, o)| if let Origin::Apt(p) = o { Some((*p, ai)) } else { None }).collect();
        let mut done = 0u64;
        let mut last_ck = Instant::now();
        let ts = now();
        let mut exe_rows: Vec<(String, String)> = Vec::new();
        let mut measured_ids: Vec<String> = Vec::new();
        for chunk in apt_need.chunks(250) {
            let res = apt::measure(env, &inv.apt, chunk);
            for (p, s) in res {
                let ai = apt_app_idx[&p];
                let a = &mut inv.apps[ai];
                a.size_on_disk = Some(s.bytes);
                a.sized_at = Some(ts);
                report.files_statted += s.files;
                measured_ids.push(a.id.clone());
                for e in s.exe_files {
                    exe_rows.push((e, a.id.clone()));
                }
            }
            done += chunk.len() as u64;
            progress(&Progress { phase: "sizes".into(), done, total, message: "Measuring package files".into() });
            if last_ck.elapsed().as_millis() > 1500 {
                checkpoint(&mut store, &inv.apps)?;
                last_ck = Instant::now();
            }
        }
        // Flatpak, snap, manual.
        let seen = InodeSet::default();
        let others: Vec<usize> = need.iter().copied().filter(|&i| !matches!(inv.origin[i], Origin::Apt(_))).collect();
        let sizes: Vec<(usize, u64)> = others
            .par_iter()
            .map(|&i| {
                let b = match &inv.origin[i] {
                    Origin::Flatpak(f) => du(&inv.fp[*f].dir, &seen).bytes,
                    Origin::Snap(s) => inv.snaps[*s].total_bytes(),
                    Origin::Manual { location } if !location.as_os_str().is_empty() => du(location, &seen).bytes,
                    Origin::Manual { .. } => 0,
                    Origin::Apt(_) => 0,
                };
                (i, b)
            })
            .collect();
        for (i, b) in sizes {
            inv.apps[i].size_on_disk = Some(b);
            inv.apps[i].sized_at = Some(ts);
            if matches!(inv.origin[i], Origin::Manual { .. })
                && let Some(e) = &inv.apps[i].exec
            {
                exe_rows.push((e.clone(), inv.apps[i].id.clone()));
                measured_ids.push(inv.apps[i].id.clone());
            }
        }
        done = total;
        progress(&Progress { phase: "sizes".into(), done, total, message: "Sizes done".into() });
        store.replace_exe_for(&measured_ids, &exe_rows)?;
        report.sizes_ms = t2.elapsed().as_millis() as u64;
        checkpoint(&mut store, &inv.apps)?;
        store.meta_set("sizes_at", &now().to_string())?;

        // ---- Dirs ----
        if do_dirs {
            let t3 = Instant::now();
            progress(&Progress { phase: "dirs".into(), done: 0, total: 1, message: "Measuring user data".into() });
            let user_dirs = scan_dirs(env, cfg, &mut inv);
            report.user_dirs = user_dirs.len();
            let ri = reclaim::ReclaimInput {
                env,
                cfg,
                apps: &inv.apps,
                fp_refs: &inv.fp,
                fp_unused: &inv.fp_unused,
                snaps: &inv.snaps,
                user_dirs: &user_dirs,
                removed_pkgs: &inv.history.removed,
                running_kernel: &inv.protect.running_kernel,
                newest_kernel: inv.protect.newest_kernel.as_deref(),
            };
            let rec = reclaim::scan(&ri);
            report.reclaimable_bytes = rec.iter().map(|r| r.bytes).sum();
            store.replace_reclaimable(&rec)?;
            store.replace_user_dirs(&user_dirs)?;
            checkpoint(&mut store, &inv.apps)?;
            store.meta_set("dirs_at", &now().to_string())?;
            report.dirs_ms = t3.elapsed().as_millis() as u64;
            progress(&Progress { phase: "dirs".into(), done: 1, total: 1, message: "User data measured".into() });
        }
    }

    if do_updates {
        let t4 = Instant::now();
        progress(&Progress { phase: "updates".into(), done: 0, total: 1, message: "Checking for updates".into() });
        let ups = updates::check(env, cfg.check_updates_network);
        report.updates = ups.len();
        store.replace_updates(&ups)?;
        let mut apps = store.load_apps()?;
        apply_updates(&store, &mut apps);
        checkpoint(&mut store, &apps)?;
        store.meta_set("updates_at", &now().to_string())?;
        report.updates_ms = t4.elapsed().as_millis() as u64;
        progress(&Progress { phase: "updates".into(), done: 1, total: 1, message: format!("{} updates", ups.len()) });
    }
    if matches!(opts.scope, Scope::Dev | Scope::All) {
        crate::dev::scan_into(env, cfg, &mut store, progress, &mut report)?;
    }

    report.duration_ms = t0.elapsed().as_millis() as u64;
    store.meta_set("last_duration_ms", &report.duration_ms.to_string())?;
    store.meta_set("last_scope", opts.scope.as_str())?;
    store.meta_set("last_report", &serde_json::to_string(&report)?)?;
    crate::snapshot::write(env, cfg, &store)?;
    progress(&Progress { phase: "done".into(), done: 1, total: 1, message: format!("Scan finished in {} ms", report.duration_ms) });
    Ok(report)
}

fn apply_updates(store: &Store, apps: &mut [App]) {
    let ups: HashMap<String, String> = store.load_updates().unwrap_or_default().into_iter().map(|u| (u.app_id, u.new_version)).collect();
    for a in apps.iter_mut() {
        match ups.get(&a.id) {
            Some(v) => {
                a.update_available = true;
                a.new_version = Some(v.clone());
            }
            None => {
                a.update_available = false;
                a.new_version = None;
            }
        }
    }
}

/// Measure user data, attribute it, and compute last-used heuristics.
fn scan_dirs(env: &Env, _cfg: &Config, inv: &mut Inventory) -> Vec<UserDir> {
    let cands = userdata::candidates(env);
    let seen = InodeSet::default();
    let stats: Vec<crate::util::DuStats> = cands.par_iter().map(|c| du(&c.path, &seen)).collect();
    let assigns = userdata::assign(&inv.keys, &cands);
    let mut by_app: HashMap<usize, Vec<&userdata::Assignment>> = HashMap::new();
    let mut cand_owner: HashMap<usize, (usize, Confidence)> = HashMap::new();
    for a in &assigns {
        by_app.entry(a.app).or_default().push(a);
        cand_owner.insert(a.cand, (a.app, a.confidence));
    }
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let atime_ok = crate::util::atime_mode(&mounts, &env.sys("/usr/bin").to_string_lossy()) != "noatime";
    let recent = userdata::recently_used(env);

    // Fresh atime of bin files for apt packages (cheap: bin files only).
    let bin_atime: Vec<i64> = if atime_ok {
        inv.apt
            .files
            .par_iter()
            .map(|files| {
                files
                    .iter()
                    .filter(|f| apt::is_bin_path(f))
                    .filter_map(|f| std::fs::symlink_metadata(env.sys(f)).ok())
                    .filter(|m| m.is_file())
                    .map(|m| m.atime())
                    .max()
                    .unwrap_or(0)
            })
            .collect()
    } else {
        Vec::new()
    };

    for (ai, app) in inv.apps.iter_mut().enumerate() {
        let mut paths = Vec::new();
        let (mut data, mut cache) = (0u64, 0u64);
        let mut newest_data: i64 = 0;
        if let Some(list) = by_app.get(&ai) {
            for a in list {
                let c = &cands[a.cand];
                let s = stats[a.cand];
                if a.confidence >= Confidence::Medium {
                    if c.kind.is_cache() {
                        cache += s.bytes;
                    } else {
                        data += s.bytes;
                        newest_data = newest_data.max(s.newest_mtime);
                    }
                }
                paths.push(DataPath {
                    path: clean_path(&c.path.to_string_lossy()),
                    kind: c.kind,
                    bytes: s.bytes,
                    confidence: a.confidence,
                    reason: a.reason.clone(),
                    newest_mtime: (s.newest_mtime > 0).then_some(s.newest_mtime),
                });
            }
        }
        // Flatpak: ~/.var/app/<id>/cache counts as cache.
        if app.source() == Source::Flatpak
            && let Some(p) = paths.iter().find(|p| p.kind == DataKind::FlatpakData)
        {
            let c = du(&Path::new(&p.path).join("cache"), &seen).bytes;
            cache += c;
            data = data.saturating_sub(c);
        }
        paths.sort_by_key(|a| std::cmp::Reverse(a.bytes));
        app.data_paths = paths;
        app.user_data_size = data;
        app.cache_size = cache;

        // Last-used heuristics: newest of the available weak signals.
        let mut best: Option<(i64, &str)> = None;
        let mut consider = |t: i64, src: &'static str| {
            if t > 0 && best.is_none_or(|(b, _)| t > b) {
                best = Some((t, src));
            }
        };
        if let Origin::Apt(p) = inv.origin[ai]
            && atime_ok
            && let Some(t) = bin_atime.get(p)
        {
            consider(*t, "atime");
        }
        let mut rk: Vec<String> = vec![app.name.to_lowercase(), app.display_name.to_lowercase()];
        if let Some(e) = &app.exec {
            rk.push(file_name(e).to_lowercase());
        }
        for d in &app.desktop_files {
            rk.push(file_name(d).trim_end_matches(".desktop").to_lowercase());
        }
        for k in rk {
            if let Some(t) = recent.get(&k) {
                consider(*t, "recent_files");
            }
        }
        if newest_data > 0 {
            consider(newest_data, "data_mtime");
        }
        if let Some((t, s)) = best {
            app.last_used_at = Some(t);
            app.last_used_source = Some(s.to_string());
        } else {
            app.last_used_at = None;
            app.last_used_source = None;
        }
    }

    cands
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let owner = cand_owner.get(&i);
            UserDir {
                path: clean_path(&c.path.to_string_lossy()),
                bytes: stats[i].bytes,
                kind: c.kind,
                app_id: owner.map(|(a, _)| inv.apps[*a].id.clone()),
                confidence: owner.map(|(_, c)| *c),
            }
        })
        .collect()
}
