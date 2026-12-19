//! `.desktop` entry scanner (freedesktop Desktop Entry spec, the subset we need).

use crate::env::Env;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirKind {
    System,
    User,
    Flatpak,
    Snap,
}

#[derive(Debug, Clone)]
pub struct DesktopEntry {
    /// Real path on disk.
    pub path: PathBuf,
    /// Logical path (as dpkg would record it).
    pub logical: String,
    /// File name without `.desktop`.
    pub id: String,
    pub name: String,
    pub comment: String,
    pub exec: Option<String>,
    /// Resolved absolute path (logical) of the executable.
    pub exec_bin: Option<String>,
    pub try_exec: Option<String>,
    pub icon: Option<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub terminal: bool,
    pub is_application: bool,
    pub wm_class: Option<String>,
    pub categories: Vec<String>,
    pub flatpak_id: Option<String>,
    pub snap_name: Option<String>,
    pub dir_kind: DirKind,
    pub mtime: i64,
}

impl DesktopEntry {
    pub fn visible(&self) -> bool {
        self.is_application && !self.no_display && !self.hidden
    }
}

pub fn dirs(env: &Env) -> Vec<(PathBuf, DirKind)> {
    vec![
        (env.sys("/usr/share/applications"), DirKind::System),
        (env.sys("/usr/local/share/applications"), DirKind::System),
        (env.home.join(".local/share/applications"), DirKind::User),
        (env.sys("/var/lib/flatpak/exports/share/applications"), DirKind::Flatpak),
        (env.home.join(".local/share/flatpak/exports/share/applications"), DirKind::Flatpak),
        (env.sys("/var/lib/snapd/desktop/applications"), DirKind::Snap),
    ]
}

/// Split an `Exec` value into arguments (handles double quotes and escapes).
pub fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut chars = exec.chars().peekable();
    let mut has = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_q = !in_q;
                has = true;
            }
            '\'' if !in_q => {
                // Single quotes are not in the spec but common in the wild.
                for d in chars.by_ref() {
                    if d == '\'' {
                        break;
                    }
                    cur.push(d);
                }
                has = true;
            }
            '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has = true;
                }
            }
            c if c.is_whitespace() && !in_q => {
                if has {
                    args.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        args.push(cur);
    }
    args
}

/// The program an `Exec` line runs, skipping `env VAR=x` prefixes and wrappers.
pub fn exec_program(exec: &str) -> Option<String> {
    split_exec(exec).into_iter().find(|a| !(a == "env" || (a.contains('=') && !a.starts_with('/')) || a.starts_with('%')))
}

/// Resolve a program name to an absolute logical path using common PATH dirs.
pub fn resolve_program(env: &Env, prog: &str) -> Option<String> {
    if prog.starts_with('/') {
        return Some(prog.to_string());
    }
    if prog.starts_with('~') {
        return Some(env.home.join(prog.trim_start_matches("~/")).to_string_lossy().into_owned());
    }
    let home_bin = env.home.join(".local/bin");
    for d in ["/usr/local/bin", "/usr/bin", "/bin", "/usr/games", "/usr/sbin", "/snap/bin"] {
        let p = env.sys(&format!("{d}/{prog}"));
        if std::fs::symlink_metadata(&p).is_ok() {
            return Some(format!("{d}/{prog}"));
        }
    }
    let p = home_bin.join(prog);
    if p.exists() {
        return Some(p.to_string_lossy().into_owned());
    }
    None
}

pub fn parse(text: &str) -> Option<DesktopEntryFields> {
    let mut f = DesktopEntryFields::default();
    let mut in_main = false;
    let mut seen_main = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            seen_main |= in_main;
            continue;
        }
        if !in_main || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Name" => f.name = v.to_string(),
            "Comment" => f.comment = v.to_string(),
            "GenericName" if f.comment.is_empty() => f.comment = v.to_string(),
            "Exec" => f.exec = Some(v.to_string()),
            "TryExec" => f.try_exec = Some(v.to_string()),
            "Icon" => f.icon = Some(v.to_string()),
            "NoDisplay" => f.no_display = v.eq_ignore_ascii_case("true"),
            "Hidden" => f.hidden = v.eq_ignore_ascii_case("true"),
            "Terminal" => f.terminal = v.eq_ignore_ascii_case("true"),
            "Type" => f.kind = v.to_string(),
            "StartupWMClass" => f.wm_class = Some(v.to_string()),
            "Categories" => f.categories = v.split(';').filter(|s| !s.is_empty()).map(str::to_string).collect(),
            "X-Flatpak" => f.flatpak_id = Some(v.to_string()),
            "X-SnapInstanceName" => f.snap_name = Some(v.to_string()),
            _ => {}
        }
    }
    if seen_main { Some(f) } else { None }
}

#[derive(Debug, Default, Clone)]
pub struct DesktopEntryFields {
    pub name: String,
    pub comment: String,
    pub exec: Option<String>,
    pub try_exec: Option<String>,
    pub icon: Option<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub terminal: bool,
    pub kind: String,
    pub wm_class: Option<String>,
    pub categories: Vec<String>,
    pub flatpak_id: Option<String>,
    pub snap_name: Option<String>,
}

pub fn scan(env: &Env) -> Vec<DesktopEntry> {
    use std::os::unix::fs::MetadataExt;
    let mut out = Vec::new();
    for (dir, kind) in dirs(env) {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop")).collect();
        paths.sort();
        for path in paths {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            if text.len() > 256 * 1024 {
                continue;
            }
            let Some(f) = parse(&text) else { continue };
            let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let exec_bin = f.exec.as_deref().and_then(exec_program).and_then(|p| resolve_program(env, &p));
            let mtime = std::fs::metadata(&path).map(|m| m.mtime()).unwrap_or(0);
            out.push(DesktopEntry {
                logical: env.logical(&path),
                path,
                id,
                name: f.name,
                comment: f.comment,
                exec: f.exec,
                exec_bin,
                try_exec: f.try_exec,
                icon: f.icon,
                no_display: f.no_display,
                hidden: f.hidden,
                terminal: f.terminal,
                is_application: f.kind.is_empty() || f.kind == "Application",
                wm_class: f.wm_class,
                categories: f.categories,
                flatpak_id: f.flatpak_id,
                snap_name: f.snap_name,
                dir_kind: kind,
                mtime,
            });
        }
    }
    out
}

/// Is the file an AppImage (by extension or the `AI\x02` magic at offset 8)?
pub fn is_appimage(path: &Path) -> bool {
    use std::io::Read;
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("appimage")) {
        return true;
    }
    let mut buf = [0u8; 11];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut buf)).is_ok() && &buf[8..11] == b"AI\x02"
}

/// Is the file an ELF binary?
pub fn is_elf(path: &Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut buf)).is_ok() && &buf == b"\x7fELF"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_split() {
        assert_eq!(split_exec(r#"env FOO=1 "/opt/My App/app" --x %U"#), vec!["env", "FOO=1", "/opt/My App/app", "--x", "%U"]);
        assert_eq!(exec_program(r#"env FOO=1 "/opt/My App/app" %U"#).as_deref(), Some("/opt/My App/app"));
        assert_eq!(exec_program("firefox %u").as_deref(), Some("firefox"));
        assert_eq!(exec_program("/usr/bin/flatpak run org.x").as_deref(), Some("/usr/bin/flatpak"));
    }

    #[test]
    fn parse_entry() {
        let t = "[Desktop Entry]\nName=Foo\nName[vi]=Phu\nExec=foo %f\nNoDisplay=true\nStartupWMClass=FooWin\n[Desktop Action new]\nName=New\nExec=foo --new\n";
        let f = parse(t).unwrap();
        assert_eq!(f.name, "Foo");
        assert_eq!(f.exec.as_deref(), Some("foo %f"));
        assert!(f.no_display);
        assert_eq!(f.wm_class.as_deref(), Some("FooWin"));
    }
}
