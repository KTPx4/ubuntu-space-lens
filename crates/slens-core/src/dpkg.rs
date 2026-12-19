//! Fast parser for `/var/lib/dpkg/status` and `/var/lib/apt/extended_states`.
//!
//! We read the files directly instead of spawning `dpkg-query`: the status
//! file is ~2-3 MB on a desktop and parses in a few milliseconds.

use std::collections::{HashMap, HashSet};

/// One stanza of the dpkg status database.
#[derive(Debug, Clone, Default)]
pub struct DpkgPackage {
    pub name: String,
    pub arch: String,
    pub version: String,
    /// Raw `Status:` value, e.g. `install ok installed`.
    pub status: String,
    /// Package state is `installed` (what `dpkg -l` shows as `ii`).
    pub installed: bool,
    /// Removed but configuration files remain (`rc`).
    pub config_files_only: bool,
    pub essential: bool,
    pub protected_field: bool,
    pub priority: String,
    pub section: String,
    pub installed_size_kib: Option<u64>,
    pub multi_arch: String,
    pub depends: Vec<Vec<String>>,
    pub pre_depends: Vec<Vec<String>>,
    pub recommends: Vec<Vec<String>>,
    pub suggests: Vec<Vec<String>>,
    pub provides: Vec<String>,
    pub summary: String,
    pub source: Option<String>,
    pub maintainer: String,
}

impl DpkgPackage {
    /// Stable key used in ids: `name` for native/all architectures,
    /// `name:arch` for foreign ones.
    pub fn key(&self, native_arch: &str) -> String {
        if self.arch.is_empty() || self.arch == "all" || self.arch == native_arch {
            self.name.clone()
        } else {
            format!("{}:{}", self.name, self.arch)
        }
    }

    /// Candidate `.list` file names in `/var/lib/dpkg/info/`, most specific first.
    pub fn list_file_names(&self) -> [String; 2] {
        [format!("{}:{}.list", self.name, self.arch), format!("{}.list", self.name)]
    }
}

/// Parse a dependency field (`Depends`, `Recommends`, ...) into or-groups of
/// bare package names (version constraints and arch qualifiers stripped).
pub fn parse_dep_field(value: &str) -> Vec<Vec<String>> {
    value
        .split(',')
        .filter_map(|group| {
            let alts: Vec<String> = group
                .split('|')
                .filter_map(|alt| {
                    let alt = alt.trim();
                    let end = alt.find([' ', '(', ':', '[', '<']).unwrap_or(alt.len());
                    let name = alt[..end].trim();
                    if name.is_empty() { None } else { Some(name.to_string()) }
                })
                .collect();
            if alts.is_empty() { None } else { Some(alts) }
        })
        .collect()
}

/// Parse the whole status file. Unknown fields are ignored.
pub fn parse_status(text: &str) -> Vec<DpkgPackage> {
    let mut out = Vec::with_capacity(4096);
    let mut cur = DpkgPackage::default();
    let mut has = false;

    let finish = |cur: &mut DpkgPackage, has: &mut bool, out: &mut Vec<DpkgPackage>| {
        if *has && !cur.name.is_empty() {
            let state = cur.status.rsplit(' ').next().unwrap_or("");
            cur.installed = state == "installed";
            cur.config_files_only = state == "config-files";
            out.push(std::mem::take(cur));
        } else {
            *cur = DpkgPackage::default();
        }
        *has = false;
    };

    for line in text.lines() {
        if line.is_empty() {
            finish(&mut cur, &mut has, &mut out);
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            // Continuation line; we only keep the first line of Description.
            continue;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        has = true;
        match k {
            "Package" => cur.name = v.to_string(),
            "Architecture" => cur.arch = v.to_string(),
            "Version" => cur.version = v.to_string(),
            "Status" => cur.status = v.to_string(),
            "Essential" => cur.essential = v == "yes",
            "Protected" => cur.protected_field = v == "yes",
            "Priority" => cur.priority = v.to_string(),
            "Section" => cur.section = v.to_string(),
            "Installed-Size" => cur.installed_size_kib = v.parse().ok(),
            "Multi-Arch" => cur.multi_arch = v.to_string(),
            "Depends" => cur.depends = parse_dep_field(v),
            "Pre-Depends" => cur.pre_depends = parse_dep_field(v),
            "Recommends" => cur.recommends = parse_dep_field(v),
            "Suggests" => cur.suggests = parse_dep_field(v),
            "Provides" => {
                cur.provides = parse_dep_field(v).into_iter().flatten().collect();
            }
            "Description" => {
                cur.summary = v.to_string();
            }
            "Source" => {
                let end = v.find(' ').unwrap_or(v.len());
                cur.source = Some(v[..end].to_string());
            }
            "Maintainer" => cur.maintainer = v.to_string(),
            _ => {}
        }
    }
    finish(&mut cur, &mut has, &mut out);
    out
}

/// Parse `/var/lib/apt/extended_states`; returns the set of `(name, arch)`
/// pairs marked `Auto-Installed: 1`.
pub fn parse_extended_states(text: &str) -> HashSet<(String, String)> {
    let mut out = HashSet::new();
    let mut name = String::new();
    let mut arch = String::new();
    let mut auto = false;
    let flush = |name: &mut String, arch: &mut String, auto: &mut bool, out: &mut HashSet<(String, String)>| {
        if *auto && !name.is_empty() {
            out.insert((std::mem::take(name), std::mem::take(arch)));
        }
        name.clear();
        arch.clear();
        *auto = false;
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            flush(&mut name, &mut arch, &mut auto, &mut out);
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            match k.trim() {
                "Package" => name = v.trim().to_string(),
                "Architecture" => arch = v.trim().to_string(),
                "Auto-Installed" => auto = v.trim() == "1",
                _ => {}
            }
        }
    }
    flush(&mut name, &mut arch, &mut auto, &mut out);
    out
}

/// Dependency graph helpers over installed packages.
pub struct DepGraph<'a> {
    pub pkgs: &'a [DpkgPackage],
    /// name -> indices of installed packages with that name or providing it.
    pub providers: HashMap<&'a str, Vec<usize>>,
}

impl<'a> DepGraph<'a> {
    pub fn new(pkgs: &'a [DpkgPackage]) -> Self {
        let mut providers: HashMap<&'a str, Vec<usize>> = HashMap::with_capacity(pkgs.len() * 2);
        for (i, p) in pkgs.iter().enumerate() {
            if !p.installed {
                continue;
            }
            providers.entry(p.name.as_str()).or_default().push(i);
            for v in &p.provides {
                providers.entry(v.as_str()).or_default().push(i);
            }
        }
        DepGraph { pkgs, providers }
    }

    /// Mark everything reachable from `roots`. `strong_only` follows only
    /// Depends/Pre-Depends; otherwise Recommends and Suggests are followed too
    /// (APT's default for autoremove: RecommendsImportant and SuggestsImportant).
    /// All installed alternatives of an or-group are followed (conservative).
    pub fn reachable(&self, roots: impl IntoIterator<Item = usize>, strong_only: bool) -> Vec<bool> {
        let mut seen = vec![false; self.pkgs.len()];
        let mut stack: Vec<usize> = Vec::new();
        for r in roots {
            if r < seen.len() && !seen[r] {
                seen[r] = true;
                stack.push(r);
            }
        }
        while let Some(i) = stack.pop() {
            let p = &self.pkgs[i];
            let mut fields: Vec<&Vec<Vec<String>>> = vec![&p.depends, &p.pre_depends];
            if !strong_only {
                fields.push(&p.recommends);
                fields.push(&p.suggests);
            }
            for f in fields {
                for group in f {
                    for name in group {
                        if let Some(idxs) = self.providers.get(name.as_str()) {
                            for &j in idxs {
                                if !seen[j] {
                                    seen[j] = true;
                                    stack.push(j);
                                }
                            }
                        }
                    }
                }
            }
        }
        seen
    }

    /// Indices of installed packages whose name is in `names`.
    pub fn indices_of<'n>(&self, names: impl IntoIterator<Item = &'n str>) -> Vec<usize> {
        let mut out = Vec::new();
        for n in names {
            for (i, p) in self.pkgs.iter().enumerate() {
                if p.installed && p.name == n {
                    out.push(i);
                }
            }
        }
        out
    }
}

/// Native dpkg architecture: first line of `/var/lib/dpkg/arch` if present,
/// otherwise derived from the compile target.
pub fn native_arch_from(arch_file: Option<&str>) -> String {
    if let Some(t) = arch_file
        && let Some(first) = t.lines().map(str::trim).find(|l| !l.is_empty())
    {
        return first.to_string();
    }
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "i386",
        "arm" => "armhf",
        other => other,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "Package: cowsay
Status: install ok installed
Priority: optional
Section: games
Installed-Size: 93
Maintainer: Debian <x@y>
Architecture: all
Version: 3.03+dfsg2-8
Depends: perl
Suggests: filters
Description: configurable talking cow
 Cowsay (or cowthink) will turn text into happy ASCII cows.

Package: libc6
Status: install ok installed
Priority: optional
Section: libs
Installed-Size: 12000
Architecture: amd64
Multi-Arch: same
Version: 2.39-0ubuntu8
Depends: libgcc-s1
Description: GNU C Library: Shared libraries

Package: perl
Status: install ok installed
Priority: standard
Section: perl
Architecture: amd64
Version: 5.38
Pre-Depends: libc6 (>= 2.34), dpkg (>= 1.17.17) | foo:any
Provides: perl-modules (= 5.38)
Description: Larry Wall's Practical Extraction and Report Language

Package: oldthing
Status: deinstall ok config-files
Architecture: amd64
Version: 1
Description: gone
";

    #[test]
    fn parses_status() {
        let p = parse_status(STATUS);
        assert_eq!(p.len(), 4);
        assert_eq!(p[0].name, "cowsay");
        assert!(p[0].installed);
        assert_eq!(p[0].installed_size_kib, Some(93));
        assert_eq!(p[0].summary, "configurable talking cow");
        assert_eq!(p[0].suggests, vec![vec!["filters".to_string()]]);
        assert_eq!(p[2].pre_depends, vec![vec!["libc6".to_string()], vec!["dpkg".to_string(), "foo".to_string()]]);
        assert_eq!(p[2].provides, vec!["perl-modules".to_string()]);
        assert!(!p[3].installed);
        assert!(p[3].config_files_only);
        assert_eq!(p[1].key("amd64"), "libc6");
        assert_eq!(p[1].key("arm64"), "libc6:amd64");
    }

    #[test]
    fn extended_states() {
        let s = "Package: libc6\nArchitecture: amd64\nAuto-Installed: 1\n\nPackage: cowsay\nArchitecture: all\nAuto-Installed: 0\n";
        let a = parse_extended_states(s);
        assert!(a.contains(&("libc6".into(), "amd64".into())));
        assert!(!a.contains(&("cowsay".into(), "all".into())));
    }

    #[test]
    fn reachability() {
        let p = parse_status(STATUS);
        let g = DepGraph::new(&p);
        let r = g.reachable(g.indices_of(["cowsay"]), true);
        assert!(r[0] && r[1] && r[2]);
        let r2 = g.reachable(g.indices_of(["libc6"]), true);
        assert!(!r2[0] && r2[1] && !r2[2]);
    }
}
