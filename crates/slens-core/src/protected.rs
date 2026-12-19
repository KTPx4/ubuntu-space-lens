//! Protected list. Enforced in the client (planner) AND again inside the
//! root helper, which never trusts the client.

use std::collections::HashSet;

/// Built-in protected apt package patterns (`*` is a wildcard).
pub const BUILTIN_APT: &[&str] = &[
    "pop-desktop",
    "pop-session",
    "pop-default-settings",
    "ubuntu-desktop",
    "ubuntu-desktop-minimal",
    "ubuntu-minimal",
    "ubuntu-standard",
    "ubuntu-session",
    "systemd",
    "systemd-sysv",
    "systemd-boot*",
    "init",
    "grub*",
    "shim-signed",
    "kernelstub",
    "xorg",
    "xorg-*",
    "xserver-xorg*",
    "gdm3",
    "gnome-shell",
    "gnome-session*",
    "mutter",
    "network-manager",
    "apt",
    "dpkg",
    "libc6",
    "libc-bin",
    "base-files",
    "base-passwd",
    "bash",
    "coreutils",
    "login",
    "passwd",
    "sudo",
    "polkitd",
    "pkexec",
    "policykit-1",
    "dbus",
    "dbus-broker",
    "initramfs-tools*",
    "linux-system76",
    "linux-generic*",
    "linux-image-generic*",
    "linux-firmware",
    "snapd",
    "flatpak",
];

/// Built-in protected snaps.
pub const BUILTIN_SNAP: &[&str] = &["snapd"];

/// systemd units (system and user managers) SpaceLens never stops.
/// Matched against the raw unit name (systemd escaping kept, e.g. `\x2d`).
pub const PROTECTED_UNITS: &[&str] = &[
    "systemd-*",
    "dbus*",
    "polkit*",
    "gdm*",
    "cosmic-greeter*",
    "display-manager*",
    "lightdm*",
    "sddm*",
    "NetworkManager*",
    "wpa_supplicant*",
    "user@*",
    "user-runtime-dir@*",
    "session-*.scope",
    "init.scope",
    "getty@*",
    "serial-getty@*",
    "autovt@*",
    "ssh*",
    "udisks2*",
    "upower*",
    "accounts-daemon*",
    "slens*",
    "kirocrew*",
    "pipewire*",
    "wireplumber*",
    "xdg-desktop-portal*",
    "xdg-document-portal*",
    "xdg-permission-store*",
    "gnome-keyring*",
    "gpg-agent*",
    "org.gnome.Shell*",
    "gnome-session*",
    "org.gnome.SettingsDaemon.*",
    "cosmic-session*",
    "cosmic-comp*",
    "at-spi*",
];

/// Process names (exe basename or `comm`) SpaceLens never signals: init, the
/// display server and compositor, session, bus, audio, portals, keyring and
/// polkit agents, ssh, SpaceLens itself and the Kiro gateway.
pub const PROTECTED_PROCESSES: &[&str] = &[
    "systemd",
    "systemd-*",
    "init",
    "(sd-pam)",
    "Xorg",
    "Xwayland",
    "X",
    "gnome-shell",
    "gnome-session*",
    "gdm*",
    "mutter*",
    "kwin*",
    "plasmashell",
    "ksmserver",
    "sway",
    "Hyprland",
    "weston",
    "cosmic-comp",
    "cosmic-session",
    "cosmic-greeter*",
    "cosmic-osd",
    "lightdm*",
    "sddm*",
    "dbus-daemon",
    "dbus-broker*",
    "dbus-launch",
    "pipewire*",
    "wireplumber",
    "pulseaudio",
    "xdg-desktop-portal*",
    "xdg-document-portal",
    "xdg-permission-store",
    "*polkit*",
    "gnome-keyring*",
    "ssh-agent",
    "sshd*",
    "gpg-agent",
    "login",
    "agetty",
    "at-spi*",
    "kirocrew*",
    "kiro-cli*",
    "slens",
    "slens-helper",
    "spacelens-gui",
];

/// Length of a kernel `comm` that was cut (TASK_COMM_LEN - 1).
const COMM_MAX: usize = 15;

/// Why a process name is protected. `exe_base` is the executable's file name
/// (may be empty when unreadable), `comm` the kernel's short name.
pub fn process_reason(exe_base: &str, comm: &str) -> Option<String> {
    for pat in PROTECTED_PROCESSES {
        if !exe_base.is_empty() && glob_match(pat, exe_base) {
            return Some(format!("{exe_base} is a protected system or session process ('{pat}')"));
        }
        // A cut comm can only be compared with the pattern cut the same way.
        let cut: String = pat.chars().take(COMM_MAX).collect();
        let pat_c = if comm.len() == COMM_MAX && !cut.ends_with('*') { format!("{cut}*") } else { cut };
        if !comm.is_empty() && (glob_match(pat, comm) || (comm.len() == COMM_MAX && glob_match(&pat_c, comm))) {
            return Some(format!("{comm} is a protected system or session process ('{pat}')"));
        }
    }
    None
}

/// Why a unit is protected (built-in list plus extra patterns, e.g. from
/// `/etc/slens/protected.list`), or `None`.
pub fn unit_reason(unit: &str, extra: &[String]) -> Option<String> {
    PROTECTED_UNITS
        .iter()
        .copied()
        .chain(extra.iter().map(String::as_str))
        .find(|p| glob_match(p, unit))
        .map(|p| format!("unit {unit} matches protected pattern '{p}'"))
}

fn unit_chars_ok(u: &str, extra: &[char]) -> bool {
    !u.is_empty()
        && u.len() <= 255
        && u.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && u.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | ':' | '-') || extra.contains(&c))
}

/// A system service the root helper may stop: `^[A-Za-z0-9@._:-]+\.service$`.
pub fn is_valid_system_unit(u: &str) -> bool {
    unit_chars_ok(u, &[]) && u.ends_with(".service") && u.len() > ".service".len()
}

/// A user unit SpaceLens may stop with `systemctl --user`: a `.service` or
/// `.scope`, systemd escapes (`\x2d`) allowed. Never a slice or target.
pub fn is_valid_user_unit(u: &str) -> bool {
    unit_chars_ok(u, &['\\']) && (u.ends_with(".service") || u.ends_with(".scope")) && !u.contains("..")
}

/// Simple glob: `*` matches any run of characters. No other metacharacters.
pub fn glob_match(pattern: &str, s: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == s;
    }
    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if i == 0 {
            if !s.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if i == parts.len() - 1 {
            return s.len() >= pos + part.len() && s[pos..].ends_with(part);
        } else if let Some(found) = s[pos..].find(part) {
            pos += found + part.len();
        } else {
            return false;
        }
    }
    true
}

/// Running kernel release (`uname -r`).
pub fn kernel_release() -> String {
    // SAFETY: utsname is plain old data; uname fills it and returns 0 on success.
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) != 0 {
            return String::new();
        }
        std::ffi::CStr::from_ptr(u.release.as_ptr()).to_string_lossy().into_owned()
    }
}

/// Context needed to decide whether a package is protected.
#[derive(Debug, Clone, Default)]
pub struct ProtectCtx {
    pub running_kernel: String,
    /// Names of packages with `Essential: yes` or `Protected: yes`.
    pub essential: HashSet<String>,
    /// Extra patterns from configuration.
    pub extra: Vec<String>,
    /// Kernel release of the newest installed `linux-image-*` (kept as fallback).
    pub newest_kernel: Option<String>,
}

fn base_name(name: &str) -> &str {
    name.split(':').next().unwrap_or(name)
}

/// Kernel release encoded in a kernel package name, e.g.
/// `linux-image-6.8.0-31-generic` -> `6.8.0-31-generic`.
pub fn kernel_pkg_release(name: &str) -> Option<&str> {
    let n = base_name(name);
    for pre in ["linux-image-unsigned-", "linux-image-", "linux-modules-extra-", "linux-modules-", "linux-headers-"] {
        if let Some(rest) = n.strip_prefix(pre)
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return Some(rest);
        }
    }
    None
}

impl ProtectCtx {
    /// Build from parsed dpkg packages.
    pub fn from_packages(pkgs: &[crate::dpkg::DpkgPackage], extra: Vec<String>) -> Self {
        let running_kernel = kernel_release();
        let mut essential = HashSet::new();
        let mut newest: Option<(Vec<u64>, String)> = None;
        for p in pkgs.iter().filter(|p| p.installed) {
            if p.essential || p.protected_field {
                essential.insert(p.name.clone());
            }
            if p.name.starts_with("linux-image-")
                && let Some(rel) = kernel_pkg_release(&p.name)
            {
                let key = version_key(rel);
                if newest.as_ref().is_none_or(|(k, _)| key > *k) {
                    newest = Some((key, rel.to_string()));
                }
            }
        }
        ProtectCtx { running_kernel, essential, extra, newest_kernel: newest.map(|(_, r)| r) }
    }

    /// Why an apt package is protected, or `None` if it is not.
    pub fn apt_reason(&self, name: &str) -> Option<String> {
        let n = base_name(name);
        if self.essential.contains(n) {
            return Some(format!("{n} is an Essential/Protected package"));
        }
        if let Some(rel) = kernel_pkg_release(n) {
            if !self.running_kernel.is_empty() && rel == self.running_kernel && !n.starts_with("linux-headers-") {
                return Some(format!("{n} belongs to the running kernel {rel}"));
            }
            if self.newest_kernel.as_deref() == Some(rel) && !n.starts_with("linux-headers-") {
                return Some(format!("{n} belongs to the newest installed kernel {rel} (kept as boot fallback)"));
            }
        }
        for pat in BUILTIN_APT {
            if glob_match(pat, n) {
                return Some(format!("{n} matches built-in protected pattern '{pat}'"));
            }
        }
        for pat in &self.extra {
            if glob_match(pat, n) {
                return Some(format!("{n} matches configured protected pattern '{pat}'"));
            }
        }
        None
    }

    pub fn snap_reason(&self, name: &str) -> Option<String> {
        BUILTIN_SNAP
            .iter()
            .copied()
            .chain(self.extra.iter().map(String::as_str))
            .find(|p| glob_match(p, name))
            .map(|p| format!("snap {name} matches protected pattern '{p}'"))
    }
}

/// Numeric sort key for a kernel release like `6.8.0-31-generic`.
pub fn version_key(rel: &str) -> Vec<u64> {
    rel.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ProtectCtx {
        ProtectCtx {
            running_kernel: "6.8.0-31-generic".into(),
            essential: ["coreutils".to_string(), "tar".to_string()].into_iter().collect(),
            extra: vec!["my-critical-*".into()],
            newest_kernel: Some("6.9.1-10-generic".into()),
        }
    }

    #[test]
    fn glob() {
        assert!(glob_match("grub*", "grub-efi-amd64"));
        assert!(glob_match("xorg-*", "xorg-docs"));
        assert!(!glob_match("xorg-*", "xorg"));
        assert!(glob_match("*-dev", "libfoo-dev"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
        assert!(glob_match("apt", "apt"));
        assert!(!glob_match("apt", "aptitude"));
    }

    #[test]
    fn protects_pop_desktop_and_running_kernel() {
        let c = ctx();
        assert!(c.apt_reason("pop-desktop").is_some());
        assert!(c.apt_reason("linux-image-6.8.0-31-generic").is_some());
        assert!(c.apt_reason("linux-modules-6.8.0-31-generic").is_some());
        assert!(c.apt_reason("linux-image-6.9.1-10-generic").is_some());
        assert!(c.apt_reason("linux-image-6.5.0-1-generic").is_none());
        assert!(c.apt_reason("linux-headers-6.8.0-31-generic").is_none());
        assert!(c.apt_reason("tar").is_some());
        assert!(c.apt_reason("libc6:i386").is_some());
        assert!(c.apt_reason("my-critical-tool").is_some());
        assert!(c.apt_reason("cowsay").is_none());
        assert!(c.snap_reason("snapd").is_some());
        assert!(c.snap_reason("firefox").is_none());
    }

    #[test]
    fn protects_session_processes_and_units() {
        assert!(process_reason("gnome-shell", "gnome-shell").is_some());
        assert!(process_reason("", "gnome-session-b").is_some());
        assert!(process_reason("xdg-desktop-portal-gtk", "xdg-desktop-por").is_some());
        assert!(process_reason("", "xdg-desktop-por").is_some());
        assert!(process_reason("polkit-gnome-authentication-agent-1", "polkit-gnome-au").is_some());
        assert!(process_reason("python3.12", "kirocrew").is_some());
        assert!(process_reason("kiro-cli-chat", "kiro-cli-chat").is_some());
        assert!(process_reason("spacelens-gui", "spacelens-gui").is_some());
        assert!(process_reason("chrome", "chrome").is_none());
        assert!(process_reason("sleep", "sleep").is_none());
        assert!(process_reason("", "xorg-something").is_none());
        for u in ["dbus.service", "systemd-journald.service", "user@1000.service", "session-2.scope", "slens.service", "sshd.service"] {
            assert!(unit_reason(u, &[]).is_some(), "{u}");
        }
        assert!(unit_reason("cups.service", &[]).is_none());
        assert!(unit_reason("cups.service", &["cups*".into()]).is_some());
    }

    #[test]
    fn unit_names() {
        assert!(is_valid_system_unit("cups.service"));
        assert!(is_valid_system_unit("getty@tty1.service"));
        assert!(!is_valid_system_unit("cups.scope"));
        assert!(!is_valid_system_unit("-x.service"));
        assert!(!is_valid_system_unit(".service"));
        assert!(!is_valid_system_unit("a b.service"));
        assert!(!is_valid_system_unit("app-gnome-google\\x2dchrome-1.service"));
        assert!(is_valid_user_unit("app-gnome-google\\x2dchrome-219199.scope"));
        assert!(is_valid_user_unit("ibus-bamboo.service"));
        assert!(!is_valid_user_unit("app.slice"));
        assert!(!is_valid_user_unit("default.target"));
        assert!(!is_valid_user_unit("--all.service"));
        assert!(!is_valid_user_unit("a;b.service"));
    }

    #[test]
    fn kernel_release_parse() {
        assert_eq!(kernel_pkg_release("linux-image-6.8.0-31-generic"), Some("6.8.0-31-generic"));
        assert_eq!(kernel_pkg_release("linux-image-generic"), None);
        assert!(version_key("6.10.0-1") > version_key("6.9.12-5"));
    }
}
