//! API tokens (`~/.config/slens/tokens.toml`, mode 0600). Tokens have scopes
//! and an expiry. Only a SHA-256 of each token is stored.

use crate::env::Env;
use crate::util::{now, random_hex, sha256_hex};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Query cached data, refresh (rate limited).
    Read,
    /// Create plans.
    Propose,
    /// Execute plans that a human approved.
    Execute,
    /// Approve/reject plans and change settings (GUI only).
    Approve,
}

impl Scope {
    pub fn parse(s: &str) -> Option<Scope> {
        Some(match s.trim() {
            "read" => Scope::Read,
            "propose" => Scope::Propose,
            "execute" => Scope::Execute,
            "approve" => Scope::Approve,
            _ => return None,
        })
    }
    pub fn parse_list(s: &str) -> Result<Vec<Scope>> {
        let mut v = Vec::new();
        for p in s.split(',').filter(|p| !p.trim().is_empty()) {
            match Scope::parse(p) {
                Some(x) => v.push(x),
                None => bail!("unknown scope '{p}' (read, propose, execute, approve)"),
            }
        }
        v.sort();
        v.dedup();
        Ok(v)
    }
}

/// Default scopes for local clients without a token.
pub const DEFAULT_SCOPES: &[Scope] = &[Scope::Read, Scope::Propose];

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema)]
pub struct TokenEntry {
    pub name: String,
    /// sha256 of the token value.
    pub hash: String,
    pub scopes: Vec<Scope>,
    pub created_at: i64,
    /// Unix seconds; 0 = never.
    pub expires_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct TokenFile {
    #[serde(default)]
    pub tokens: Vec<TokenEntry>,
}

pub fn load(env: &Env) -> TokenFile {
    std::fs::read_to_string(env.tokens_file()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

fn save(env: &Env, f: &TokenFile) -> Result<()> {
    env.ensure_dirs()?;
    let s = toml::to_string_pretty(f)?;
    crate::util::write_atomic(&env.tokens_file(), s.as_bytes(), 0o600)
}

/// Create a token; returns the secret (shown once).
pub fn create(env: &Env, name: &str, scopes: Vec<Scope>, ttl_days: u32) -> Result<String> {
    if name.is_empty() || name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("token name must be 1-64 chars of [A-Za-z0-9_-]");
    }
    let mut f = load(env);
    if f.tokens.iter().any(|t| t.name == name) {
        bail!("a token named '{name}' already exists");
    }
    let secret = format!("slens_{}", random_hex(24));
    let t = now();
    f.tokens.push(TokenEntry {
        name: name.into(),
        hash: sha256_hex(secret.as_bytes()),
        scopes,
        created_at: t,
        expires_at: if ttl_days == 0 { 0 } else { t + ttl_days as i64 * 86_400 },
    });
    save(env, &f)?;
    Ok(secret)
}

pub fn revoke(env: &Env, name: &str) -> Result<bool> {
    let mut f = load(env);
    let before = f.tokens.len();
    f.tokens.retain(|t| t.name != name);
    let changed = f.tokens.len() != before;
    if changed {
        save(env, &f)?;
    }
    Ok(changed)
}

/// Resolve a presented secret to its scopes (None if unknown or expired).
pub fn resolve(env: &Env, secret: &str) -> Option<(String, Vec<Scope>)> {
    let h = sha256_hex(secret.trim().as_bytes());
    let t = now();
    load(env).tokens.into_iter().find(|e| constant_eq(&e.hash, &h) && (e.expires_at == 0 || e.expires_at > t)).map(|e| (e.name, e.scopes))
}

/// GUI key: a local secret the GUI presents to get the `approve` scope.
pub fn gui_key(env: &Env) -> Result<String> {
    let p = env.gui_key_file();
    if let Ok(s) = std::fs::read_to_string(&p) {
        let s = s.trim().to_string();
        if s.len() >= 32 {
            return Ok(s);
        }
    }
    env.ensure_dirs()?;
    let k = random_hex(32);
    crate::util::write_atomic(&p, k.as_bytes(), 0o600)?;
    Ok(k)
}

pub fn is_gui_key(env: &Env, presented: &str) -> bool {
    std::fs::read_to_string(env.gui_key_file()).map(|k| constant_eq(k.trim(), presented.trim())).unwrap_or(false)
}

fn constant_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let env = Env::detect(crate::env::EnvOverrides { root: Some(d.path().into()), ..Default::default() });
        let s = create(&env, "claude", vec![Scope::Read], 30).unwrap();
        let (n, sc) = resolve(&env, &s).unwrap();
        assert_eq!(n, "claude");
        assert_eq!(sc, vec![Scope::Read]);
        assert!(resolve(&env, "slens_wrong").is_none());
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(env.tokens_file()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(revoke(&env, "claude").unwrap());
        assert!(resolve(&env, &s).is_none());
        assert_eq!(Scope::parse_list("read,propose").unwrap(), vec![Scope::Read, Scope::Propose]);
        assert!(Scope::parse_list("root").is_err());
    }
}
