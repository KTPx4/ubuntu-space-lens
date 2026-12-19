//! Automatic tags. Static tags are computed at scan time and stored; dynamic
//! tags (`large`, `unused`) and user tags are merged at read time so config
//! changes and tracker data apply without a rescan.

use crate::config::Config;
use crate::model::{App, Source};
use std::collections::HashMap;

pub const ALL_AUTO_TAGS: &[&str] = &[
    "system",
    "service",
    "gui-app",
    "cli",
    "library",
    "dev",
    "kernel",
    "flatpak",
    "snap",
    "appimage",
    "manual",
    "auto-installed",
    "orphan",
    "large",
    "unused",
];

pub struct TagInput<'a> {
    pub source: Source,
    pub name: &'a str,
    pub section: &'a str,
    pub priority: &'a str,
    pub essential: bool,
    pub auto: bool,
    pub orphan: bool,
    /// In the Depends closure of pop-desktop / ubuntu-desktop / ubuntu-minimal.
    pub system_closure: bool,
    pub service: bool,
    pub gui: bool,
    pub bin: bool,
    /// `app`, `runtime`, `base`, `package`.
    pub kind: &'a str,
}

const DEV_NAMES: &[&str] = &[
    "gcc",
    "g++",
    "clang",
    "llvm",
    "rustc",
    "cargo",
    "golang",
    "openjdk",
    "build-essential",
    "cmake",
    "make",
    "autoconf",
    "automake",
    "libtool",
    "pkg-config",
    "pkgconf",
    "gdb",
    "valgrind",
    "nasm",
    "ninja-build",
    "meson",
    "git",
    "python3-dev",
    "nodejs",
    "npm",
    "dotnet",
    "kotlin",
    "maven",
    "gradle",
    "docker-ce",
    "podman",
];

pub fn is_dev_name(name: &str) -> bool {
    let base = name.split(':').next().unwrap_or(name);
    base.ends_with("-dev")
        || base.ends_with("-dbg")
        || base.ends_with("-dbgsym")
        || base.ends_with("-doc")
        || DEV_NAMES.iter().any(|d| base == *d || base.starts_with(&format!("{d}-")))
}

pub fn is_kernel_name(name: &str) -> bool {
    let base = name.split(':').next().unwrap_or(name);
    ["linux-image-", "linux-modules-", "linux-headers-", "linux-firmware", "linux-tools-", "linux-system76", "linux-generic"]
        .iter()
        .any(|p| base.starts_with(p))
}

pub fn static_tags(t: &TagInput) -> Vec<String> {
    let mut v: Vec<&str> = Vec::new();
    let section = t.section.rsplit('/').next().unwrap_or(t.section);
    match t.source {
        Source::Apt => {
            if t.essential || matches!(t.priority, "required" | "important") || matches!(section, "kernel" | "libs") || t.system_closure {
                v.push("system");
            }
            if t.auto {
                v.push("auto-installed");
            }
            if t.orphan {
                v.push("orphan");
            }
            if matches!(section, "libs" | "libdevel" | "oldlibs" | "python" | "perl" | "ruby" | "javascript") && !t.gui && !t.bin
                || (t.name.starts_with("lib") && !t.gui && !t.bin)
                || section == "fonts"
                || t.name.starts_with("fonts-")
            {
                v.push("library");
            }
            if section == "kernel" || is_kernel_name(t.name) {
                v.push("kernel");
            }
            if section == "devel" || section == "libdevel" || is_dev_name(t.name) {
                v.push("dev");
            }
        }
        Source::Flatpak => {
            v.push("flatpak");
            if t.kind == "runtime" {
                v.push("library");
                if t.name.contains(".Sdk") {
                    v.push("dev");
                }
            }
        }
        Source::Snap => {
            v.push("snap");
            if t.kind == "base" {
                v.push("library");
                v.push("system");
            }
        }
        Source::Appimage => v.push("appimage"),
        Source::Manual => v.push("manual"),
    }
    if t.service {
        v.push("service");
    }
    if t.gui {
        v.push("gui-app");
    }
    if t.bin && !t.gui {
        v.push("cli");
    }
    let mut out: Vec<String> = v.into_iter().map(str::to_string).collect();
    out.sort();
    out.dedup();
    out
}

/// Is the app something a person runs (as opposed to a library/runtime)?
pub fn user_facing(a: &App) -> bool {
    !(a.kind == "runtime" || a.kind == "base" || a.has_tag("library") || a.has_tag("kernel"))
        && (a.has_tag("gui-app") || a.has_tag("cli") || a.source() != Source::Apt)
        && !(a.source() == Source::Apt && a.has_tag("system") && !a.has_tag("gui-app"))
}

/// Unused for `days`? Unknown last-use counts as unused only when the tracker
/// has been running at least that long and the app is at least that old.
pub fn is_unused(a: &App, days: u32, tracking_since: Option<i64>, now: i64) -> bool {
    let limit = days as i64 * 86_400;
    if let Some(t) = a.last_used_at {
        return now - t > limit;
    }
    match tracking_since {
        Some(ts) if now - ts > limit => a.installed_at.is_none_or(|i| now - i > limit),
        _ => false,
    }
}

/// Merge tracker usage, dynamic tags and user tags into stored apps.
pub fn finalize(
    apps: &mut [App],
    user_tags: &HashMap<String, Vec<String>>,
    usage: &HashMap<String, (i64, String)>,
    cfg: &Config,
    tracking_since: Option<i64>,
    now: i64,
) {
    let large = cfg.large_threshold_mb * 1024 * 1024;
    for a in apps.iter_mut() {
        if let Some((t, src)) = usage.get(&a.id)
            && a.last_used_at.is_none_or(|h| *t >= h)
        {
            a.last_used_at = Some(*t);
            a.last_used_source = Some(src.clone());
        }
        a.tracking_since = tracking_since;
        a.tags.retain(|t| t != "large" && t != "unused");
        if a.total_bytes() >= large {
            a.tags.push("large".into());
        }
        if user_facing(a) && is_unused(a, cfg.unused_days, tracking_since, now) {
            a.tags.push("unused".into());
        }
        a.user_tags = user_tags.get(&a.id).cloned().unwrap_or_default();
        for t in &a.user_tags {
            a.tags.push(t.clone());
        }
        a.tags.sort();
        a.tags.dedup();
    }
}

/// Validate a user tag: 1..32 chars of `[a-z0-9-_]`, not an automatic tag.
pub fn validate_user_tag(t: &str) -> Result<(), String> {
    if t.is_empty() || t.len() > 32 || !t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
        return Err("tag must be 1-32 chars of a-z, 0-9, '-' or '_'".into());
    }
    if ALL_AUTO_TAGS.contains(&t) {
        return Err(format!("'{t}' is an automatic tag and cannot be set manually"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inp<'a>(name: &'a str, section: &'a str) -> TagInput<'a> {
        TagInput {
            source: Source::Apt,
            name,
            section,
            priority: "optional",
            essential: false,
            auto: false,
            orphan: false,
            system_closure: false,
            service: false,
            gui: false,
            bin: false,
            kind: "package",
        }
    }

    #[test]
    fn each_tag() {
        let mut t = inp("coreutils", "utils");
        t.essential = true;
        t.bin = true;
        let tags = static_tags(&t);
        assert!(tags.contains(&"system".into()) && tags.contains(&"cli".into()));

        let mut t = inp("openssh-server", "net");
        t.service = true;
        assert!(static_tags(&t).contains(&"service".into()));

        let mut t = inp("firefox", "web");
        t.gui = true;
        t.bin = true;
        let tags = static_tags(&t);
        assert!(tags.contains(&"gui-app".into()) && !tags.contains(&"cli".into()));

        assert!(static_tags(&inp("libfoo1", "libs")).contains(&"library".into()));
        assert!(static_tags(&inp("libfoo-dev", "libdevel")).contains(&"dev".into()));
        assert!(static_tags(&inp("gcc-13", "devel")).contains(&"dev".into()));
        assert!(static_tags(&inp("linux-image-6.8.0-31-generic", "kernel")).contains(&"kernel".into()));

        let mut t = inp("libx", "libs");
        t.auto = true;
        t.orphan = true;
        let tags = static_tags(&t);
        assert!(tags.contains(&"auto-installed".into()) && tags.contains(&"orphan".into()));

        let mut t = inp("gnome-calculator", "gnome");
        t.system_closure = true;
        assert!(static_tags(&t).contains(&"system".into()));

        let mut f = inp("org.gnome.Platform", "");
        f.source = Source::Flatpak;
        f.kind = "runtime";
        let tags = static_tags(&f);
        assert!(tags.contains(&"flatpak".into()) && tags.contains(&"library".into()));
        let mut s = inp("core20", "");
        s.source = Source::Snap;
        s.kind = "base";
        assert!(static_tags(&s).contains(&"snap".into()));
        let mut m = inp("x", "");
        m.source = Source::Appimage;
        assert_eq!(static_tags(&m), vec!["appimage".to_string()]);
        m.source = Source::Manual;
        assert_eq!(static_tags(&m), vec!["manual".to_string()]);
    }

    #[test]
    fn dynamic_tags_and_user_tags() {
        let now = 1_800_000_000;
        let mut a = App {
            id: "apt:foo".into(),
            name: "foo".into(),
            kind: "app".into(),
            tags: vec!["gui-app".into()],
            size_on_disk: Some(600 * 1024 * 1024),
            last_used_at: Some(now - 100 * 86_400),
            ..Default::default()
        };
        let mut apps = vec![a.clone()];
        let ut: HashMap<String, Vec<String>> = [("apt:foo".to_string(), vec!["keep".to_string()])].into();
        finalize(&mut apps, &ut, &HashMap::new(), &Config::default(), None, now);
        assert!(apps[0].has_tag("large") && apps[0].has_tag("unused") && apps[0].has_tag("keep"));
        // Tracker says used yesterday -> not unused.
        let usage: HashMap<String, (i64, String)> = [("apt:foo".to_string(), (now - 86_400, "tracker".to_string()))].into();
        a.tags = vec!["gui-app".into()];
        let mut apps = vec![a];
        finalize(&mut apps, &HashMap::new(), &usage, &Config::default(), Some(now - 200 * 86_400), now);
        assert!(!apps[0].has_tag("unused"));
        assert_eq!(apps[0].last_used_source.as_deref(), Some("tracker"));
        assert!(validate_user_tag("orphan").is_err());
        assert!(validate_user_tag("work-stuff").is_ok());
        assert!(validate_user_tag("Bad Tag").is_err());
    }
}
