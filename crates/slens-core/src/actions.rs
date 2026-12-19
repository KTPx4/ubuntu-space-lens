//! Non-destructive user actions: open folder, shortcuts (menu, desktop, dock),
//! hide/unhide apps via a `NoDisplay=true` override. No root required.

use crate::env::Env;
use crate::model::App;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use utoipa::ToSchema;

const MARKER: &str = "X-SpaceLens-Created=true";

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShortcutTarget {
    /// `~/Desktop/<id>.desktop`
    Desktop,
    /// GNOME dock favourites (`org.gnome.shell favorite-apps`).
    Dock,
    /// `~/.local/share/applications/<id>.desktop` (app menu)
    Menu,
}

/// Directory to open for an app.
pub fn open_target(env: &Env, a: &App) -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(l) = &a.location {
        cands.push(PathBuf::from(l));
    }
    if let Some(e) = &a.exec {
        cands.push(Path::new(e).parent().map(Path::to_path_buf).unwrap_or_default());
    }
    if let Some(d) = a.data_paths.first() {
        cands.push(PathBuf::from(&d.path));
    }
    cands.into_iter().map(|p| if p.is_absolute() && !p.starts_with(&env.home) { env.sys(&p.to_string_lossy()) } else { p }).find_map(|p| {
        if p.is_dir() {
            Some(p)
        } else if p.is_file() {
            p.parent().map(Path::to_path_buf)
        } else {
            None
        }
    })
}

/// Disk analysers also register for `inode/directory`; opening a folder in them is not what the user wants.
const ANALYZERS: [&str; 6] = ["baobab", "filelight", "qdirstat", "gdmap", "k4dirstat", "disk-usage"];
const FILE_MANAGERS: [&str; 6] = ["nautilus", "nemo", "dolphin", "thunar", "pcmanfm", "caja"];

fn is_analyzer(desktop_id: &str) -> bool {
    let l = desktop_id.to_lowercase();
    ANALYZERS.iter().any(|a| l.contains(a))
}

/// `file://` URI with percent-encoding of everything outside the unreserved set and `/`.
fn file_uri(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// Split a desktop `Exec=` line into argv, replacing file field codes with `target`.
/// Handles double quotes and backslash escapes; drops other field codes (`%i`, `%c`, ...).
fn exec_argv(exec: &str, target: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let (mut cur, mut quoted, mut have) = (String::new(), false, false);
    let mut it = exec.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => {
                quoted = !quoted;
                have = true;
            }
            '\\' if quoted => {
                if let Some(n) = it.next() {
                    cur.push(n);
                }
            }
            ' ' | '\t' if !quoted => {
                if have {
                    out.push(std::mem::take(&mut cur));
                    have = false;
                }
            }
            '%' => match it.next() {
                Some('%') => {
                    cur.push('%');
                    have = true;
                }
                Some('f' | 'F' | 'u' | 'U') => {
                    cur.push_str(target);
                    have = true;
                }
                _ => {}
            },
            _ => {
                cur.push(c);
                have = true;
            }
        }
    }
    if have {
        out.push(cur);
    }
    out
}

fn detached(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
}

/// Give a child the session bus even when started by the systemd user manager or a bare environment.
fn session_bus(cmd: &mut Command) {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none_or(|v| v.is_empty()) {
        let rt = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).or_else(|| {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata("/proc/self").ok().map(|m| PathBuf::from(format!("/run/user/{}", m.uid())))
        });
        let Some(rt) = rt else { return };
        let bus = rt.join("bus");
        if bus.exists() {
            cmd.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", bus.display()));
        }
    }
}

/// Ask the running file manager (`org.freedesktop.FileManager1`) to show a folder, or to select a file.
/// Works for any FileManager1 implementation and never involves `inode/directory` handlers.
fn show_via_dbus(path: &Path, select: bool) -> bool {
    let method = if select { "ShowItems" } else { "ShowFolders" };
    let mut cmd = Command::new("gdbus");
    session_bus(&mut cmd);
    cmd.args([
        "call",
        "--session",
        "--timeout",
        "5",
        "--dest",
        "org.freedesktop.FileManager1",
        "--object-path",
        "/org/freedesktop/FileManager1",
    ])
    .arg("--method")
    .arg(format!("org.freedesktop.FileManager1.{method}"))
    .arg(format!("['{}']", file_uri(path)))
    .arg("''");
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

fn desktop_file(env: &Env, id: &str) -> Option<PathBuf> {
    let mut dirs = vec![env.home.join(".local/share/applications")];
    dirs.extend(
        std::env::var("XDG_DATA_DIRS")
            .unwrap_or_else(|_| "/usr/local/share:/usr/share".into())
            .split(':')
            .filter(|d| !d.is_empty())
            .map(|d| Path::new(d).join("applications")),
    );
    dirs.into_iter().map(|d| d.join(id)).find(|p| p.is_file())
}

/// Default handler of `inode/directory` (desktop id), if any.
fn default_directory_handler() -> Option<String> {
    let out = Command::new("xdg-mime").args(["query", "default", "inode/directory"]).stderr(Stdio::null()).output().ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !id.is_empty()).then_some(id)
}

/// Open `dir` with the default file manager, never a disk analyser. Returns how it was opened.
fn open_with_default_manager(env: &Env, dir: &Path) -> Result<String> {
    let target = dir.to_string_lossy().into_owned();
    if let Some(id) = default_directory_handler().filter(|id| !is_analyzer(id)) {
        if let Some(argv) = desktop_file(env, &id)
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("Exec=").map(str::to_string)))
            .map(|e| exec_argv(&e, &target))
            .filter(|a| !a.is_empty())
        {
            let mut cmd = Command::new(&argv[0]);
            cmd.args(&argv[1..]);
            session_bus(&mut cmd);
            if detached(&mut cmd).is_ok() {
                return Ok(format!("default file manager {id}"));
            }
        }
    }
    for fm in FILE_MANAGERS {
        let mut cmd = Command::new(fm);
        cmd.arg(&target);
        session_bus(&mut cmd);
        if crate::planner::which(fm) && detached(&mut cmd).is_ok() {
            return Ok(fm.to_string());
        }
    }
    bail!("no file manager found (D-Bus org.freedesktop.FileManager1 is not available and no known file manager is installed)")
}

/// Show the app's folder in the file manager: D-Bus `FileManager1` first (`ShowItems` selects the
/// app's own file, `ShowFolders` opens a folder), then the default file manager, never a disk analyser.
pub fn open_folder(env: &Env, a: &App, dry_run: bool) -> Result<PathBuf> {
    let dir = open_target(env, a).context("no existing folder known for this app")?;
    if !dry_run {
        let file = a.location.as_deref().map(PathBuf::from).filter(|p| p.is_file());
        let shown = match &file {
            Some(f) => show_via_dbus(f, true),
            None => false,
        };
        if !shown && !show_via_dbus(&dir, false) {
            open_with_default_manager(env, &dir)?;
        }
    }
    Ok(dir)
}

fn desktop_id(a: &App) -> String {
    a.desktop_files
        .first()
        .and_then(|d| Path::new(d).file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| format!("slens-{}", a.id.replace([':', '/', '@', '~'], "-")))
}

fn desktop_source(env: &Env, a: &App) -> Option<PathBuf> {
    a.desktop_files
        .iter()
        .map(|d| if d.starts_with(&*env.home.to_string_lossy()) { PathBuf::from(d) } else { env.sys(d) })
        .find(|p| p.is_file())
}

fn generated_entry(a: &App) -> Result<String> {
    let exec = a.exec.as_deref().context("app has no launcher and no known executable")?;
    let terminal = !a.has_tag("gui-app");
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec=\"{}\"\nIcon=application-x-executable\nTerminal={}\n{MARKER}\n",
        a.display_name.replace('\n', " "),
        a.summary.replace('\n', " "),
        exec.replace('"', "\\\""),
        terminal
    ))
}

fn entry_text(env: &Env, a: &App) -> Result<String> {
    match desktop_source(env, a) {
        Some(p) => {
            let mut t = std::fs::read_to_string(&p)?;
            if !t.contains(MARKER) {
                // Insert our marker into the main group so we know we created this copy.
                t = t.replacen("[Desktop Entry]\n", &format!("[Desktop Entry]\n{MARKER}\n"), 1);
            }
            Ok(t)
        }
        None => generated_entry(a),
    }
}

fn gsettings_favorites(env: &Env) -> Result<Vec<String>> {
    if env.fixture {
        bail!("dock is not available in fixture mode");
    }
    let favs = crate::scan::dock_favorites(env);
    let out = Command::new("gsettings").args(["get", "org.gnome.shell", "favorite-apps"]).output();
    match out {
        Ok(o) if o.status.success() => Ok(favs),
        _ => bail!("GNOME Shell favourites (org.gnome.shell favorite-apps) are not available in this session"),
    }
}

fn gsettings_set_favorites(list: &[String]) -> Result<()> {
    let v = format!("[{}]", list.iter().map(|x| format!("'{}'", x.replace('\'', ""))).collect::<Vec<_>>().join(", "));
    let st = Command::new("gsettings").args(["set", "org.gnome.shell", "favorite-apps", &v]).status().context("run gsettings")?;
    if !st.success() {
        bail!("gsettings set favorite-apps failed");
    }
    Ok(())
}

pub fn shortcut_add(env: &Env, a: &App, target: ShortcutTarget) -> Result<String> {
    let id = desktop_id(a);
    match target {
        ShortcutTarget::Desktop => {
            let dir = env.home.join("Desktop");
            if !dir.is_dir() {
                bail!("~/Desktop does not exist");
            }
            let p = dir.join(format!("{id}.desktop"));
            std::fs::write(&p, entry_text(env, a)?)?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
            let _ = Command::new("gio").args(["set", &p.to_string_lossy(), "metadata::trusted", "true"]).stderr(Stdio::null()).status();
            Ok(p.to_string_lossy().into_owned())
        }
        ShortcutTarget::Menu => {
            let dir = env.home.join(".local/share/applications");
            std::fs::create_dir_all(&dir)?;
            let p = dir.join(format!("{id}.desktop"));
            if p.exists() {
                bail!("{} already exists", p.display());
            }
            std::fs::write(&p, entry_text(env, a)?)?;
            Ok(p.to_string_lossy().into_owned())
        }
        ShortcutTarget::Dock => {
            let mut favs = gsettings_favorites(env)?;
            let file = format!("{id}.desktop");
            if desktop_source(env, a).is_none() {
                shortcut_add(env, a, ShortcutTarget::Menu)?;
            }
            if !favs.contains(&file) {
                favs.push(file.clone());
                gsettings_set_favorites(&favs)?;
            }
            Ok(file)
        }
    }
}

pub fn shortcut_remove(env: &Env, a: &App, target: ShortcutTarget) -> Result<String> {
    let id = desktop_id(a);
    match target {
        ShortcutTarget::Desktop => {
            let p = env.home.join("Desktop").join(format!("{id}.desktop"));
            if !p.exists() {
                bail!("no desktop shortcut at {}", p.display());
            }
            std::fs::remove_file(&p)?;
            Ok(p.to_string_lossy().into_owned())
        }
        ShortcutTarget::Menu => {
            let p = env.home.join(".local/share/applications").join(format!("{id}.desktop"));
            let t = std::fs::read_to_string(&p).with_context(|| format!("no menu entry at {}", p.display()))?;
            if !t.contains(MARKER) {
                bail!("{} was not created by SpaceLens; not removing", p.display());
            }
            std::fs::remove_file(&p)?;
            Ok(p.to_string_lossy().into_owned())
        }
        ShortcutTarget::Dock => {
            let mut favs = gsettings_favorites(env)?;
            let file = format!("{id}.desktop");
            let before = favs.len();
            favs.retain(|f| f != &file);
            if favs.len() == before {
                bail!("{file} is not in the dock");
            }
            gsettings_set_favorites(&favs)?;
            Ok(file)
        }
    }
}

/// Hide an app from the menu without root: user override with `NoDisplay=true`.
pub fn hide(env: &Env, a: &App, hidden: bool) -> Result<String> {
    let src = desktop_source(env, a).context("app has no .desktop entry")?;
    let id = desktop_id(a);
    let p = env.home.join(".local/share/applications").join(format!("{id}.desktop"));
    if hidden {
        let mut t = std::fs::read_to_string(&src)?;
        t = t.lines().filter(|l| !l.starts_with("NoDisplay=")).collect::<Vec<_>>().join("\n");
        t = t.replacen("[Desktop Entry]", &format!("[Desktop Entry]\nNoDisplay=true\n{MARKER}"), 1);
        std::fs::create_dir_all(p.parent().context("no parent")?)?;
        std::fs::write(&p, t)?;
    } else {
        let t = std::fs::read_to_string(&p).context("app is not hidden by SpaceLens")?;
        if !t.contains(MARKER) {
            bail!("override was not created by SpaceLens");
        }
        std::fs::remove_file(&p)?;
    }
    Ok(p.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyzers_are_never_file_managers() {
        assert!(is_analyzer("org.gnome.baobab.desktop"));
        assert!(is_analyzer("org.kde.filelight.desktop"));
        assert!(!is_analyzer("org.gnome.Nautilus.desktop"));
        assert!(!is_analyzer("org.gnome.Files.desktop"));
    }

    #[test]
    fn uri_and_exec() {
        assert_eq!(file_uri(Path::new("/home/u/My App/é'x")), "file:///home/u/My%20App/%C3%A9%27x");
        assert_eq!(exec_argv("nautilus --new-window %U", "/a b"), vec!["nautilus", "--new-window", "/a b"]);
        assert_eq!(exec_argv("\"/opt/My FM/fm\" %i %c %f 100%%", "/x"), vec!["/opt/My FM/fm", "/x", "100%"]);
        assert_eq!(exec_argv("fm", "/x"), vec!["fm"]);
    }

    #[test]
    fn menu_and_hide() {
        let d = tempfile::tempdir().unwrap();
        let env = Env::detect(crate::env::EnvOverrides { root: Some(d.path().into()), ..Default::default() });
        std::fs::create_dir_all(env.sys("/usr/share/applications")).unwrap();
        std::fs::write(env.sys("/usr/share/applications/foo.desktop"), "[Desktop Entry]\nName=Foo\nExec=foo\n").unwrap();
        let a = App {
            id: "apt:foo".into(),
            display_name: "Foo".into(),
            desktop_files: vec!["/usr/share/applications/foo.desktop".into()],
            ..Default::default()
        };
        let p = hide(&env, &a, true).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("NoDisplay=true"));
        hide(&env, &a, false).unwrap();
        assert!(!Path::new(&p).exists());
        let cli =
            App { id: "manual:bin-x".into(), display_name: "x".into(), exec: Some("/home/u/.local/bin/x".into()), ..Default::default() };
        let m = shortcut_add(&env, &cli, ShortcutTarget::Menu).unwrap();
        assert!(std::fs::read_to_string(&m).unwrap().contains("Terminal=true"));
        shortcut_remove(&env, &cli, ShortcutTarget::Menu).unwrap();
        assert!(shortcut_add(&env, &cli, ShortcutTarget::Dock).is_err());
    }
}
