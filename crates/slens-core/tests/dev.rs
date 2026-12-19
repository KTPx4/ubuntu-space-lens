//! Dev projects end to end on a fixture root: scan (Scope::Dev / All), service
//! listing, plan, approval, execution and the re-checks at execution time.
//! Nothing here touches the real system.

use slens_core::config::Config;
use slens_core::dev::DevCleanRequest;
use slens_core::env::{Env, EnvOverrides};
use slens_core::executor::{self, RootRunner};
use slens_core::model::{PlanKind, PlanStatus, Progress, StepAction};
use slens_core::ops::{HelperRequest, HelperResponse};
use slens_core::planner;
use slens_core::scan::{self, ScanOptions, Scope};
use slens_core::service::{Caller, CreatePlanRequest, Service};
use slens_core::service_dev::DevQuery;
use slens_core::store::Store;
use slens_core::testkit::build_fixture;
use slens_core::tokens::Scope as Sc;
use std::path::Path;
use std::time::{Duration, SystemTime};

struct NoRoot;
impl RootRunner for NoRoot {
    fn run(&self, _: &HelperRequest) -> anyhow::Result<HelperResponse> {
        anyhow::bail!("no root steps in dev plans")
    }
}

fn quiet(_: &Progress) {}

fn write(p: &Path, n: usize) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, vec![1u8; n]).unwrap();
}

/// Set every mtime below `p` (and `p`) to `days` ago, so the project is not "recent".
fn age(p: &Path, days: u64) {
    let t = SystemTime::now() - Duration::from_secs(days * 86_400);
    for e in walk(p) {
        if let Ok(f) = std::fs::File::open(&e) {
            f.set_modified(t).unwrap();
        }
    }
}

fn walk(p: &Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![p.to_path_buf()];
    if p.is_dir() && !p.is_symlink() {
        for e in std::fs::read_dir(p).unwrap().flatten() {
            out.extend(walk(&e.path()));
        }
    }
    out
}

fn cli() -> Caller {
    Caller::new("cli", &[Sc::Read, Sc::Propose, Sc::Execute])
}

#[test]
fn dev_scan_plan_execute() {
    let d = tempfile::tempdir().unwrap();
    build_fixture(d.path()).unwrap();
    let env = Env::detect(EnvOverrides { root: Some(d.path().into()), ..Default::default() });
    let h = std::fs::canonicalize(&env.home).unwrap();
    write(&h.join("code/old/package.json"), 10);
    write(&h.join("code/old/package-lock.json"), 10);
    write(&h.join("code/old/node_modules/lib/index.js"), 200_000);
    write(&h.join("code/old/dist/app.js"), 30_000);
    age(&h.join("code/old"), 3);
    write(&h.join("code/fresh/package.json"), 10);
    write(&h.join("code/fresh/pnpm-lock.yaml"), 10);
    write(&h.join("code/fresh/node_modules/lib/index.js"), 50_000);
    write(&h.join("code/rs/Cargo.toml"), 10);
    write(&h.join("code/rs/target/debug/app"), 100_000);
    write(&h.join("precious/keep.txt"), 1000);
    age(&h.join("code/rs"), 3);

    let cfg = Config::default();
    cfg.save(&env).unwrap();
    let rep = scan::run(&env, &cfg, &ScanOptions { scope: Scope::All, full: false, progress: &quiet }).unwrap();
    assert_eq!(rep.dev_projects, 3, "{rep:?}");
    assert!(rep.dev_ms < 5000);
    let svc = Service::new(env.clone());
    let c = cli();

    let all = svc.dev_projects(&DevQuery::default(), &c).unwrap();
    assert!(!all.meta.stale, "{:?}", all.meta.stale_reasons);
    assert_eq!(all.data.projects_total, 3);
    assert_eq!(all.data.projects[0].path, h.join("code/old").to_string_lossy(), "biggest first");
    assert!(all.data.projects.iter().all(|p| p.artifacts.iter().all(|a| a.paths.is_empty())), "listing leaves out paths");
    let old = all.data.projects.iter().find(|p| p.path.ends_with("code/old")).unwrap().clone();
    let fresh = all.data.projects.iter().find(|p| p.path.ends_with("code/fresh")).unwrap().clone();
    let rs = all.data.projects.iter().find(|p| p.path.ends_with("code/rs")).unwrap().clone();
    assert!(!old.active && fresh.active && fresh.recent);
    assert_eq!(old.default_bytes, old.artifacts.iter().find(|a| a.name == "node_modules").unwrap().bytes, "dist is medium: not default");
    assert_eq!(all.data.default_bytes, old.default_bytes + rs.default_bytes);
    let q = |q: DevQuery| svc.dev_projects(&q, &c).unwrap().data.projects.len();
    assert_eq!(q(DevQuery { stack: Some("rust".into()), ..Default::default() }), 1);
    assert_eq!(q(DevQuery { hide_active: Some(true), ..Default::default() }), 2);
    assert_eq!(q(DevQuery { min_size: Some("150K".into()), ..Default::default() }), 1);
    assert_eq!(q(DevQuery { q: Some("FRESH".into()), ..Default::default() }), 1);
    let names = svc.dev_projects(&DevQuery { sort: Some("name".into()), ..Default::default() }, &c).unwrap();
    assert_eq!(names.data.projects.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["fresh", "old", "rs"]);
    assert!(svc.dev_projects(&DevQuery { sort: Some("bogus".into()), ..Default::default() }, &c).is_err());
    let one = svc.dev_project(&old.id, &c).unwrap().data;
    assert_eq!(one.artifacts.iter().map(|a| a.paths.len()).sum::<usize>(), 2, "single project has paths");
    assert_eq!(svc.dev_project(&old.path, &c).unwrap().data.id, old.id);

    // Plans: an active project has nothing selected by default.
    let mk = |r: DevCleanRequest| svc.plan_create(&CreatePlanRequest::DevClean(r), &c);
    let e = mk(DevCleanRequest { project_ids: Some(vec![fresh.id.clone()]), ..Default::default() }).unwrap_err();
    assert!(e.error.contains("active"), "{e}");
    assert!(mk(DevCleanRequest { artifact_ids: Some(vec!["da_nope".into()]), ..Default::default() }).is_err());
    assert!(mk(DevCleanRequest::default()).is_err());
    let fresh_nm = fresh.artifacts[0].id.clone();
    let p2 = mk(DevCleanRequest { artifact_ids: Some(vec![fresh_nm]), ..Default::default() }).unwrap();
    assert!(p2.warnings.iter().any(|w| w.contains("last 24 h")), "{:?}", p2.warnings);

    let p = mk(DevCleanRequest { project_ids: Some(vec![old.id.clone()]), ..Default::default() }).unwrap();
    assert_eq!(p.kind, PlanKind::DevClean);
    assert!(!p.requires_root);
    assert_eq!(p.steps.len(), 1);
    assert_eq!(p.steps[0].action, StepAction::DeleteDevArtifacts);
    assert_eq!(p.steps[0].paths.len(), 1, "only node_modules");
    assert!(p.est_bytes >= 200_000);

    // Not approved: refused. Approved: deletes exactly the selected folder.
    let store = Store::open_rw(&env).unwrap();
    let mut plan = store.load_plan(&p.id).unwrap().unwrap();
    assert!(executor::execute(&env, &cfg, plan.clone(), false, &NoRoot).is_err());
    planner::approve(&mut plan, "gui", false).unwrap();
    let done = executor::execute(&env, &cfg, plan, false, &NoRoot).unwrap();
    assert_eq!(done.status, PlanStatus::Done, "{:?}", done.result);
    let r = done.result.unwrap();
    assert!(r.freed_bytes_measured >= 200_000, "{r:?}");
    assert!(!h.join("code/old/node_modules").exists());
    assert!(h.join("code/old/dist/app.js").exists() && h.join("code/old/package.json").exists());

    // Swapped for a symlink after approval: refused at execution, the target survives.
    let p3 = mk(DevCleanRequest { project_ids: Some(vec![rs.id.clone()]), ..Default::default() }).unwrap();
    let mut plan3 = store.load_plan(&p3.id).unwrap().unwrap();
    planner::approve(&mut plan3, "gui", false).unwrap();
    std::fs::remove_dir_all(h.join("code/rs/target")).unwrap();
    std::os::unix::fs::symlink(h.join("precious"), h.join("code/rs/target")).unwrap();
    let res = executor::execute(&env, &cfg, plan3, false, &NoRoot).unwrap();
    assert_eq!(res.status, PlanStatus::Failed);
    let msg = &res.result.unwrap().steps[0].message;
    assert!(msg.contains("symlink"), "{msg}");
    assert!(h.join("precious/keep.txt").exists());

    // A new scan sees the change; changed settings make the cache stale.
    scan::run(&env, &cfg, &ScanOptions { scope: Scope::Dev, full: false, progress: &quiet }).unwrap();
    let after = svc.dev_projects(&DevQuery::default(), &c).unwrap();
    assert!(after.data.projects.iter().find(|p| p.path.ends_with("code/old")).unwrap().artifacts.iter().all(|a| a.name != "node_modules"));
    Config { dev_max_depth: 3, ..cfg }.save(&env).unwrap();
    assert!(svc.dev_projects(&DevQuery::default(), &c).unwrap().meta.stale);
}

#[test]
fn schema_v1_database_migrates() {
    let d = tempfile::tempdir().unwrap();
    let env = Env::detect(EnvOverrides { root: Some(d.path().into()), ..Default::default() });
    env.ensure_dirs().unwrap();
    {
        let c = rusqlite::Connection::open(env.db_path()).unwrap();
        c.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); PRAGMA user_version = 1;").unwrap();
    }
    let s = Store::open_ro(&env).unwrap().unwrap();
    assert!(s.load_dev().unwrap().is_empty());
    let v: i64 = s.conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(v, slens_core::store::SCHEMA_VERSION);
    let svc = Service::new(env);
    let l = svc.dev_projects(&DevQuery::default(), &cli()).unwrap();
    assert!(l.meta.stale && l.meta.warning.is_some() && l.data.projects.is_empty());
}
