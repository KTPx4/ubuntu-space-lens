//! Map a running process to an app id: the tracker's resolver, shared with
//! the RAM view. Uses the `exe_index` table plus Flatpak cgroups, snap paths,
//! `$APPIMAGE`, interpreter script paths and install-dir prefixes (D-08).

use crate::model::Source;
use crate::store::Store;
use crate::util::sha256_hex;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

const INTERPRETERS: &[&str] = &["python", "perl", "ruby", "node", "bash", "sh", "dash", "zsh", "java", "lua", "php", "gjs"];

/// What is known about a process before resolving. Only `cgroup` and `exe`
/// are needed up front; `cmdline` and `environ` are read lazily from `proc`.
pub struct ProcInfo<'a> {
    /// `/proc/<pid>` (or a fixture directory).
    pub proc: &'a Path,
    pub cgroup: &'a str,
    /// Executable path without ` (deleted)`; `None` when `/proc/<pid>/exe` is unreadable.
    pub exe: Option<&'a str>,
}

pub struct Resolver {
    cache: HashMap<String, Option<String>>,
    /// (directory prefix, app id) for manual/AppImage apps.
    prefixes: Vec<(String, String)>,
    flatpak_ids: HashSet<String>,
    /// app id -> display name (for the RAM view).
    names: HashMap<String, String>,
    loaded: Option<Instant>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    pub fn new() -> Self {
        Resolver {
            cache: HashMap::new(),
            prefixes: Vec::new(),
            flatpak_ids: HashSet::new(),
            names: HashMap::new(),
            loaded: None,
        }
    }

    /// Reload app lists if older than `max_age` (or never loaded).
    pub fn needs_reload(&self, max_age: Duration) -> bool {
        self.loaded.is_none_or(|t| t.elapsed() > max_age)
    }

    pub fn reload(&mut self, store: &Store) {
        self.cache.clear();
        self.prefixes.clear();
        self.flatpak_ids.clear();
        self.names.clear();
        if let Ok(apps) = store.load_apps() {
            for a in apps {
                if !a.display_name.is_empty() {
                    self.names.insert(a.id.clone(), a.display_name.clone());
                }
                match a.source() {
                    Source::Manual | Source::Appimage => {
                        if let Some(l) = a.location.filter(|l| Path::new(l).is_dir()) {
                            self.prefixes.push((format!("{}/", l.trim_end_matches('/')), a.id.clone()));
                        }
                    }
                    Source::Flatpak => {
                        self.flatpak_ids.insert(a.id.clone());
                    }
                    _ => {}
                }
            }
        }
        self.prefixes.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        self.loaded = Some(Instant::now());
    }

    /// Display name of an app id, when the cache knows it.
    pub fn name(&self, id: &str) -> Option<&str> {
        self.names.get(id).map(String::as_str)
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

    /// Resolve a live pid (reads `/proc/<pid>` itself). Used by the tracker.
    pub fn resolve(&mut self, store: &Store, pid: u32) -> Option<String> {
        let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
        let cg = std::fs::read_to_string(proc.join("cgroup")).unwrap_or_default();
        let exe = read_exe(&proc);
        self.resolve_info(store, &ProcInfo { proc: &proc, cgroup: &cg, exe: exe.as_deref() })
    }

    /// Resolve from already-read process facts.
    pub fn resolve_info(&mut self, store: &Store, info: &ProcInfo) -> Option<String> {
        // Flatpak: the cgroup names the app (app-flatpak-<id>-<n>.scope).
        if let Some(id) = flatpak_id_from_cgroup(info.cgroup) {
            for cand in [format!("flatpak:{id}"), format!("flatpak:{id}~user")] {
                if self.flatpak_ids.contains(&cand) {
                    return Some(cand);
                }
            }
        }
        // /proc/<pid>/exe needs ptrace access; fall back to an absolute argv[0].
        let exe = match info.exe {
            Some(e) => e.to_string(),
            None => {
                let cmd = std::fs::read(info.proc.join("cmdline")).ok()?;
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
            && let Ok(envb) = std::fs::read(info.proc.join("environ"))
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
            && let Ok(cmd) = std::fs::read(info.proc.join("cmdline"))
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

/// `readlink /proc/<pid>/exe` without the ` (deleted)` suffix.
pub fn read_exe(proc: &Path) -> Option<String> {
    std::fs::read_link(proc.join("exe")).ok().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string())
}

/// Flatpak app id from a cgroup line such as `0::/…/app-flatpak-org.foo.Bar-1234.scope`.
pub fn flatpak_id_from_cgroup(cg: &str) -> Option<&str> {
    let i = cg.find("app-flatpak-")?;
    let rest = &cg[i + 12..];
    let end = rest.find(".scope").unwrap_or(rest.len());
    let body = &rest[..end];
    Some(body.rsplit_once('-').map(|(a, _)| a).unwrap_or(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatpak_cgroup() {
        assert_eq!(
            flatpak_id_from_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.gimp.GIMP-4242.scope\n"),
            Some("org.gimp.GIMP")
        );
        assert_eq!(flatpak_id_from_cgroup("0::/user.slice/x.scope"), None);
    }
}
