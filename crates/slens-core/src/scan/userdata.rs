//! Map apps to user data directories (`~/.config`, `~/.cache`, `~/.local/share`,
//! `~/.local/state`, `~/.var/app`, `~/snap`, dot-directories in `$HOME`).
//!
//! Every attribution carries a confidence. `low` is a hint only and is never
//! deleted automatically.

use crate::env::Env;
use crate::model::{Confidence, DataKind};
use std::collections::HashMap;
use std::path::PathBuf;

/// Never attributed to any app and never offered for deletion.
pub const NEVER_TOUCH: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".pki",
    ".password-store",
    ".local",
    ".config",
    ".cache",
    ".var",
    ".mozilla-certs",
    "keyrings",
    "applications",
    "icons",
    "fonts",
    "Trash",
    "flatpak",
    "slens",
    "systemd",
    "environment.d",
    "autostart",
    "dconf",
    "gtk-2.0",
    "gtk-3.0",
    "gtk-4.0",
    "user-dirs.dirs",
    "mimeapps.list",
    "recently-used.xbel",
    "gnome-shell",
    "gnome-session",
    "pulse",
    "pipewire",
    "wireplumber",
    "ibus",
    "fontconfig",
    "menus",
    "desktop-directories",
    "mime",
    "sounds",
    "themes",
    "backgrounds",
    "nautilus",
    "gvfs-metadata",
    "tracker3",
    "evolution",
    "goa-1.0",
    "session",
    "xdg-desktop-portal",
    "bin",
    "lib",
    "share",
    "state",
    "kiro",
    ".kiro",
    "bash-completion",
    "zsh",
    ".oh-my-zsh",
    ".zsh",
    ".bashrc.d",
    "containers",
    "docker",
    ".docker",
];

/// Well-known app -> data directory names (relative to `$HOME`), high confidence.
pub const ALIASES: &[(&str, &[&str])] = &[
    ("firefox", &[".mozilla", ".cache/mozilla"]),
    ("thunderbird", &[".thunderbird", ".cache/thunderbird"]),
    ("google-chrome-stable", &[".config/google-chrome", ".cache/google-chrome"]),
    ("chromium", &[".config/chromium", ".cache/chromium"]),
    ("chromium-browser", &[".config/chromium", ".cache/chromium"]),
    ("microsoft-edge-stable", &[".config/microsoft-edge", ".cache/microsoft-edge"]),
    ("brave-browser", &[".config/BraveSoftware", ".cache/BraveSoftware"]),
    ("code", &[".config/Code", ".vscode", ".cache/vscode-cpptools"]),
    ("code-insiders", &[".config/Code - Insiders", ".vscode-insiders"]),
    ("cursor", &[".config/Cursor", ".cursor"]),
    ("steam-installer", &[".steam", ".local/share/Steam"]),
    ("steam", &[".steam", ".local/share/Steam"]),
    ("slack-desktop", &[".config/Slack"]),
    ("discord", &[".config/discord"]),
    ("spotify-client", &[".config/spotify", ".cache/spotify"]),
    ("zoom", &[".zoom", ".config/zoomus.conf"]),
    ("teamviewer", &[".config/teamviewer", ".local/share/teamviewer15"]),
    ("vlc", &[".config/vlc", ".local/share/vlc", ".cache/vlc"]),
    ("gimp", &[".config/GIMP", ".cache/gimp"]),
    ("libreoffice-core", &[".config/libreoffice"]),
    ("postman", &[".config/Postman"]),
    ("vim", &[".vim", ".viminfo"]),
    ("neovim", &[".config/nvim", ".local/share/nvim", ".local/state/nvim", ".cache/nvim"]),
    ("python3-pip", &[".cache/pip"]),
    ("golang-go", &[".cache/go-build"]),
    ("nodejs", &[".npm"]),
    ("dbeaver-ce", &[".local/share/DBeaverData"]),
    ("wine", &[".wine"]),
    ("telegram-desktop", &[".local/share/TelegramDesktop"]),
    ("obs-studio", &[".config/obs-studio"]),
];

#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: PathBuf,
    /// Lowercased name used for matching (without leading dot).
    pub key: String,
    pub kind: DataKind,
    /// Path relative to `$HOME`.
    pub rel: String,
}

/// List candidate directories (top-level entries of the data roots).
pub fn candidates(env: &Env) -> Vec<Candidate> {
    let roots: [(&str, DataKind); 6] = [
        (".config", DataKind::Config),
        (".cache", DataKind::Cache),
        (".local/share", DataKind::Data),
        (".local/state", DataKind::State),
        (".var/app", DataKind::FlatpakData),
        ("snap", DataKind::SnapData),
    ];
    let mut out = Vec::new();
    for (rel, kind) in roots {
        let dir = env.home.join(rel);
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() || NEVER_TOUCH.contains(&name.as_str()) {
                continue;
            }
            // Files directly under ~/.config are usually single config files: include only dirs,
            // except for well-known single files listed in ALIASES.
            if !ft.is_dir() && !(rel == ".config" && name.ends_with(".conf")) {
                continue;
            }
            out.push(Candidate { path: e.path(), key: name.to_lowercase(), kind, rel: format!("{rel}/{name}") });
        }
    }
    // Dot-directories in $HOME.
    if let Ok(rd) = std::fs::read_dir(&env.home) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') || name == "." || name == ".." || NEVER_TOUCH.contains(&name.as_str()) {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            out.push(Candidate {
                path: e.path(),
                key: name.trim_start_matches('.').to_lowercase(),
                kind: DataKind::Dotdir,
                rel: name.clone(),
            });
        }
    }
    out
}

/// Matching keys for one app.
#[derive(Debug, Clone, Default)]
pub struct AppKeys {
    pub flatpak_id: Option<String>,
    pub snap_name: Option<String>,
    /// (lowercased key, confidence, reason)
    pub keys: Vec<(String, Confidence, String)>,
    /// Exact relative paths from the alias table.
    pub alias_paths: Vec<String>,
    pub skip: bool,
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Build keys from app metadata.
pub fn keys_for(
    name: &str,
    display_name: &str,
    desktop_ids: &[String],
    wm_classes: &[String],
    exec: Option<&str>,
    is_library: bool,
) -> AppKeys {
    let mut k = AppKeys { skip: is_library || name.len() < 3, ..Default::default() };
    if k.skip {
        return k;
    }
    let base = name.split(':').next().unwrap_or(name);
    k.keys.push((norm(base), Confidence::High, "directory name equals package name".into()));
    for (pkg, paths) in ALIASES {
        if *pkg == base {
            k.alias_paths = paths.iter().map(|s| s.to_string()).collect();
        }
    }
    let mut medium = |v: String, why: &str| {
        let v = norm(&v);
        if v.len() >= 3 && !k.keys.iter().any(|(x, _, _)| *x == v) {
            k.keys.push((v, Confidence::Medium, why.to_string()));
        }
    };
    for d in desktop_ids {
        medium(d.clone(), "matches .desktop id");
        if let Some(last) = d.rsplit('.').next()
            && d.contains('.')
        {
            medium(last.to_string(), "matches last part of .desktop id");
        }
    }
    for w in wm_classes {
        medium(w.clone(), "matches StartupWMClass");
    }
    if let Some(e) = exec
        && let Some(b) = std::path::Path::new(e).file_name()
    {
        medium(b.to_string_lossy().into_owned(), "matches executable name");
    }
    if !display_name.is_empty() && display_name != name {
        medium(display_name.to_string(), "matches display name");
        medium(display_name.replace(' ', "-"), "matches display name");
        medium(display_name.replace(' ', ""), "matches display name");
    }
    // Low: package name without common suffixes.
    for suf in ["-stable", "-bin", "-desktop", "-browser", "-gtk", "-qt", "-client", "-ce", "-installer"] {
        if let Some(stripped) = base.strip_suffix(suf)
            && stripped.len() >= 4
        {
            let v = norm(stripped);
            if !k.keys.iter().any(|(x, _, _)| *x == v) {
                k.keys.push((v, Confidence::Low, format!("package name without '{suf}'")));
            }
        }
    }
    k
}

/// One attribution decision.
#[derive(Debug, Clone)]
pub struct Assignment {
    pub app: usize,
    pub cand: usize,
    pub confidence: Confidence,
    pub reason: String,
}

/// Assign candidate dirs to apps; each dir goes to at most one app (best confidence wins).
pub fn assign(keys: &[AppKeys], cands: &[Candidate]) -> Vec<Assignment> {
    let mut best: HashMap<usize, Assignment> = HashMap::new();
    let offer = |a: Assignment, best: &mut HashMap<usize, Assignment>| match best.get(&a.cand) {
        Some(cur) if cur.confidence >= a.confidence => {}
        _ => {
            best.insert(a.cand, a);
        }
    };
    let by_rel: HashMap<&str, usize> = cands.iter().enumerate().map(|(i, c)| (c.rel.as_str(), i)).collect();
    for (ai, k) in keys.iter().enumerate() {
        if let Some(id) = &k.flatpak_id {
            if let Some(&ci) = by_rel.get(format!(".var/app/{id}").as_str()) {
                offer(Assignment { app: ai, cand: ci, confidence: Confidence::High, reason: "flatpak per-app data dir".into() }, &mut best);
            }
            continue;
        }
        if let Some(n) = &k.snap_name {
            if let Some(&ci) = by_rel.get(format!("snap/{n}").as_str()) {
                offer(Assignment { app: ai, cand: ci, confidence: Confidence::High, reason: "snap per-user data dir".into() }, &mut best);
            }
            continue;
        }
        if k.skip {
            continue;
        }
        for p in &k.alias_paths {
            if let Some(&ci) = by_rel.get(p.as_str()) {
                offer(
                    Assignment { app: ai, cand: ci, confidence: Confidence::High, reason: "known data location for this app".into() },
                    &mut best,
                );
            }
        }
        for (ci, c) in cands.iter().enumerate() {
            if matches!(c.kind, DataKind::FlatpakData | DataKind::SnapData) {
                continue;
            }
            for (key, conf, why) in &k.keys {
                if c.key == *key {
                    offer(Assignment { app: ai, cand: ci, confidence: *conf, reason: why.clone() }, &mut best);
                } else if key.len() >= 4 && (c.key.starts_with(&format!("{key}-")) || c.key.starts_with(&format!("{key}."))) {
                    offer(
                        Assignment {
                            app: ai,
                            cand: ci,
                            confidence: Confidence::Low,
                            reason: format!("directory name starts with '{key}'"),
                        },
                        &mut best,
                    );
                }
            }
        }
    }
    let mut v: Vec<Assignment> = best.into_values().collect();
    v.sort_by_key(|a| (a.app, a.cand));
    v
}

/// Parse `recently-used.xbel`: application name/exec -> newest use timestamp.
pub fn recently_used(env: &Env) -> HashMap<String, i64> {
    let mut out: HashMap<String, i64> = HashMap::new();
    let Ok(xml) = std::fs::read_to_string(env.home.join(".local/share/recently-used.xbel")) else { return out };
    for chunk in xml.split("<bookmark:application ").skip(1) {
        let attr = |name: &str| -> Option<String> {
            let pat = format!("{name}=\"");
            let s = chunk.find(&pat)? + pat.len();
            let e = chunk[s..].find('"')? + s;
            Some(chunk[s..e].replace("&apos;", "'").replace("&quot;", "\"").replace("&amp;", "&"))
        };
        let ts = attr("modified").and_then(|m| chrono::DateTime::parse_from_rfc3339(&m).ok()).map(|d| d.timestamp());
        let Some(ts) = ts else { continue };
        let mut keys = Vec::new();
        if let Some(n) = attr("name") {
            keys.push(n.to_lowercase());
        }
        if let Some(ex) = attr("exec") {
            let ex = ex.trim_matches('\'').to_string();
            if let Some(p) = super::desktop::exec_program(&ex)
                && let Some(b) = std::path::Path::new(&p).file_name()
            {
                keys.push(b.to_string_lossy().to_lowercase());
            }
        }
        for k in keys {
            let e = out.entry(k).or_insert(ts);
            if ts > *e {
                *e = ts;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_assign() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home/user");
        for p in [".config/htop", ".config/Code", ".cache/vlc", ".mozilla", ".config/htop-extra", ".var/app/org.x.App", ".ssh"] {
            std::fs::create_dir_all(home.join(p)).unwrap();
        }
        let env = crate::env::Env::detect(crate::env::EnvOverrides { root: Some(d.path().into()), ..Default::default() });
        let cands = candidates(&env);
        assert!(!cands.iter().any(|c| c.rel == ".ssh"));
        let keys = vec![
            keys_for("htop", "htop", &[], &[], Some("/usr/bin/htop"), false),
            keys_for("code", "Visual Studio Code", &["code".into()], &["Code".into()], Some("/usr/bin/code"), false),
            keys_for("firefox", "Firefox", &[], &[], None, false),
            keys_for("vlc", "VLC", &[], &[], None, false),
            AppKeys { flatpak_id: Some("org.x.App".into()), ..Default::default() },
            keys_for("libfoo1", "", &[], &[], None, true),
        ];
        let a = assign(&keys, &cands);
        let find = |rel: &str| a.iter().find(|x| cands[x.cand].rel == rel).map(|x| (x.app, x.confidence));
        assert_eq!(find(".config/htop"), Some((0, Confidence::High)));
        assert_eq!(find(".config/Code").map(|x| x.0), Some(1));
        assert_eq!(find(".mozilla"), Some((2, Confidence::High)));
        assert_eq!(find(".cache/vlc"), Some((3, Confidence::High)));
        assert_eq!(find(".var/app/org.x.App"), Some((4, Confidence::High)));
        assert_eq!(find(".config/htop-extra"), Some((0, Confidence::Low)));
    }
}
