//! Snap scanner: `/snap/<name>/current`, `meta/snap.yaml` and the `.snap`
//! files in `/var/lib/snapd/snaps` (sizes via lstat; no root needed).

use crate::env::Env;
use crate::util::alloc_bytes;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct SnapRevision {
    pub revision: String,
    pub path: String,
    pub bytes: u64,
    pub mtime: i64,
}

#[derive(Debug, Clone)]
pub struct SnapInfo {
    pub name: String,
    pub current: Option<String>,
    pub version: String,
    pub summary: String,
    /// `app`, `base`, `os`, `snapd`, `gadget`, `kernel`.
    pub snap_type: String,
    pub base: Option<String>,
    pub revisions: Vec<SnapRevision>,
    pub desktop_files: Vec<String>,
}

impl SnapInfo {
    pub fn disabled_revisions(&self) -> Vec<&SnapRevision> {
        self.revisions.iter().filter(|r| Some(&r.revision) != self.current.as_ref()).collect()
    }
    pub fn total_bytes(&self) -> u64 {
        self.revisions.iter().map(|r| r.bytes).sum()
    }
}

/// Minimal parser for top-level `key: value` pairs of snap.yaml.
pub fn parse_snap_yaml(text: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with(' ') || line.starts_with('#') || line.starts_with('-') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().trim_matches('\'').trim_matches('"').to_string();
            if !v.is_empty() {
                m.insert(k.trim().to_string(), v);
            }
        }
    }
    m
}

pub fn list(env: &Env) -> Vec<SnapInfo> {
    use std::os::unix::fs::MetadataExt;
    let mut by_name: BTreeMap<String, SnapInfo> = BTreeMap::new();
    let snaps_dir = env.sys("/var/lib/snapd/snaps");
    if let Ok(rd) = std::fs::read_dir(&snaps_dir) {
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().into_owned();
            let Some(stem) = fname.strip_suffix(".snap") else { continue };
            let Some((name, rev)) = stem.rsplit_once('_') else { continue };
            let Ok(md) = e.metadata() else { continue };
            if !md.is_file() {
                continue;
            }
            let entry = by_name.entry(name.to_string()).or_insert_with(|| SnapInfo {
                name: name.to_string(),
                current: None,
                version: String::new(),
                summary: String::new(),
                snap_type: "app".into(),
                base: None,
                revisions: Vec::new(),
                desktop_files: Vec::new(),
            });
            entry.revisions.push(SnapRevision {
                revision: rev.to_string(),
                path: e.path().to_string_lossy().into_owned(),
                bytes: alloc_bytes(&md),
                mtime: md.mtime(),
            });
        }
    }
    let desk_dir = env.sys("/var/lib/snapd/desktop/applications");
    let desktop: Vec<String> = std::fs::read_dir(&desk_dir)
        .map(|rd| rd.flatten().map(|e| e.path().to_string_lossy().into_owned()).filter(|p| p.ends_with(".desktop")).collect())
        .unwrap_or_default();
    for (name, info) in by_name.iter_mut() {
        let base = env.sys(&format!("/snap/{name}"));
        info.current = std::fs::read_link(base.join("current")).ok().map(|p| p.to_string_lossy().into_owned());
        if let Ok(y) = std::fs::read_to_string(base.join("current/meta/snap.yaml")) {
            let m = parse_snap_yaml(&y);
            info.version = m.get("version").cloned().unwrap_or_default();
            info.summary = m.get("summary").cloned().unwrap_or_default();
            info.snap_type = m.get("type").cloned().unwrap_or_else(|| "app".into());
            info.base = m.get("base").cloned();
        }
        if name == "snapd" {
            info.snap_type = "snapd".into();
        }
        let prefix = format!("{name}_");
        info.desktop_files = desktop
            .iter()
            .filter(|p| std::path::Path::new(p).file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix)))
            .cloned()
            .collect();
        info.revisions.sort_by_key(|a| a.revision.parse::<u64>().unwrap_or(0));
    }
    by_name.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml() {
        let y = "name: gtk-common-themes\nversion: 0.1-81\nsummary: All the (common) themes\ndescription: 'x\n\n  '\ntype: base\nslots:\n  a: b\n";
        let m = parse_snap_yaml(y);
        assert_eq!(m["name"], "gtk-common-themes");
        assert_eq!(m["type"], "base");
        assert!(!m.contains_key("a"));
    }
}
