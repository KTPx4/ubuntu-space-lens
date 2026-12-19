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
/// Last resort when no registered handler is usable (e.g. `xdg-utils` missing, only an analyser registered).
const FILE_MANAGERS: [&str; 13] = [
    "cosmic-files",
    "nautilus",
    "nemo",
    "caja",
    "thunar",
    "dolphin",
    "pcmanfm",
    "pcmanfm-qt",
    "io.elementary.files",
    "peony",
    "dde-file-manager",
    "spacefm",
    "konqueror",
];
const DIR_MIME: &str = "inode/directory";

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

/// XDG base directories and `PATH`, read once per call. Explicit so tests can use a fixture.
#[derive(Debug, Clone, Default)]
struct Xdg {
    config_home: PathBuf,
    config_dirs: Vec<PathBuf>,
    data_home: PathBuf,
    data_dirs: Vec<PathBuf>,
    /// `XDG_CURRENT_DESKTOP` entries, lowercased, in order.
    desktops: Vec<String>,
    path: Vec<PathBuf>,
}

impl Xdg {
    fn from_env() -> Xdg {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let list = |k: &str, def: &str| -> Vec<PathBuf> {
            var(k).unwrap_or_else(|| def.into()).split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect()
        };
        let home = var("HOME").map(PathBuf::from).unwrap_or_default();
        Xdg {
            config_home: var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config")),
            config_dirs: list("XDG_CONFIG_DIRS", "/etc/xdg"),
            data_home: var("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share")),
            data_dirs: list("XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
            desktops: var("XDG_CURRENT_DESKTOP").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(str::to_lowercase).collect(),
            path: std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default(),
        }
    }

    /// `applications` directories, most important first.
    fn app_dirs(&self) -> Vec<PathBuf> {
        std::iter::once(&self.data_home).chain(&self.data_dirs).map(|d| d.join("applications")).collect()
    }

    /// `mimeapps.list` files in the precedence order of the XDG MIME Applications spec:
    /// per directory, the `$desktop-mimeapps.list` files first, then `mimeapps.list`.
    fn mimeapps_lists(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.config_home.clone()];
        dirs.extend(self.config_dirs.iter().cloned());
        dirs.extend(self.app_dirs());
        let mut out = Vec::new();
        for d in dirs {
            out.extend(self.desktops.iter().map(|de| d.join(format!("{de}-mimeapps.list"))));
            out.push(d.join("mimeapps.list"));
        }
        out
    }

    /// Resolve a program like `execvp` would: a path as is, a bare name through `PATH`.
    fn which(&self, prog: &str) -> Option<PathBuf> {
        let is_exec = |p: &Path| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        if prog.contains('/') {
            let p = PathBuf::from(prog);
            return is_exec(&p).then_some(p);
        }
        self.path.iter().map(|d| d.join(prog)).find(|p| is_exec(p))
    }
}

/// `key=value` pairs of one `[group]` of a desktop-entry style file (desktop entry, mimeapps.list, mimeinfo.cache).
fn ini_group<'a>(text: &'a str, group: &str) -> Vec<(&'a str, &'a str)> {
    let mut inside = false;
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == format!("[{group}]");
        } else if inside && let Some((k, v)) = line.split_once('=') {
            out.push((k.trim(), v.trim()));
        }
    }
    out
}

/// Desktop ids listed for `mime` in one group (`a.desktop;b.desktop;`).
fn ini_ids(text: &str, group: &str, mime: &str) -> Vec<String> {
    ini_group(text, group)
        .into_iter()
        .filter(|(k, _)| *k == mime)
        .flat_map(|(_, v)| v.split(';').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect::<Vec<_>>())
        .collect()
}

/// Desktop ids in `dir` whose `MimeType=` lists `mime` (used when a directory has no `mimeinfo.cache`).
/// shortcut: subdirectories (`kde4/foo.desktop` = id `kde4-foo.desktop`) are not walked; add if a distro needs it.
fn ids_with_mime(dir: &Path, mime: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut ids: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(e.path()).ok().filter(|_| name.ends_with(".desktop"))?;
            ini_group(&text, "Desktop Entry")
                .iter()
                .any(|(k, v)| *k == "MimeType" && v.split(';').any(|m| m.trim() == mime))
                .then_some(name)
        })
        .collect();
    ids.sort();
    ids
}

/// Desktop ids registered for `inode/directory`, in XDG MIME Applications spec order: every
/// `[Default Applications]` entry (desktop-specific lists first), then `[Added Associations]`, then
/// `mimeinfo.cache` of each data dir, minus `[Removed Associations]`. Never asks `xdg-mime`/`gio`.
fn directory_handlers(x: &Xdg) -> Vec<String> {
    let lists: Vec<String> = x.mimeapps_lists().iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect();
    let group = |g: &str| -> Vec<String> { lists.iter().flat_map(|t| ini_ids(t, g, DIR_MIME)).collect() };
    let removed = group("Removed Associations");
    let mut assoc = group("Added Associations");
    for d in x.app_dirs() {
        match std::fs::read_to_string(d.join("mimeinfo.cache")) {
            Ok(t) => assoc.extend(ini_ids(&t, "MIME Cache", DIR_MIME)),
            Err(_) => assoc.extend(ids_with_mime(&d, DIR_MIME)),
        }
    }
    let mut out = group("Default Applications");
    out.extend(assoc.into_iter().filter(|id| !removed.contains(id)));
    let mut seen = std::collections::HashSet::new();
    out.retain(|id| seen.insert(id.clone()));
    out
}

/// argv for one handler, or `None` when it must be skipped: a disk analyser, `Hidden=true`, not an
/// application, a terminal program, no `Exec=`, or its `TryExec`/program is not installed.
/// shortcut: `OnlyShowIn`/`NotShowIn` are ignored (not used by file managers' directory handlers).
fn handler_argv(x: &Xdg, id: &str, entry: &str, target: &str) -> Option<Vec<String>> {
    let kv = ini_group(entry, "Desktop Entry");
    let get = |k: &str| kv.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
    let exec = get("Exec")?;
    if is_analyzer(id)
        || is_analyzer(exec)
        || get("Hidden") == Some("true")
        || get("Terminal") == Some("true")
        || get("Type").is_some_and(|t| t != "Application")
        || get("TryExec").is_some_and(|t| x.which(t).is_none())
    {
        return None;
    }
    let argv = exec_argv(exec, target);
    x.which(argv.first()?)?;
    Some(argv)
}

/// Commands to try, in order: usable registered handlers, then known file managers found on `PATH`.
fn file_manager_commands(x: &Xdg, target: &str) -> Vec<(String, Vec<String>)> {
    let dirs = x.app_dirs();
    let mut out: Vec<(String, Vec<String>)> = directory_handlers(x)
        .into_iter()
        .filter_map(|id| {
            let text = dirs.iter().find_map(|d| std::fs::read_to_string(d.join(&id)).ok())?;
            let argv = handler_argv(x, &id, &text, target)?;
            Some((id, argv))
        })
        .collect();
    let prog = |a: &[String]| a.first().map(|p| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    for fm in FILE_MANAGERS {
        if x.which(fm).is_some() && !out.iter().any(|(_, a)| prog(a).as_deref() == Some(fm)) {
            out.push((fm.to_string(), vec![fm.to_string(), target.to_string()]));
        }
    }
    out
}

/// True when `/proc/self/cgroup` puts this process in a systemd service (the daemon). A child started
/// there counts against the unit's `MemoryMax` and is killed with it on restart (`KillMode=control-group`).
fn in_service_cgroup(cgroup: &str) -> bool {
    cgroup.lines().filter_map(|l| l.splitn(3, ':').nth(2)).any(|p| p.rsplit('/').next().is_some_and(|u| u.ends_with(".service")))
}

fn spawn_detached(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    session_bus(cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()
}

/// Wait for the child in a thread so a long-running daemon keeps no zombies.
fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

/// Start a file manager detached (own process group). From a service cgroup it goes through
/// `systemd-run --user --scope --collect` so it leaves the daemon's cgroup; a direct spawn is the fallback.
fn launch(x: &Xdg, argv: &[String], leave_service: bool) -> std::io::Result<&'static str> {
    let (prog, args) = argv.split_first().ok_or_else(|| std::io::Error::other("empty command"))?;
    if leave_service && let Some(sr) = x.which("systemd-run") {
        let mut cmd = Command::new(sr);
        cmd.args(["--user", "--scope", "--collect", "--quiet", "--"]).args(argv);
        if let Ok(mut child) = spawn_detached(&mut cmd) {
            // systemd-run exits at once when it cannot create the scope; otherwise it becomes the program.
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
            let mut failed = false;
            while std::time::Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(st)) => {
                        failed = !st.success();
                        break;
                    }
                    Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
                    Err(_) => break,
                }
            }
            if !failed {
                reap(child);
                return Ok("systemd-run scope");
            }
        }
    }
    let mut cmd = Command::new(prog);
    cmd.args(args);
    reap(spawn_detached(&mut cmd)?);
    Ok("direct")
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

/// `gdbus call --session` and its stdout, or `None` when it failed.
fn gdbus(x: &Xdg, dest: &str, object: &str, method: &str, args: &[&str]) -> Option<String> {
    let gdbus = x.which("gdbus")?;
    let mut cmd = Command::new(gdbus);
    session_bus(&mut cmd);
    cmd.args(["call", "--session", "--timeout", "3", "--dest", dest, "--object-path", object, "--method", method]).args(args);
    let out = cmd.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

const FM1: &str = "org.freedesktop.FileManager1";

/// Whether a `FileManager1` service runs or can be D-Bus activated. Calling it blindly costs the
/// full call timeout on desktops without one (COSMIC, XFCE, plain X sessions).
fn file_manager1_available(x: &Xdg) -> bool {
    let bus = |method: &str, args: &[&str]| gdbus(x, "org.freedesktop.DBus", "/org/freedesktop/DBus", method, args);
    bus("org.freedesktop.DBus.NameHasOwner", &[FM1]).is_some_and(|o| o.trim() == "(true,)")
        || bus("org.freedesktop.DBus.ListActivatableNames", &[]).is_some_and(|o| o.contains(&format!("'{FM1}'")))
}

/// Ask the file manager (`org.freedesktop.FileManager1`) to show a folder, or to select a file.
/// Works for any FileManager1 implementation and never involves `inode/directory` handlers.
fn show_via_dbus(x: &Xdg, path: &Path, select: bool) -> bool {
    let method = format!("{FM1}.{}", if select { "ShowItems" } else { "ShowFolders" });
    gdbus(x, FM1, "/org/freedesktop/FileManager1", &method, &[&format!("['{}']", file_uri(path)), "''"]).is_some()
}

/// Open `dir` in a file manager, never a disk analyser. Returns how it was opened.
fn open_in_file_manager(x: &Xdg, dir: &Path, leave_service: bool) -> Result<String> {
    let target = dir.to_string_lossy();
    let mut tried = Vec::new();
    for (name, argv) in file_manager_commands(x, &target) {
        match launch(x, &argv, leave_service) {
            Ok(how) => return Ok(format!("{name} ({how})")),
            Err(e) => tried.push(format!("{name}: {e}")),
        }
    }
    bail!(
        "no file manager found: org.freedesktop.FileManager1 is not available, no usable inode/directory handler is registered \
         and none of {} is installed{}",
        FILE_MANAGERS.join(", "),
        if tried.is_empty() { String::new() } else { format!(" (failed: {})", tried.join("; ")) }
    )
}

/// Show the app's folder in the file manager: D-Bus `FileManager1` first when it runs or is activatable
/// (`ShowItems` selects the app's own file, `ShowFolders` opens a folder), then the registered
/// `inode/directory` handlers in XDG order, then known file managers. Never a disk analyser, never
/// `xdg-open`/`gio open` (they cannot skip analysers). Callers with a desktop session (GUI, CLI, MCP)
/// run this in their own process (D-40); in the daemon the child leaves the service cgroup.
pub fn open_folder(env: &Env, a: &App, dry_run: bool) -> Result<PathBuf> {
    let dir = open_target(env, a).context("no existing folder known for this app")?;
    if !dry_run {
        let x = Xdg::from_env();
        let file = a.location.as_deref().map(PathBuf::from).filter(|p| p.is_file());
        let shown =
            file_manager1_available(&x) && (file.as_deref().is_some_and(|f| show_via_dbus(&x, f, true)) || show_via_dbus(&x, &dir, false));
        if !shown {
            let leave_service = in_service_cgroup(&std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default());
            open_in_file_manager(&x, &dir, leave_service)?;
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

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn fake_bin(dir: &Path, name: &str) {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        write(&p, "#!/bin/sh\n");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// This host's case: GNOME's list names a missing Nautilus and then Baobab, the cache lists Baobab
    /// before CosmicFiles, and there is no `xdg-mime` on PATH. CosmicFiles must come first, Baobab never.
    #[test]
    fn directory_handlers_skip_analysers_hidden_and_missing() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path();
        let (bin, share, local) = (t.join("bin"), t.join("usr/share"), t.join("home/.local/share"));
        for b in ["baobab", "cosmic-files", "ranger", "thunar"] {
            fake_bin(&bin, b);
        }
        let x = Xdg {
            config_home: t.join("home/.config"),
            config_dirs: vec![t.join("etc/xdg")],
            data_home: local.clone(),
            data_dirs: vec![t.join("usr/local/share"), share.clone()],
            desktops: vec!["ubuntu".into(), "gnome".into()],
            path: vec![bin.clone()],
        };
        let apps = share.join("applications");
        write(
            &apps.join("gnome-mimeapps.list"),
            "[Default Applications]\ninode/directory=org.gnome.Nautilus.desktop;org.gnome.baobab.desktop\n",
        );
        write(
            &apps.join("mimeinfo.cache"),
            "[MIME Cache]\ninode/directory=org.gnome.baobab.desktop;com.system76.CosmicFiles.desktop;ranger.desktop;\
             hidden.desktop;gone.desktop;removed.desktop;thunar.desktop;\n",
        );
        write(&apps.join("org.gnome.baobab.desktop"), "[Desktop Entry]\nType=Application\nExec=baobab %U\n");
        write(
            &apps.join("com.system76.CosmicFiles.desktop"),
            "[Desktop Entry]\nType=Application\nTryExec=cosmic-files\nExec=cosmic-files %U\n[Desktop Action new]\nExec=baobab\n",
        );
        write(&apps.join("ranger.desktop"), "[Desktop Entry]\nType=Application\nTerminal=true\nExec=ranger %F\n");
        write(&apps.join("hidden.desktop"), "[Desktop Entry]\nHidden=true\nExec=thunar %F\n");
        write(&apps.join("gone.desktop"), "[Desktop Entry]\nTryExec=not-installed\nExec=thunar %F\n");
        write(&apps.join("removed.desktop"), "[Desktop Entry]\nExec=thunar %F\n");
        write(&apps.join("thunar.desktop"), "[Desktop Entry]\nExec=thunar %F\n");
        write(&x.config_home.join("mimeapps.list"), "[Removed Associations]\ninode/directory=removed.desktop;\n");
        // No mimeinfo.cache in the user dir: entries are found through their own MimeType=.
        write(&local.join("applications/user-fm.desktop"), "[Desktop Entry]\nMimeType=text/plain;inode/directory;\nExec=gone-fm %U\n");

        let ids = directory_handlers(&x);
        assert_eq!(ids[..3], ["org.gnome.Nautilus.desktop", "org.gnome.baobab.desktop", "user-fm.desktop"]);
        assert!(!ids.contains(&"removed.desktop".to_string()));

        let cmds = file_manager_commands(&x, "/opt/My App");
        let names: Vec<&str> = cmds.iter().map(|(n, _)| n.as_str()).collect();
        // thunar.desktop is a handler, so the plain `thunar` fallback is not added again.
        assert_eq!(names, ["com.system76.CosmicFiles.desktop", "thunar.desktop"]);
        assert_eq!(cmds[0].1, ["cosmic-files", "/opt/My App"]);
        assert!(cmds.iter().all(|(_, a)| !a[0].contains("baobab")), "{cmds:?}");
    }

    #[test]
    fn known_file_managers_when_only_an_analyser_is_registered() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        for b in ["baobab", "nemo", "cosmic-files"] {
            fake_bin(&bin, b);
        }
        let x = Xdg { data_dirs: vec![d.path().join("share")], path: vec![bin], ..Default::default() };
        write(&d.path().join("share/applications/mimeinfo.cache"), "[MIME Cache]\ninode/directory=org.gnome.baobab.desktop;\n");
        write(&d.path().join("share/applications/org.gnome.baobab.desktop"), "[Desktop Entry]\nExec=baobab %U\n");
        let cmds = file_manager_commands(&x, "/x");
        assert_eq!(cmds.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["cosmic-files", "nemo"]);
        assert!(file_manager_commands(&Xdg::default(), "/x").is_empty());
    }

    #[test]
    fn service_cgroup_detection() {
        assert!(in_service_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/slens.service\n"));
        assert!(in_service_cgroup("1:name=systemd:/user.slice/user-1000.slice/user@1000.service/app.slice/slens.service\n"));
        assert!(!in_service_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-x-1.scope\n"));
        assert!(!in_service_cgroup("0::/user.slice/user-1000.slice/session-2.scope\n"));
        assert!(!in_service_cgroup("0::/\n"));
        assert!(!in_service_cgroup(""));
    }

    #[test]
    fn launch_runs_the_command_detached() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let (script, mark) = (d.path().join("fm"), d.path().join("launched"));
        write(&script, &format!("#!/bin/sh\necho \"$1\" > '{}'\n", mark.display()));
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let x = Xdg { path: vec![d.path().into()], ..Default::default() };
        // No systemd-run on this PATH: the direct spawn is used even when asked to leave the service.
        assert_eq!(launch(&x, &[script.to_string_lossy().into_owned(), "/a b".into()], true).unwrap(), "direct");
        for _ in 0..100 {
            if std::fs::read_to_string(&mark).is_ok_and(|s| s == "/a b\n") {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("fake file manager did not run");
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
