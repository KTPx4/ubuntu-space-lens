//! Small, allocation-light parsers for `/proc` and cgroup v2 files.

/// Fields of `/proc/<pid>/stat` the RAM view needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stat {
    pub comm: String,
    pub state: char,
    pub ppid: u32,
    pub session: u32,
    pub flags: u64,
    /// utime + stime in clock ticks.
    pub ticks: u64,
    /// Start time after boot in clock ticks (field 22). With the pid it names a process.
    pub starttime: u64,
    /// Resident pages (field 24).
    pub rss_pages: u64,
}

/// `PF_KTHREAD` in `/proc/<pid>/stat` field 9.
pub const PF_KTHREAD: u64 = 0x0020_0000;

impl Stat {
    pub fn is_kernel_thread(&self, pid: u32) -> bool {
        self.flags & PF_KTHREAD != 0 || pid == 2 || self.ppid == 2
    }
}

/// Parse one `/proc/<pid>/stat` line. `comm` may contain spaces and `)`, so
/// the fields after it are found from the LAST `)`.
pub fn parse_stat(line: &str) -> Option<Stat> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close < open {
        return None;
    }
    let comm = line[open + 1..close].to_string();
    let rest: Vec<&str> = line[close + 1..].split_ascii_whitespace().collect();
    // rest[0] is field 3 (state); field N is rest[N - 3].
    let f = |n: usize| -> Option<u64> { rest.get(n - 3)?.parse().ok() };
    Some(Stat {
        comm,
        state: rest.first()?.chars().next()?,
        ppid: f(4)? as u32,
        session: f(6)? as u32,
        flags: f(9)?,
        ticks: f(14)? + f(15)?,
        starttime: f(22)?,
        rss_pages: f(24)?,
    })
}

/// Selected `/proc/meminfo` values in bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemInfo {
    pub total: u64,
    pub free: u64,
    pub available: u64,
    pub buffers: u64,
    pub cached: u64,
    pub shmem: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

pub fn parse_meminfo(text: &str) -> MemInfo {
    let mut m = MemInfo::default();
    for line in text.lines() {
        let mut it = line.split_ascii_whitespace();
        let (Some(k), Some(v)) = (it.next(), it.next()) else { continue };
        let Ok(v) = v.parse::<u64>() else { continue };
        let bytes = if it.next() == Some("kB") { v * 1024 } else { v };
        match k {
            "MemTotal:" => m.total = bytes,
            "MemFree:" => m.free = bytes,
            "MemAvailable:" => m.available = bytes,
            "Buffers:" => m.buffers = bytes,
            "Cached:" => m.cached = bytes,
            "Shmem:" => m.shmem = bytes,
            "SwapTotal:" => m.swap_total = bytes,
            "SwapFree:" => m.swap_free = bytes,
            _ => {}
        }
    }
    m
}

/// `/proc/pressure/memory` averages (percent of wall time stalled).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Psi {
    pub some: [f64; 3],
    pub full: [f64; 3],
}

pub fn parse_psi(text: &str) -> Option<Psi> {
    let mut p = Psi::default();
    let mut seen = false;
    for line in text.lines() {
        let mut it = line.split_ascii_whitespace();
        let target = match it.next() {
            Some("some") => &mut p.some,
            Some("full") => &mut p.full,
            _ => continue,
        };
        for kv in it {
            let Some((k, v)) = kv.split_once('=') else { continue };
            let i = match k {
                "avg10" => 0,
                "avg60" => 1,
                "avg300" => 2,
                _ => continue,
            };
            if let Ok(x) = v.parse() {
                target[i] = x;
                seen = true;
            }
        }
    }
    seen.then_some(p)
}

/// The cgroup v2 path from `/proc/<pid>/cgroup` (`0::/path`).
pub fn cgroup_path(text: &str) -> &str {
    text.lines().find_map(|l| l.strip_prefix("0::")).unwrap_or("").trim()
}

/// Which systemd manager owns a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Manager {
    System,
    User,
}

/// The innermost `.service` / `.scope` of a cgroup path and its manager.
/// `uid` selects the user manager (`user@<uid>.service`); units of other
/// users' managers are reported as `None`.
pub fn unit_of(path: &str, uid: u32) -> Option<(Manager, &str)> {
    let user_mgr = format!("user@{uid}.service");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let mgr_at = parts.iter().position(|p| p.starts_with("user@") && p.ends_with(".service"));
    let (manager, from) = match mgr_at {
        Some(i) if parts[i] == user_mgr => (Manager::User, i + 1),
        Some(_) => return None,
        None => (Manager::System, 0),
    };
    parts[from..].iter().rev().find(|p| p.ends_with(".service") || p.ends_with(".scope")).map(|u| (manager, *u))
}

/// Unescape systemd's `\xNN` sequences for display (`google\x2dchrome` -> `google-chrome`).
pub fn unescape_unit(u: &str) -> String {
    let b = u.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1] == b'x'
            && let Ok(v) = u8::from_str_radix(&u[i + 2..i + 4], 16)
        {
            out.push(v);
            i += 4;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Group key of a unit: app scopes and other per-launch units carry an
/// instance suffix (`app-gnome-firefox-1234.scope`, `kirocrew-rt-9f3a.scope`)
/// that is dropped so every launch of the same thing lands in one group.
pub fn unit_family(u: &str) -> &str {
    let stem = u.strip_suffix(".scope").or_else(|| u.strip_suffix(".service")).unwrap_or(u);
    // A numeric id (pid) or a long hex id; short words such as `e2e` stay.
    let instance =
        |t: &str| (t.len() >= 2 && t.bytes().all(|c| c.is_ascii_digit())) || (t.len() >= 8 && t.bytes().all(|c| c.is_ascii_hexdigit()));
    if let Some((head, tail)) = stem.rsplit_once('-')
        && !head.is_empty()
        && instance(tail)
    {
        return head;
    }
    stem
}

/// Short display label for a unit: unescaped, without `app-<launcher>-`,
/// instance suffix and type.
pub fn unit_label(u: &str) -> String {
    let fam = unescape_unit(unit_family(u));
    let fam = fam.strip_suffix(".service").unwrap_or(&fam).to_string();
    for pre in ["app-gnome-", "app-cosmic-", "app-kde-", "app-flatpak-", "app-"] {
        if let Some(r) = fam.strip_prefix(pre)
            && !r.is_empty()
        {
            return r.to_string();
        }
    }
    fam
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_line() {
        let l = "309797 (Web Content (x)) S 3141 3141 3141 0 -1 4194560 1 2 3 4 150 25 0 0 20 0 30 0 123456 5000000 61234 1844 0";
        let s = parse_stat(l).unwrap();
        assert_eq!(s.comm, "Web Content (x)");
        assert_eq!(s.state, 'S');
        assert_eq!(s.ppid, 3141);
        assert_eq!(s.session, 3141);
        assert_eq!(s.ticks, 175);
        assert_eq!(s.starttime, 123456);
        assert_eq!(s.rss_pages, 61234);
        assert!(!s.is_kernel_thread(309797));
        let k = parse_stat("57 (kworker/3:1) I 2 0 0 0 -1 69238880 0 0 0 0 0 9 0 0 20 0 1 0 300 0 0 18446744073709551615").unwrap();
        assert!(k.is_kernel_thread(57));
        assert!(parse_stat("garbage").is_none());
    }

    #[test]
    fn meminfo_and_psi() {
        let m = parse_meminfo(
            "MemTotal:       16047480 kB\nMemFree:         2607648 kB\nMemAvailable:    6827636 kB\nBuffers: 462864 kB\nCached: 5093212 kB\nShmem: 10 kB\nSwapTotal: 100 kB\nSwapFree: 40 kB\n",
        );
        assert_eq!(m.total, 16047480 * 1024);
        assert_eq!(m.available, 6827636 * 1024);
        assert_eq!(m.swap_total - m.swap_free, 60 * 1024);
        let p = parse_psi("some avg10=1.50 avg60=0.03 avg300=0.07 total=71283760\nfull avg10=0.25 avg60=0.03 avg300=0.07 total=70340949\n")
            .unwrap();
        assert_eq!(p.some[0], 1.5);
        assert_eq!(p.full[0], 0.25);
        assert!(parse_psi("").is_none());
    }

    #[test]
    fn units() {
        let p = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-google\\x2dchrome-219199.scope";
        assert_eq!(unit_of(p, 1000), Some((Manager::User, "app-gnome-google\\x2dchrome-219199.scope")));
        assert_eq!(unit_of(p, 1001), None);
        assert_eq!(unit_of("/system.slice/cups.service", 1000), Some((Manager::System, "cups.service")));
        assert_eq!(unit_of("/system.slice/system-getty.slice/getty@tty1.service", 0), Some((Manager::System, "getty@tty1.service")));
        assert_eq!(unit_of("/user.slice/user-1000.slice/session-2.scope", 1000), Some((Manager::System, "session-2.scope")));
        assert_eq!(unit_of("/user.slice/user-1000.slice/user@1000.service/init.scope", 1000), Some((Manager::User, "init.scope")));
        assert_eq!(unit_of("/", 0), None);
        assert_eq!(unit_label("app-gnome-google\\x2dchrome-219199.scope"), "google-chrome");
        assert_eq!(unit_label("ibus-bamboo.service"), "ibus-bamboo");
        assert_eq!(unit_family("kirocrew-rt-355125ea949e4f68.scope"), "kirocrew-rt");
        assert_eq!(unit_family("org.gnome.Shell@x11.service"), "org.gnome.Shell@x11");
        assert_eq!(unit_family("getty@tty1.service"), "getty@tty1");
        assert_eq!(unit_family("dbus-broker.service"), "dbus-broker");
        assert_eq!(unit_family("dummy-e2e.service"), "dummy-e2e");
        assert_eq!(unit_family("app-e2e-sleeper-4242.scope"), "app-e2e-sleeper");
        assert_eq!(cgroup_path("0::/system.slice/cups.service\n"), "/system.slice/cups.service");
    }
}
