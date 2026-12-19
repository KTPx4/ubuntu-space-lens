//! Structured operations accepted by the root helper (`slens-helper`).
//! The helper never accepts shell commands; only these whitelisted shapes.

use serde::{Deserialize, Serialize};

/// Protocol version of [`HelperRequest`].
pub const HELPER_PROTOCOL: u32 = 1;
/// Max JSON input accepted by the helper.
pub const HELPER_MAX_INPUT: usize = 64 * 1024;
/// Max targets per operation.
pub const HELPER_MAX_TARGETS: usize = 200;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HelperOp {
    AptRemove { packages: Vec<String> },
    AptPurge { packages: Vec<String> },
    AptAutoremove {},
    AptUpgrade { packages: Vec<String> },
    AptUpdate {},
    AptClean {},
    FlatpakUninstall { refs: Vec<String>, delete_data: bool },
    FlatpakUninstallUnused {},
    FlatpakUpdate { refs: Vec<String> },
    SnapRemove { names: Vec<String>, purge: bool },
    SnapRemoveRevision { name: String, revision: u64 },
    SnapRefresh { names: Vec<String> },
    CleanJournal { max_size_mb: u64 },
    CleanKernels { packages: Vec<String> },
    /// `systemctl stop` of system services (`*.service` only, protected units refused).
    SystemdStop { units: Vec<String> },
}

impl HelperOp {
    pub fn name(&self) -> &'static str {
        match self {
            HelperOp::AptRemove { .. } => "apt_remove",
            HelperOp::AptPurge { .. } => "apt_purge",
            HelperOp::AptAutoremove {} => "apt_autoremove",
            HelperOp::AptUpgrade { .. } => "apt_upgrade",
            HelperOp::AptUpdate {} => "apt_update",
            HelperOp::AptClean {} => "apt_clean",
            HelperOp::FlatpakUninstall { .. } => "flatpak_uninstall",
            HelperOp::FlatpakUninstallUnused {} => "flatpak_uninstall_unused",
            HelperOp::FlatpakUpdate { .. } => "flatpak_update",
            HelperOp::SnapRemove { .. } => "snap_remove",
            HelperOp::SnapRemoveRevision { .. } => "snap_remove_revision",
            HelperOp::SnapRefresh { .. } => "snap_refresh",
            HelperOp::CleanJournal { .. } => "clean_journal",
            HelperOp::CleanKernels { .. } => "clean_kernels",
            HelperOp::SystemdStop { .. } => "systemd_stop",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct HelperRequest {
    pub version: u32,
    #[serde(default)]
    pub dry_run: bool,
    pub ops: Vec<HelperOp>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct OpResult {
    pub op: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub stdout_tail: String,
    #[serde(default)]
    pub stderr_tail: String,
    /// Packages apt reported as removed/purged (from simulation or real run).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct HelperResponse {
    pub ok: bool,
    pub dry_run: bool,
    pub results: Vec<OpResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of parsing `apt-get -s` output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AptSim {
    /// Packages removed (`Remv`) or purged (`Purg`), deduplicated, in order.
    pub removed: Vec<String>,
    /// Packages newly installed or upgraded (`Inst`).
    pub installed: Vec<String>,
}

/// Parse `apt-get -s` output (`LC_ALL=C`).
pub fn parse_apt_sim(stdout: &str) -> AptSim {
    let mut sim = AptSim::default();
    for line in stdout.lines() {
        let mut it = line.split_whitespace();
        let (Some(kind), Some(name)) = (it.next(), it.next()) else { continue };
        let target = match kind {
            "Remv" | "Purg" => &mut sim.removed,
            "Inst" => &mut sim.installed,
            _ => continue,
        };
        if !target.iter().any(|n| n == name) {
            target.push(name.to_string());
        }
    }
    sim
}

/// Keep the last `max` bytes of a process output, on a char boundary.
pub fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_json_roundtrip() {
        let req = HelperRequest {
            version: 1,
            dry_run: true,
            ops: vec![HelperOp::AptPurge { packages: vec!["cowsay".into()] }, HelperOp::AptAutoremove {}],
        };
        let s = serde_json::to_string(&req).unwrap();
        assert!(s.contains("\"op\":\"apt_purge\""));
        let back: HelperRequest = serde_json::from_str(&s).unwrap();
        assert_eq!(back.ops, req.ops);
    }

    #[test]
    fn systemd_stop_shape() {
        let op = HelperOp::SystemdStop { units: vec!["cups.service".into()] };
        assert_eq!(serde_json::to_string(&op).unwrap(), r#"{"op":"systemd_stop","units":["cups.service"]}"#);
        assert_eq!(op.name(), "systemd_stop");
    }

    #[test]
    fn rejects_unknown_op_and_fields() {
        assert!(serde_json::from_str::<HelperRequest>(r#"{"version":1,"ops":[{"op":"shell","cmd":"rm -rf /"}]}"#).is_err());
        assert!(serde_json::from_str::<HelperRequest>(r#"{"version":1,"ops":[],"cmd":"x"}"#).is_err());
    }

    #[test]
    fn parses_sim() {
        let out =
            "NOTE: This is only a simulation!\nPurg cowsay [3.03]\nRemv libfoo:i386 [1]\nInst bar [1] (2 noble)\nConf bar (2 noble)\n";
        let s = parse_apt_sim(out);
        assert_eq!(s.removed, vec!["cowsay", "libfoo:i386"]);
        assert_eq!(s.installed, vec!["bar"]);
    }
}
