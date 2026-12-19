//! SQLite cache (WAL). Readers (CLI queries, MCP) open it read-only and never
//! need the daemon. Writers: the scanner, the tracker, plan creation.

use crate::env::Env;
use crate::model::{App, Plan, Reclaimable, UpdateInfo};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::collections::HashMap;

pub const SCHEMA_VERSION: i64 = 2;

/// v2: dev projects and their dependency/build folders (`dev.rs`).
const SCHEMA_V2: &str = "
CREATE TABLE IF NOT EXISTS dev_projects (id TEXT PRIMARY KEY, path TEXT NOT NULL, total_bytes INTEGER NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS dev_artifacts (
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL, path TEXT NOT NULL, bytes INTEGER NOT NULL, json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS dev_artifacts_project ON dev_artifacts(project_id);
";

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS apps (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    json TEXT NOT NULL,
    fp TEXT NOT NULL DEFAULT '',
    total_bytes INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS apps_total ON apps(total_bytes DESC);
CREATE TABLE IF NOT EXISTS user_tags (
    app_id TEXT NOT NULL, tag TEXT NOT NULL, created_at INTEGER NOT NULL,
    PRIMARY KEY (app_id, tag)
);
CREATE TABLE IF NOT EXISTS usage (
    app_id TEXT PRIMARY KEY, last_used_at INTEGER NOT NULL, source TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS exe_index (path TEXT PRIMARY KEY, app_id TEXT NOT NULL) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS exe_index_app ON exe_index(app_id);
CREATE TABLE IF NOT EXISTS reclaimable (id TEXT PRIMARY KEY, bytes INTEGER NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS updates (app_id TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS user_dirs (path TEXT PRIMARY KEY, bytes INTEGER NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS plans (
    id TEXT PRIMARY KEY, created_at INTEGER NOT NULL, status TEXT NOT NULL, json TEXT NOT NULL
);
";

pub struct Store {
    pub conn: Connection,
    pub readonly: bool,
}

/// A measured user directory (for "top data dirs" and unattributed space).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, utoipa::ToSchema)]
pub struct UserDir {
    pub path: String,
    pub bytes: u64,
    pub kind: crate::model::DataKind,
    /// App this directory is attributed to, if any.
    pub app_id: Option<String>,
    pub confidence: Option<crate::model::Confidence>,
}

impl Store {
    pub fn open_rw(env: &Env) -> Result<Store> {
        env.ensure_dirs().context("create data dir")?;
        let path = env.db_path();
        let conn = Connection::open(&path).with_context(|| format!("open {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let mut s = Store { conn, readonly: false };
        s.migrate()?;
        Ok(s)
    }

    /// Read-only open. Returns `Ok(None)` if the database does not exist yet.
    pub fn open_ro(env: &Env) -> Result<Option<Store>> {
        let path = env.db_path();
        if !path.exists() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .with_context(|| format!("open {} read-only", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let v: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if v < SCHEMA_VERSION {
            drop(conn);
            // Needs migration; do it once with a writable handle.
            let rw = Store::open_rw(env)?;
            drop(rw);
            return Store::open_ro(env);
        }
        Ok(Some(Store { conn, readonly: true }))
    }

    fn migrate(&mut self) -> Result<()> {
        let v: i64 = self.conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if v < 1 {
            self.conn.execute_batch(SCHEMA_V1)?;
        }
        if v < 2 {
            self.conn.execute_batch(SCHEMA_V2)?;
        }
        if v < SCHEMA_VERSION {
            self.conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(())
    }

    pub fn meta_get(&self, key: &str) -> Option<String> {
        self.conn.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get::<_, String>(0)).optional().ok().flatten()
    }

    pub fn meta_i64(&self, key: &str) -> Option<i64> {
        self.meta_get(key).and_then(|v| v.parse().ok())
    }

    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn load_apps(&self) -> Result<Vec<App>> {
        let mut st = self.conn.prepare_cached("SELECT json, fp FROM apps")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::with_capacity(4096);
        for row in rows {
            let (j, fp) = row?;
            if let Ok(mut a) = serde_json::from_str::<App>(&j) {
                a.fp = fp;
                out.push(a);
            }
        }
        Ok(out)
    }

    pub fn get_app(&self, id: &str) -> Result<Option<App>> {
        let r = self
            .conn
            .query_row("SELECT json, fp FROM apps WHERE id=?1", [id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .optional()?;
        Ok(r.and_then(|(j, fp)| {
            serde_json::from_str::<App>(&j).ok().map(|mut a| {
                a.fp = fp;
                a
            })
        }))
    }

    pub fn count_apps(&self) -> usize {
        self.conn.query_row("SELECT COUNT(*) FROM apps", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
    }

    /// Replace the full app set atomically (rows not in `apps` are deleted).
    pub fn replace_apps(&mut self, apps: &[App]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("CREATE TEMP TABLE IF NOT EXISTS keep_ids (id TEXT PRIMARY KEY)", [])?;
        tx.execute("DELETE FROM keep_ids", [])?;
        {
            let mut keep = tx.prepare_cached("INSERT OR IGNORE INTO keep_ids(id) VALUES (?1)")?;
            let mut up = tx.prepare_cached(
                "INSERT INTO apps(id,source,json,fp,total_bytes) VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(id) DO UPDATE SET source=excluded.source, json=excluded.json, fp=excluded.fp, total_bytes=excluded.total_bytes",
            )?;
            for a in apps {
                let j = serde_json::to_string(a)?;
                keep.execute([&a.id])?;
                up.execute(params![a.id, a.source.as_str(), j, a.fp, a.total_bytes() as i64])?;
            }
        }
        tx.execute("DELETE FROM apps WHERE id NOT IN (SELECT id FROM keep_ids)", [])?;
        tx.execute("DELETE FROM exe_index WHERE app_id NOT IN (SELECT id FROM keep_ids)", [])?;
        tx.execute("DELETE FROM keep_ids", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn user_tags(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut st = self.conn.prepare_cached("SELECT app_id, tag FROM user_tags ORDER BY app_id, tag")?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (a, t) = r?;
            out.entry(a).or_default().push(t);
        }
        Ok(out)
    }

    pub fn add_tag(&self, app_id: &str, tag: &str) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO user_tags(app_id, tag, created_at) VALUES (?1, ?2, ?3)",
            params![app_id, tag, crate::util::now()],
        )?;
        Ok(n > 0)
    }

    pub fn rm_tag(&self, app_id: &str, tag: &str) -> Result<bool> {
        let n = self.conn.execute("DELETE FROM user_tags WHERE app_id=?1 AND tag=?2", params![app_id, tag])?;
        Ok(n > 0)
    }

    pub fn usage(&self) -> Result<HashMap<String, (i64, String)>> {
        let mut st = self.conn.prepare_cached("SELECT app_id, last_used_at, source FROM usage")?;
        let mut out = HashMap::new();
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))? {
            let (a, t, s) = r?;
            out.insert(a, (t, s));
        }
        Ok(out)
    }

    /// Batch-record usage; keeps the newest timestamp per app.
    pub fn record_usage(&mut self, rows: &[(String, i64)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut st = tx.prepare_cached(
                "INSERT INTO usage(app_id,last_used_at,source) VALUES(?1,?2,'tracker')
                 ON CONFLICT(app_id) DO UPDATE SET last_used_at=MAX(last_used_at, excluded.last_used_at), source='tracker'",
            )?;
            for (a, t) in rows {
                st.execute(params![a, t])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn replace_exe_for(&mut self, app_ids: &[String], rows: &[(String, String)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut del = tx.prepare_cached("DELETE FROM exe_index WHERE app_id=?1")?;
            for a in app_ids {
                del.execute([a])?;
            }
            let mut ins = tx.prepare_cached("INSERT OR REPLACE INTO exe_index(path, app_id) VALUES (?1, ?2)")?;
            for (p, a) in rows {
                ins.execute(params![p, a])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn lookup_exe(&self, path: &str) -> Option<String> {
        let mut st = self.conn.prepare_cached("SELECT app_id FROM exe_index WHERE path=?1").ok()?;
        st.query_row([path], |r| r.get::<_, String>(0)).optional().ok().flatten()
    }

    pub fn exe_count(&self) -> usize {
        self.conn.query_row("SELECT COUNT(*) FROM exe_index", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
    }

    pub fn replace_reclaimable(&mut self, items: &[Reclaimable]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM reclaimable", [])?;
        {
            let mut st = tx.prepare_cached("INSERT INTO reclaimable(id,bytes,json) VALUES(?1,?2,?3)")?;
            for r in items {
                st.execute(params![r.id, r.bytes as i64, serde_json::to_string(r)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_reclaimable(&self) -> Result<Vec<Reclaimable>> {
        let mut st = self.conn.prepare_cached("SELECT json FROM reclaimable ORDER BY bytes DESC")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(|j| serde_json::from_str(&j).ok()).collect())
    }

    pub fn replace_updates(&mut self, items: &[UpdateInfo]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM updates", [])?;
        {
            let mut st = tx.prepare_cached("INSERT OR REPLACE INTO updates(app_id,json) VALUES(?1,?2)")?;
            for u in items {
                st.execute(params![u.app_id, serde_json::to_string(u)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_updates(&self) -> Result<Vec<UpdateInfo>> {
        let mut st = self.conn.prepare_cached("SELECT json FROM updates ORDER BY app_id")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(|j| serde_json::from_str(&j).ok()).collect())
    }

    pub fn replace_user_dirs(&mut self, dirs: &[UserDir]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM user_dirs", [])?;
        {
            let mut st = tx.prepare_cached("INSERT OR REPLACE INTO user_dirs(path,bytes,json) VALUES(?1,?2,?3)")?;
            for d in dirs {
                st.execute(params![d.path, d.bytes as i64, serde_json::to_string(d)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_user_dirs(&self, limit: usize) -> Result<Vec<UserDir>> {
        let mut st = self.conn.prepare_cached("SELECT json FROM user_dirs ORDER BY bytes DESC LIMIT ?1")?;
        let rows = st.query_map([limit as i64], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(|j| serde_json::from_str(&j).ok()).collect())
    }

    pub fn save_plan(&self, p: &Plan) -> Result<()> {
        self.conn.execute(
            "INSERT INTO plans(id,created_at,status,json) VALUES(?1,?2,?3,?4)
             ON CONFLICT(id) DO UPDATE SET status=excluded.status, json=excluded.json",
            params![p.id, p.created_at, p.status.as_str(), serde_json::to_string(p)?],
        )?;
        Ok(())
    }

    pub fn load_plan(&self, id: &str) -> Result<Option<Plan>> {
        let j: Option<String> = self.conn.query_row("SELECT json FROM plans WHERE id=?1", [id], |r| r.get(0)).optional()?;
        Ok(j.and_then(|j| serde_json::from_str(&j).ok()))
    }

    pub fn list_plans(&self, limit: usize) -> Result<Vec<Plan>> {
        let mut st = self.conn.prepare_cached("SELECT json FROM plans ORDER BY created_at DESC LIMIT ?1")?;
        let rows = st.query_map([limit as i64], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(|j| serde_json::from_str(&j).ok()).collect())
    }
}
