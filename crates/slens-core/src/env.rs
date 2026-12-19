//! Resolved filesystem locations. `--root` redirects every system path into a
//! fixture tree so scanners can be tested without touching the real system.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Env {
    /// System root (`/` normally, a fixture directory in tests).
    pub root: PathBuf,
    pub home: PathBuf,
    /// `~/.local/share/slens`
    pub data_dir: PathBuf,
    /// `~/.config/slens`
    pub config_dir: PathBuf,
    /// `~/.cache/slens`
    pub cache_dir: PathBuf,
    pub socket: PathBuf,
    pub fixture: bool,
}

/// Options that override detection (CLI flags or env vars).
#[derive(Debug, Clone, Default)]
pub struct EnvOverrides {
    pub root: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub socket: Option<PathBuf>,
}

fn env_path(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}

impl Env {
    pub fn detect(o: EnvOverrides) -> Env {
        let root = o.root.or_else(|| env_path("SLENS_ROOT")).unwrap_or_else(|| PathBuf::from("/"));
        let fixture = root != Path::new("/");
        let home = o
            .home
            .or_else(|| env_path("SLENS_HOME"))
            .unwrap_or_else(|| if fixture { root.join("home/user") } else { env_path("HOME").unwrap_or_else(|| PathBuf::from("/root")) });
        let xdg = |var: &str, def: &str| -> PathBuf {
            if fixture {
                return home.join(def);
            }
            env_path(var).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(def))
        };
        let data_override = o.data_dir.is_some() || std::env::var_os("SLENS_DATA_DIR").is_some();
        let data_dir =
            o.data_dir.or_else(|| env_path("SLENS_DATA_DIR")).unwrap_or_else(|| xdg("XDG_DATA_HOME", ".local/share").join("slens"));
        let config_dir = if data_override { data_dir.join("config") } else { xdg("XDG_CONFIG_HOME", ".config").join("slens") };
        let cache_dir = xdg("XDG_CACHE_HOME", ".cache").join("slens");
        let socket = o.socket.or_else(|| env_path("SLENS_SOCKET")).unwrap_or_else(|| {
            if fixture {
                data_dir.join("slens.sock")
            } else {
                env_path("XDG_RUNTIME_DIR").map(|d| d.join("slens.sock")).unwrap_or_else(|| data_dir.join("slens.sock"))
            }
        });
        Env { root, home, data_dir, config_dir, cache_dir, socket, fixture }
    }

    /// Map an absolute system path (as recorded by dpkg) into the root.
    pub fn sys(&self, p: &str) -> PathBuf {
        if !self.fixture {
            return PathBuf::from(p);
        }
        self.root.join(p.trim_start_matches('/'))
    }

    /// Inverse of [`Env::sys`]: logical system path for display/indexing.
    pub fn logical(&self, p: &Path) -> String {
        if self.fixture
            && let Ok(rest) = p.strip_prefix(&self.root)
        {
            return format!("/{}", rest.to_string_lossy());
        }
        p.to_string_lossy().into_owned()
    }

    /// Filesystem whose usage is reported as "the disk" (`/` by default;
    /// `SLENS_DISK_PATH` overrides it, e.g. when running inside a container).
    pub fn disk_path(&self) -> PathBuf {
        env_path("SLENS_DISK_PATH").unwrap_or_else(|| self.sys("/"))
    }

    pub fn home_path(&self, rel: &str) -> PathBuf {
        self.home.join(rel)
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("slens.db")
    }
    pub fn snapshot_md(&self) -> PathBuf {
        self.data_dir.join("snapshot.md")
    }
    pub fn snapshot_json(&self) -> PathBuf {
        self.data_dir.join("snapshot.json")
    }
    pub fn audit_log(&self) -> PathBuf {
        self.data_dir.join("audit.log")
    }
    pub fn trash_dir(&self) -> PathBuf {
        self.data_dir.join("trash")
    }
    pub fn tokens_file(&self) -> PathBuf {
        self.config_dir.join("tokens.toml")
    }
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    pub fn gui_key_file(&self) -> PathBuf {
        self.data_dir.join("gui.key")
    }
    pub fn themes_dir(&self) -> PathBuf {
        self.config_dir.join("themes")
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        for d in [&self.data_dir, &self.config_dir] {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_paths() {
        let e = Env::detect(EnvOverrides { root: Some("/tmp/fx".into()), ..Default::default() });
        assert!(e.fixture);
        assert_eq!(e.sys("/var/lib/dpkg/status"), PathBuf::from("/tmp/fx/var/lib/dpkg/status"));
        assert_eq!(e.home, PathBuf::from("/tmp/fx/home/user"));
        assert_eq!(e.logical(Path::new("/tmp/fx/usr/bin/x")), "/usr/bin/x");
        assert!(e.db_path().starts_with("/tmp/fx/home/user"));
    }
}
