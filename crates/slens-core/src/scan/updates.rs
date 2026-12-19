//! Update checks: `apt list --upgradable` (local lists, no network),
//! `flatpak remote-ls --updates` and `snap refresh --list` (network).

use crate::env::Env;
use crate::model::UpdateInfo;
use crate::sanitize::{clean_ident, clean_text};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Run a command with a timeout; returns stdout on success.
pub fn run_timeout(cmd: &mut Command, timeout: Duration) -> Option<String> {
    let mut child = cmd.env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    }
    reader.join().ok()
}

pub fn parse_apt_upgradable(out: &str) -> Vec<UpdateInfo> {
    // firefox/noble-updates 133.0 amd64 [upgradable from: 132.0]
    let mut v = Vec::new();
    for line in out.lines() {
        let Some((name, rest)) = line.split_once('/') else { continue };
        if name.contains(' ') || !rest.contains("[upgradable from:") {
            continue;
        }
        let mut it = rest.split_whitespace();
        let _suite = it.next();
        let Some(new) = it.next() else { continue };
        let cur = rest.split("[upgradable from:").nth(1).map(|s| s.trim().trim_end_matches(']').trim()).unwrap_or("");
        let name = clean_ident(name);
        v.push(UpdateInfo {
            app_id: format!("apt:{name}"),
            source: "apt".into(),
            name,
            current_version: clean_ident(cur),
            new_version: clean_ident(new),
        });
    }
    v
}

pub fn parse_flatpak_updates(out: &str, installation: &str) -> Vec<UpdateInfo> {
    // application<TAB>version<TAB>branch
    let mut v = Vec::new();
    for line in out.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(id) = cols.first().map(|s| s.trim()).filter(|s| s.contains('.')) else { continue };
        let ver = cols.get(1).map(|s| s.trim()).unwrap_or("");
        let suffix = if installation == "user" { "~user" } else { "" };
        v.push(UpdateInfo {
            app_id: format!("flatpak:{}{suffix}", clean_ident(id)),
            source: "flatpak".into(),
            name: clean_ident(id),
            current_version: String::new(),
            new_version: if ver.is_empty() { "newer commit".into() } else { clean_text(ver, 64) },
        });
    }
    v
}

pub fn parse_snap_refresh(out: &str) -> Vec<UpdateInfo> {
    let mut v = Vec::new();
    for (i, line) in out.lines().enumerate() {
        if i == 0 && line.starts_with("Name") {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 2 {
            continue;
        }
        let name = clean_ident(cols[0]);
        v.push(UpdateInfo {
            app_id: format!("snap:{name}"),
            source: "snap".into(),
            name,
            current_version: String::new(),
            new_version: clean_ident(cols[1]),
        });
    }
    v
}

/// Check every source. Network checks can be disabled by config.
pub fn check(env: &Env, network: bool) -> Vec<UpdateInfo> {
    if env.fixture {
        // Fixtures may ship canned outputs for tests.
        let mut v = Vec::new();
        if let Ok(t) = std::fs::read_to_string(env.sys("/fixture/apt-upgradable.txt")) {
            v.extend(parse_apt_upgradable(&t));
        }
        return v;
    }
    let mut v = Vec::new();
    let t = Duration::from_secs(60);
    if let Some(out) = run_timeout(Command::new("apt").args(["list", "--upgradable"]), t) {
        v.extend(parse_apt_upgradable(&out));
    }
    if network {
        if std::path::Path::new("/usr/bin/flatpak").exists() {
            for inst in ["system", "user"] {
                let flag = format!("--{inst}");
                if let Some(out) =
                    run_timeout(Command::new("flatpak").args(["remote-ls", &flag, "--updates", "--columns=application,version,branch"]), t)
                {
                    v.extend(parse_flatpak_updates(&out, inst));
                }
            }
        }
        if std::path::Path::new("/usr/bin/snap").exists()
            && let Some(out) = run_timeout(Command::new("snap").args(["refresh", "--list"]), t)
        {
            v.extend(parse_snap_refresh(&out));
        }
    }
    v.sort_by(|a, b| a.app_id.cmp(&b.app_id));
    v.dedup_by(|a, b| a.app_id == b.app_id);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apt() {
        let o = "Listing...\nfirefox/noble-updates 133.0+build1 amd64 [upgradable from: 132.0+build2]\nlibc6/noble-updates,noble-security 2.39-0ubuntu8.4 amd64 [upgradable from: 2.39-0ubuntu8.3]\n";
        let v = parse_apt_upgradable(o);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].app_id, "apt:firefox");
        assert_eq!(v[0].new_version, "133.0+build1");
        assert_eq!(v[0].current_version, "132.0+build2");
    }

    #[test]
    fn snap() {
        let o = "Name     Version  Rev  Size  Publisher  Notes\ncore20   20261101 3100 67MB  canonical  base\n";
        let v = parse_snap_refresh(o);
        assert_eq!(v[0].app_id, "snap:core20");
    }
}
