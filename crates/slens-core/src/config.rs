//! User configuration (`~/.config/slens/config.toml`). Missing keys use defaults.

use crate::env::Env;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Process tracker for "last used" (polls /proc). On by default.
    pub tracker_enabled: bool,
    pub tracker_interval_secs: u64,
    /// Apps larger than this (MB, files + data + cache) get the `large` tag.
    pub large_threshold_mb: u64,
    /// Apps not used for this many days get the `unused` tag.
    pub unused_days: u32,
    /// Cache older than this is reported as `stale`.
    pub stale_hours: u64,
    /// Plans that pull in more extra packages than this need strong confirmation.
    pub max_cascade: usize,
    /// Extra protected apt/snap name patterns (`*` wildcard).
    pub protected: Vec<String>,
    /// Backups in `~/.local/share/slens/trash` are purged after this many days.
    pub trash_retention_days: u32,
    /// Daemon re-measures user data directories this often.
    pub dirs_refresh_hours: u64,
    /// Daemon checks for updates this often (0 = never automatically).
    pub updates_refresh_hours: u64,
    /// Allow update checks that use the network (flatpak/snap remotes).
    pub check_updates_network: bool,
    /// `journalctl --vacuum-size` target.
    pub journal_keep_mb: u64,
    /// `~/.cache/<dir>` entries at least this big are listed as reclaimable.
    pub user_cache_min_mb: u64,
    /// Minimum seconds between refreshes requested by AI clients.
    pub refresh_min_interval_secs: u64,
    /// UI language: `en` or `vi`.
    pub language: String,
    /// GUI theme id.
    pub theme: String,
    /// `light`, `dark` or `auto`.
    pub appearance: String,
    /// Optional accent color override (`#rrggbb`), empty = theme default.
    pub accent: String,
    /// GUI Apps table sort levels, primary first, each `key:asc` or `key:desc` (keys are the GUI's);
    /// empty = total size, largest first.
    pub apps_sort: Vec<String>,
    /// Use a pre-blurred copy of the wallpaper as the GUI background.
    pub wallpaper_background: bool,
    /// Dev tab: folders searched for projects (`~` or absolute, inside $HOME).
    pub dev_roots: Vec<String>,
    /// Dev tab: folder names (`archive`) or paths (`~/old`) that are not searched.
    pub dev_exclude: Vec<String>,
    /// Dev tab: how deep below a root projects are searched (1..12).
    pub dev_max_depth: usize,
    /// Daemon rescans dev projects this often (0 = only on request).
    pub dev_refresh_hours: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            tracker_enabled: true,
            tracker_interval_secs: 3,
            large_threshold_mb: 500,
            unused_days: 90,
            stale_hours: 6,
            max_cascade: 15,
            protected: Vec::new(),
            trash_retention_days: 30,
            dirs_refresh_hours: 6,
            updates_refresh_hours: 12,
            check_updates_network: true,
            journal_keep_mb: 200,
            user_cache_min_mb: 100,
            refresh_min_interval_secs: 60,
            language: "en".into(),
            theme: "aurora".into(),
            appearance: "auto".into(),
            accent: String::new(),
            apps_sort: Vec::new(),
            wallpaper_background: true,
            dev_roots: vec!["~".into()],
            dev_exclude: Vec::new(),
            dev_max_depth: 6,
            dev_refresh_hours: 24,
        }
    }
}

impl Config {
    pub fn load(env: &Env) -> Config {
        std::fs::read_to_string(env.config_file()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, env: &Env) -> Result<()> {
        env.ensure_dirs()?;
        let s = toml::to_string_pretty(self).context("serialize config")?;
        crate::util::write_atomic(&env.config_file(), s.as_bytes(), 0o600)
    }

    /// Validate values coming from the GUI/API before saving.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=60).contains(&self.tracker_interval_secs) {
            return Err("tracker_interval_secs must be 1..60".into());
        }
        if self.unused_days == 0 || self.unused_days > 3650 {
            return Err("unused_days must be 1..3650".into());
        }
        if !["en", "vi"].contains(&self.language.as_str()) {
            return Err("language must be en or vi".into());
        }
        if !["light", "dark", "auto"].contains(&self.appearance.as_str()) {
            return Err("appearance must be light, dark or auto".into());
        }
        if !self.accent.is_empty() && !crate::theme::is_hex_color(&self.accent) {
            return Err("accent must be #rrggbb".into());
        }
        let sort_ok = |s: &String| {
            s.split_once(':').is_some_and(|(k, d)| {
                (1..=24).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') && ["asc", "desc"].contains(&d)
            })
        };
        if self.apps_sort.len() > 8 || !self.apps_sort.iter().all(sort_ok) {
            return Err("apps_sort: at most 8 entries, each key:asc or key:desc".into());
        }
        if self.theme.len() > 64 || !self.theme.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("theme id must be [A-Za-z0-9_-]{1,64}".into());
        }
        if self.protected.len() > 500 || self.protected.iter().any(|p| p.len() > 128 || p.is_empty()) {
            return Err("protected patterns: at most 500, each 1..128 chars".into());
        }
        crate::dev::validate_config(self)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_sort_is_validated_and_round_trips() {
        let ok = Config { apps_sort: vec!["name:asc".into(), "last_used:desc".into()], ..Default::default() };
        assert_eq!(ok.validate(), Ok(()));
        let back: Config = toml::from_str(&toml::to_string_pretty(&ok).unwrap()).unwrap();
        assert_eq!(back.apps_sort, ok.apps_sort);
        for bad in [vec!["Name:asc"], vec!["total:up"], vec!["total"], vec![":asc"], vec!["total:desc"; 9]] {
            let c = Config { apps_sort: bad.iter().map(|s| s.to_string()).collect(), ..Default::default() };
            assert!(c.validate().is_err(), "{bad:?}");
        }
        assert!(toml::from_str::<Config>("theme = \"x\"\n").unwrap().apps_sort.is_empty());
    }
}
