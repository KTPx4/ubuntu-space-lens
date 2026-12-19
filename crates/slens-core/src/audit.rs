//! Append-only audit log (`~/.local/share/slens/audit.log`, JSON lines, 0600).

use crate::env::Env;
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

/// Record who called what with which parameters and the outcome.
/// Never fails the caller: audit errors are reported on stderr only.
pub fn record(env: &Env, actor: &str, action: &str, params: &Value, outcome: &str) {
    let line = json!({
        "ts": crate::model::ts_opt::to_rfc3339(crate::util::now()),
        "actor": actor,
        "action": action,
        "params": params,
        "outcome": outcome,
        "pid": std::process::id(),
    });
    if let Err(e) = append(env, &line) {
        eprintln!("slens: audit log write failed: {e}");
    }
}

fn append(env: &Env, line: &Value) -> std::io::Result<()> {
    env.ensure_dirs()?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(env.audit_log())?;
    let mut s = serde_json::to_string(line).unwrap_or_default();
    s.push('\n');
    f.write_all(s.as_bytes())
}

/// Last `n` audit entries (newest last).
pub fn tail(env: &Env, n: usize) -> Vec<Value> {
    let Ok(t) = std::fs::read_to_string(env.audit_log()) else { return Vec::new() };
    let lines: Vec<&str> = t.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().filter_map(|l| serde_json::from_str(l).ok()).collect()
}
