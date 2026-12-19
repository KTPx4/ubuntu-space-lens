//! apt/dpkg scanner: status + extended_states + `.list` files + dpkg.log.

use crate::dpkg::{self, DpkgPackage};
use crate::env::Env;
use crate::util::alloc_bytes;
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::unix::fs::MetadataExt;

pub struct AptData {
    pub native_arch: String,
    /// Installed packages only (`ii`), sorted by key.
    pub pkgs: Vec<DpkgPackage>,
    pub keys: Vec<String>,
    /// Paths from `info/<pkg>.list`.
    pub files: Vec<Vec<String>>,
    /// (mtime, size) of the `.list` file.
    pub list_meta: Vec<(i64, u64)>,
    pub auto: Vec<bool>,
    /// Packages in `rc` state (config files only).
    pub residual: Vec<String>,
}

impl AptData {
    pub fn index_of_key(&self) -> HashMap<&str, usize> {
        self.keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect()
    }
}

pub fn load(env: &Env) -> Result<AptData> {
    let status_path = env.sys("/var/lib/dpkg/status");
    let text = match std::fs::read_to_string(&status_path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("read {}", status_path.display())),
    };
    let arch_file = std::fs::read_to_string(env.sys("/var/lib/dpkg/arch")).ok();
    let native_arch = dpkg::native_arch_from(arch_file.as_deref());
    let all = dpkg::parse_status(&text);
    let ext = std::fs::read_to_string(env.sys("/var/lib/apt/extended_states")).map(|t| dpkg::parse_extended_states(&t)).unwrap_or_default();

    let residual: Vec<String> = all.iter().filter(|p| p.config_files_only).map(|p| p.key(&native_arch)).collect();
    let mut pkgs: Vec<DpkgPackage> = all.into_iter().filter(|p| p.installed).collect();
    pkgs.sort_by(|a, b| a.name.cmp(&b.name).then(a.arch.cmp(&b.arch)));
    let keys: Vec<String> = pkgs.iter().map(|p| p.key(&native_arch)).collect();
    let auto: Vec<bool> = pkgs
        .iter()
        .map(|p| {
            ext.contains(&(p.name.clone(), p.arch.clone())) || (p.arch == "all" && ext.contains(&(p.name.clone(), native_arch.clone())))
        })
        .collect();

    let info = env.sys("/var/lib/dpkg/info");
    let lists: Vec<(Vec<String>, (i64, u64))> = pkgs
        .par_iter()
        .map(|p| {
            for name in p.list_file_names() {
                let path = info.join(&name);
                if let Ok(data) = std::fs::read(&path) {
                    let md = std::fs::metadata(&path).ok();
                    let meta = md.map(|m| (m.mtime(), m.len())).unwrap_or((0, 0));
                    let s = String::from_utf8_lossy(&data);
                    let files = s.lines().filter(|l| !l.is_empty() && *l != "/.").map(str::to_string).collect();
                    return (files, meta);
                }
            }
            (Vec::new(), (0, 0))
        })
        .collect();
    let (files, list_meta): (Vec<_>, Vec<_>) = lists.into_iter().unzip();
    Ok(AptData { native_arch, pkgs, keys, files, list_meta, auto, residual })
}

/// Per-package measurement result.
#[derive(Debug, Default, Clone)]
pub struct PkgSize {
    pub bytes: u64,
    pub files: u64,
    /// Executable regular files (logical paths) for the process tracker index.
    pub exe_files: Vec<String>,
    /// Newest atime of files in bin directories (0 if none).
    pub bin_atime: i64,
}

pub fn is_bin_path(p: &str) -> bool {
    ["/usr/bin/", "/usr/sbin/", "/bin/", "/sbin/", "/usr/games/", "/usr/local/bin/"]
        .iter()
        .any(|d| p.starts_with(d) && !p[d.len()..].contains('/'))
}

/// Measure the given packages (indices into `apt`). Files are counted once
/// across all measured packages by `(dev, inode)`, attributed to the first
/// package in key order. Directories are never counted (they are shared).
pub fn measure(env: &Env, apt: &AptData, which: &[usize]) -> Vec<(usize, PkgSize)> {
    struct Entry {
        dev: u64,
        ino: u64,
        bytes: u64,
    }
    let raw: Vec<(usize, Vec<Entry>, Vec<String>, i64)> = which
        .par_iter()
        .map(|&i| {
            let mut entries = Vec::with_capacity(apt.files[i].len());
            let mut exes = Vec::new();
            let mut atime = 0i64;
            for f in &apt.files[i] {
                let Ok(md) = std::fs::symlink_metadata(env.sys(f)) else { continue };
                if md.is_dir() {
                    continue;
                }
                entries.push(Entry { dev: md.dev(), ino: md.ino(), bytes: alloc_bytes(&md) });
                if md.is_file() && md.mode() & 0o111 != 0 && !f.contains(".so") {
                    exes.push(f.clone());
                }
                if is_bin_path(f) {
                    atime = atime.max(md.atime());
                }
            }
            (i, entries, exes, atime)
        })
        .collect();
    let mut seen: HashSet<(u64, u64)> = HashSet::with_capacity(raw.iter().map(|r| r.1.len()).sum());
    let mut out = Vec::with_capacity(raw.len());
    for (i, entries, exes, atime) in raw {
        let mut s = PkgSize { exe_files: exes, bin_atime: atime, ..Default::default() };
        for e in entries {
            if seen.insert((e.dev, e.ino)) {
                s.bytes += e.bytes;
                s.files += 1;
            }
        }
        out.push((i, s));
    }
    out
}

/// Install history from `/var/log/dpkg.log*` (including `.gz`).
#[derive(Debug, Default)]
pub struct DpkgHistory {
    /// key -> earliest `install` timestamp.
    pub installed: HashMap<String, i64>,
    /// keys whose latest event is `remove`/`purge` (for leftover-data hints).
    pub removed: HashSet<String>,
}

pub fn parse_dpkg_log_into(text: &str, native_arch: &str, h: &mut DpkgHistory, last: &mut HashMap<String, (i64, bool)>) {
    for line in text.lines() {
        // 2026-12-12 15:40:42 install libxdo3:amd64 <none> 1:3.2
        let mut it = line.splitn(5, ' ');
        let (Some(date), Some(time), Some(action), Some(pkg)) = (it.next(), it.next(), it.next(), it.next()) else {
            continue;
        };
        let is_install = action == "install";
        let is_remove = action == "remove" || action == "purge";
        if !is_install && !is_remove && action != "upgrade" {
            continue;
        }
        let Some(ts) = parse_local(date, time) else { continue };
        let key = match pkg.split_once(':') {
            Some((n, a)) if a == native_arch || a == "all" => n.to_string(),
            Some((n, a)) => format!("{n}:{a}"),
            None => pkg.to_string(),
        };
        if is_install {
            let e = h.installed.entry(key.clone()).or_insert(ts);
            if ts < *e {
                *e = ts;
            }
        }
        let e = last.entry(key).or_insert((ts, is_remove));
        if ts >= e.0 {
            *e = (ts, is_remove);
        }
    }
}

fn parse_local(date: &str, time: &str) -> Option<i64> {
    use chrono::{Local, NaiveDateTime, TimeZone};
    let ndt = NaiveDateTime::parse_from_str(&format!("{date} {time}"), "%Y-%m-%d %H:%M:%S").ok()?;
    Local.from_local_datetime(&ndt).earliest().map(|d| d.timestamp())
}

pub fn dpkg_history(env: &Env, native_arch: &str) -> DpkgHistory {
    let dir = env.sys("/var/log");
    let mut logs: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("dpkg.log")))
                .collect()
        })
        .unwrap_or_default();
    logs.sort();
    let texts: Vec<String> = logs
        .par_iter()
        .filter_map(|p| {
            let data = std::fs::read(p).ok()?;
            if p.extension().is_some_and(|e| e == "gz") {
                let mut s = String::new();
                flate2::read::MultiGzDecoder::new(&data[..]).read_to_string(&mut s).ok()?;
                Some(s)
            } else {
                Some(String::from_utf8_lossy(&data).into_owned())
            }
        })
        .collect();
    let mut h = DpkgHistory::default();
    let mut last = HashMap::new();
    for t in &texts {
        parse_dpkg_log_into(t, native_arch, &mut h, &mut last);
    }
    h.removed = last.into_iter().filter(|(_, (_, rm))| *rm).map(|(k, _)| k).collect();
    h
}

/// Run `apt-get -s` for a removal and parse the result. Works unprivileged.
/// In fixture mode apt is pointed at the fixture's status file.
pub fn simulate(env: &Env, args: &[&str]) -> Result<crate::ops::AptSim> {
    let mut cmd = std::process::Command::new("apt-get");
    cmd.env("LC_ALL", "C").arg("-s").arg("-q");
    if env.fixture {
        cmd.arg("-o").arg(format!("Dir::State::status={}", env.sys("/var/lib/dpkg/status").display()));
        cmd.arg("-o").arg(format!("Dir::State::extended_states={}", env.sys("/var/lib/apt/extended_states").display()));
    }
    cmd.args(args);
    let out = cmd.output().context("run apt-get -s")?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("apt-get -s {} failed: {}", args.join(" "), crate::sanitize::clean_text(&err, 400));
    }
    Ok(crate::ops::parse_apt_sim(&stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpkg_log() {
        let mut h = DpkgHistory::default();
        let mut last = HashMap::new();
        let t = "2026-01-02 10:00:00 install cowsay:all <none> 3.03\n2026-01-01 09:00:00 install cowsay:all <none> 3.02\n2026-01-03 10:00:00 remove vim:amd64 9 <none>\n2026-01-03 11:00:00 status installed x:amd64 1\n";
        parse_dpkg_log_into(t, "amd64", &mut h, &mut last);
        let a = h.installed["cowsay"];
        let b = parse_local("2026-01-01", "09:00:00").unwrap();
        assert_eq!(a, b);
        assert!(last["vim"].1);
    }

    #[test]
    fn bin_paths() {
        assert!(is_bin_path("/usr/bin/cowsay"));
        assert!(!is_bin_path("/usr/bin/sub/x"));
        assert!(!is_bin_path("/usr/share/cowsay/cows/x.cow"));
    }
}
