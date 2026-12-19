//! Flatpak scanner: reads installation directories directly
//! (`/var/lib/flatpak`, `~/.local/share/flatpak`) without spawning `flatpak`.

use crate::env::Env;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefKind {
    App,
    Runtime,
}

#[derive(Debug, Clone, Default)]
pub struct Extension {
    pub point: String,
    pub versions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FlatpakRef {
    pub id: String,
    pub kind: RefKind,
    pub arch: String,
    pub branch: String,
    /// `system` or `user`.
    pub installation: String,
    /// `<install>/app/<id>` or the runtime branch dir.
    pub dir: PathBuf,
    pub active: PathBuf,
    pub runtime: Option<String>,
    pub extensions: Vec<Extension>,
    pub command: Option<String>,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub version: Option<String>,
    pub deployed_at: Option<i64>,
    pub desktop_files: Vec<String>,
}

impl FlatpakRef {
    /// Ref string accepted by `flatpak uninstall`.
    pub fn ref_string(&self) -> String {
        match self.kind {
            RefKind::App => format!("app/{}/{}/{}", self.id, self.arch, self.branch),
            RefKind::Runtime => format!("runtime/{}/{}/{}", self.id, self.arch, self.branch),
        }
    }
    /// SpaceLens app id.
    pub fn app_id(&self) -> String {
        let base = match self.kind {
            RefKind::App => format!("flatpak:{}", self.id),
            RefKind::Runtime => format!("flatpak:{}@{}", self.id, self.branch),
        };
        if self.installation == "user" { format!("{base}~user") } else { base }
    }
}

pub fn installations(env: &Env) -> Vec<(String, PathBuf)> {
    vec![("system".to_string(), env.sys("/var/lib/flatpak")), ("user".to_string(), env.home.join(".local/share/flatpak"))]
}

fn read_dir_names(p: &Path) -> Vec<String> {
    std::fs::read_dir(p).map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default()
}

/// Parse a flatpak `metadata` keyfile.
pub fn parse_metadata(text: &str) -> (Option<String>, Option<String>, Vec<Extension>) {
    let mut runtime = None;
    let mut command = None;
    let mut exts: Vec<Extension> = Vec::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.to_string();
            if let Some(p) = s.strip_prefix("Extension ") {
                exts.push(Extension { point: p.trim().to_string(), versions: Vec::new() });
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if section == "Application" || section == "Runtime" {
            match k {
                "runtime" => runtime = Some(v.to_string()),
                "command" => command = Some(v.to_string()),
                _ => {}
            }
        } else if section.starts_with("Extension ")
            && (k == "version" || k == "versions")
            && let Some(e) = exts.last_mut()
        {
            e.versions.extend(v.split(';').filter(|s| !s.is_empty()).map(str::to_string));
        }
    }
    (runtime, command, exts)
}

/// Extract `<name>`, `<summary>` and the newest `<release version=…>` from AppStream XML.
pub fn parse_metainfo(xml: &str) -> (Option<String>, Option<String>, Option<String>) {
    fn tag(xml: &str, t: &str) -> Option<String> {
        let open = format!("<{t}>");
        let start = xml.find(&open)? + open.len();
        let end = xml[start..].find(&format!("</{t}>"))? + start;
        Some(unescape(xml[start..end].trim()))
    }
    let version = xml.find("<release ").and_then(|i| {
        let rest = &xml[i..xml[i..].find('>').map(|e| i + e).unwrap_or(xml.len())];
        let v = rest.find("version=\"")? + 9;
        let e = rest[v..].find('"')? + v;
        Some(rest[v..e].to_string())
    });
    (tag(xml, "name"), tag(xml, "summary"), version)
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'")
}

fn load_ref(install: &str, id: &str, kind: RefKind, arch: &str, branch: &str, branch_dir: &Path, top: &Path) -> Option<FlatpakRef> {
    let active = branch_dir.join("active");
    let md_text = std::fs::read_to_string(active.join("metadata")).ok()?;
    let (runtime, command, extensions) = parse_metadata(&md_text);
    let deployed_at = std::fs::metadata(&active).ok().map(|m| m.mtime());
    let (mut name, mut summary, mut version) = (None, None, None);
    for f in [format!("files/share/metainfo/{id}.metainfo.xml"), format!("files/share/appdata/{id}.appdata.xml")] {
        if let Ok(x) = std::fs::read_to_string(active.join(&f)) {
            (name, summary, version) = parse_metainfo(&x);
            break;
        }
    }
    let mut desktop_files = Vec::new();
    let apps = active.join("export/share/applications");
    for n in read_dir_names(&apps) {
        if n.ends_with(".desktop") {
            desktop_files.push(apps.join(n).to_string_lossy().into_owned());
        }
    }
    desktop_files.sort();
    Some(FlatpakRef {
        id: id.to_string(),
        kind,
        arch: arch.to_string(),
        branch: branch.to_string(),
        installation: install.to_string(),
        dir: top.to_path_buf(),
        active,
        runtime,
        extensions,
        command,
        name,
        summary,
        version,
        deployed_at,
        desktop_files,
    })
}

pub fn list(env: &Env) -> Vec<FlatpakRef> {
    let mut out = Vec::new();
    for (install, base) in installations(env) {
        // Apps: follow the `current` symlink (the default branch).
        let app_dir = base.join("app");
        for id in read_dir_names(&app_dir) {
            let top = app_dir.join(&id);
            let cur = std::fs::read_link(top.join("current")).ok();
            let mut seen_current = false;
            if let Some(cur) = cur {
                let s = cur.to_string_lossy().into_owned();
                if let Some((arch, branch)) = s.split_once('/')
                    && let Some(r) = load_ref(&install, &id, RefKind::App, arch, branch, &top.join(arch).join(branch), &top)
                {
                    out.push(r);
                    seen_current = true;
                }
            }
            if !seen_current {
                for arch in read_dir_names(&top).into_iter().filter(|a| a != "current") {
                    for branch in read_dir_names(&top.join(&arch)) {
                        if let Some(r) = load_ref(&install, &id, RefKind::App, &arch, &branch, &top.join(&arch).join(&branch), &top) {
                            out.push(r);
                        }
                    }
                }
            }
        }
        // Runtimes: every arch/branch is a separate ref.
        let rt_dir = base.join("runtime");
        for id in read_dir_names(&rt_dir) {
            let top = rt_dir.join(&id);
            for arch in read_dir_names(&top) {
                for branch in read_dir_names(&top.join(&arch)) {
                    let bdir = top.join(&arch).join(&branch);
                    if let Some(r) = load_ref(&install, &id, RefKind::Runtime, &arch, &branch, &bdir, &bdir) {
                        out.push(r);
                    }
                }
            }
        }
    }
    out.sort_by_key(|a| a.app_id());
    out
}

/// Runtimes not needed by any installed app (directly, as an extension of a
/// needed runtime/app, or as a `.Locale`/`.Debug` companion). Same idea as
/// `flatpak uninstall --unused`; reported with medium confidence.
pub fn unused_runtimes(refs: &[FlatpakRef]) -> Vec<usize> {
    let mut used = vec![false; refs.len()];
    let find = |id: &str, arch: &str, branch: &str| {
        refs.iter().position(|r| r.kind == RefKind::Runtime && r.id == id && r.arch == arch && r.branch == branch)
    };
    let mut queue: Vec<usize> = Vec::new();
    for (i, r) in refs.iter().enumerate() {
        if r.kind == RefKind::App {
            used[i] = true;
            queue.push(i);
        }
    }
    while let Some(i) = queue.pop() {
        let r = &refs[i];
        let mark = |j: usize, used: &mut Vec<bool>, queue: &mut Vec<usize>| {
            if !used[j] {
                used[j] = true;
                queue.push(j);
            }
        };
        if let Some(rt) = &r.runtime {
            let parts: Vec<&str> = rt.split('/').collect();
            if parts.len() == 3
                && let Some(j) = find(parts[0], parts[1], parts[2])
            {
                mark(j, &mut used, &mut queue);
            }
        }
        for (j, cand) in refs.iter().enumerate() {
            if cand.kind != RefKind::Runtime || cand.arch != r.arch {
                continue;
            }
            // Locale/Debug companions of this ref.
            let companion = cand.id == format!("{}.Locale", r.id) || cand.id == format!("{}.Debug", r.id);
            let ext = r.extensions.iter().any(|e| {
                (cand.id == e.point || cand.id.starts_with(&format!("{}.", e.point)))
                    && (e.versions.is_empty() && cand.branch == r.branch
                        || e.versions.iter().any(|v| v == &cand.branch)
                        || e.point.ends_with(".Locale"))
            });
            if companion || ext {
                mark(j, &mut used, &mut queue);
            }
        }
    }
    refs.iter().enumerate().filter(|(i, r)| r.kind == RefKind::Runtime && !used[*i]).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata() {
        let t = "[Application]\nname=org.x.App\nruntime=org.gnome.Platform/x86_64/46\ncommand=app\n\n[Extension org.x.App.Plugin]\nversions=1;2\ndirectory=lib\n";
        let (rt, cmd, ext) = parse_metadata(t);
        assert_eq!(rt.as_deref(), Some("org.gnome.Platform/x86_64/46"));
        assert_eq!(cmd.as_deref(), Some("app"));
        assert_eq!(ext[0].point, "org.x.App.Plugin");
        assert_eq!(ext[0].versions, vec!["1", "2"]);
    }

    #[test]
    fn metainfo() {
        let x = r#"<component><id>a</id><name>Easy &amp; Effects</name><name xml:lang="de">X</name><summary>Audio</summary><releases><release version="7.1" date="x"/></releases></component>"#;
        let (n, s, v) = parse_metainfo(x);
        assert_eq!(n.as_deref(), Some("Easy & Effects"));
        assert_eq!(s.as_deref(), Some("Audio"));
        assert_eq!(v.as_deref(), Some("7.1"));
    }

    fn rt(id: &str, branch: &str, exts: Vec<Extension>) -> FlatpakRef {
        FlatpakRef {
            id: id.into(),
            kind: RefKind::Runtime,
            arch: "x86_64".into(),
            branch: branch.into(),
            installation: "system".into(),
            dir: PathBuf::new(),
            active: PathBuf::new(),
            runtime: None,
            extensions: exts,
            command: None,
            name: None,
            summary: None,
            version: None,
            deployed_at: None,
            desktop_files: vec![],
        }
    }

    #[test]
    fn unused() {
        let mut app = rt("org.x.App", "stable", vec![]);
        app.kind = RefKind::App;
        app.runtime = Some("org.gnome.Platform/x86_64/46".into());
        let refs = vec![
            app,
            rt(
                "org.gnome.Platform",
                "46",
                vec![
                    Extension { point: "org.freedesktop.Platform.GL".into(), versions: vec!["24.08".into()] },
                    Extension { point: "org.gnome.Platform.Locale".into(), versions: vec![] },
                ],
            ),
            rt("org.gnome.Platform.Locale", "46", vec![]),
            rt("org.freedesktop.Platform.GL.default", "24.08", vec![]),
            rt("org.freedesktop.Platform.GL.default", "23.08", vec![]),
            rt("org.gnome.Platform", "45", vec![]),
        ];
        let u = unused_runtimes(&refs);
        assert_eq!(u, vec![4, 5]);
    }
}
