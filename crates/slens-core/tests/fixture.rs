//! End-to-end scanner tests against a fake system root (`--root` fixture).
//! Nothing here touches the real system.

use slens_core::config::Config;
use slens_core::env::{Env, EnvOverrides};
use slens_core::model::{Progress, Source};
use slens_core::planner::{self, PlanCtx, PlanError, UninstallRequest};
use slens_core::query;
use slens_core::scan::{self, ScanOptions, Scope};
use slens_core::store::Store;
use slens_core::testkit::build_fixture;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn env_for(root: &Path) -> Env {
    Env::detect(EnvOverrides { root: Some(root.to_path_buf()), ..Default::default() })
}

fn quiet(_: &Progress) {}

#[test]
fn full_fixture_scan() {
    let d = tempfile::tempdir().unwrap();
    build_fixture(d.path()).unwrap();
    let env = env_for(d.path());
    let cfg = Config { user_cache_min_mb: 1, ..Default::default() };
    cfg.save(&env).unwrap();
    let rep = scan::run(&env, &cfg, &ScanOptions { scope: Scope::All, full: false, progress: &quiet }).unwrap();
    assert!(rep.phase1_ms < 1000, "phase 1 took {} ms", rep.phase1_ms);

    let store = Store::open_ro(&env).unwrap().unwrap();
    let view = query::load_view(&store, &cfg).unwrap();
    let get = |id: &str| view.apps.iter().find(|a| a.id == id).unwrap_or_else(|| panic!("missing {id}"));

    // Counts: 13 apt (rc excluded), 1 flatpak app + 2 runtimes, 1 snap, 1 AppImage.
    let apt = view.apps.iter().filter(|a| a.source() == Source::Apt).count();
    assert_eq!(apt, 13);
    assert_eq!(view.apps.iter().filter(|a| a.source() == Source::Flatpak).count(), 3);
    assert_eq!(view.apps.iter().filter(|a| a.source() == Source::Snap).count(), 1);
    assert_eq!(view.apps.iter().filter(|a| a.source() == Source::Appimage).count(), 1);

    // Sizes: allocated blocks of package files, hardlink counted once.
    let cow = get("apt:cowsay");
    let blocks = |p: &str| std::fs::metadata(d.path().join(p)).unwrap().blocks() * 512;
    assert_eq!(cow.size_on_disk, Some(blocks("usr/games/cowsay") + blocks("usr/share/cowsay/cows/default.cow")));
    assert_eq!(cow.installed_at_source.as_deref(), Some("dpkg_log"));
    assert_eq!(get("apt:bigeditor").installed_at_source.as_deref(), Some("dpkg_log"));
    assert_eq!(get("apt:devtool-dev").installed_at_source.as_deref(), Some("list_mtime"));
    assert!(cow.update_available);

    // Tags.
    let t = |id: &str, tag: &str| get(id).has_tag(tag);
    assert!(t("apt:coreutils", "system") && t("apt:coreutils", "cli"));
    assert!(t("apt:gnome-shell", "system"), "in pop-desktop closure");
    assert!(t("apt:network-manager", "service"));
    assert!(t("apt:bigeditor", "gui-app"));
    assert!(t("apt:libfoo1", "library"));
    assert!(t("apt:devtool-dev", "dev"));
    assert!(t("apt:linux-image-6.5.0-10-generic", "kernel"));
    assert!(t("flatpak:org.example.Paint", "flatpak") && t("flatpak:org.example.Paint", "gui-app"));
    assert!(t("snap:hello", "snap"));
    assert!(t("apt:libcow1", "auto-installed"));
    // Orphans: oldlib0 only (kernels are kept like apt's VersionedKernelPackages: newest two).
    let orphans: Vec<&str> = view.apps.iter().filter(|a| a.is_orphan).map(|a| a.id.as_str()).collect();
    assert_eq!(orphans, vec!["apt:linux-image-6.2.0-1-generic", "apt:oldlib0"]);

    // Protected.
    assert!(get("apt:pop-desktop").protected);
    assert!(get("apt:coreutils").protected);
    assert!(!get("apt:cowsay").protected);

    // User data attribution.
    let be = get("apt:bigeditor");
    assert!(be.data_paths.iter().any(|p| p.path.ends_with(".config/bigeditor") && p.confidence == slens_core::model::Confidence::High));
    assert!(be.cache_size > 0);
    let paint = get("flatpak:org.example.Paint");
    assert!(paint.data_paths.iter().any(|p| p.path.ends_with(".var/app/org.example.Paint")));
    assert_eq!(paint.version, "2.1");

    // Reclaimable.
    let rec = store.load_reclaimable().unwrap();
    let ids: Vec<&str> = rec.iter().map(|r| r.id.as_str()).collect();
    for want in
        ["apt_cache", "snap_old_revisions", "flatpak_unused", "old_kernels", "apt_orphans", "thumbnails", "trash", "user_cache:huge-cache"]
    {
        assert!(ids.contains(&want), "missing reclaimable {want}: {ids:?}");
    }
    assert!(ids.iter().any(|i| i.starts_with("leftover:") && i.contains("org.gone.App")), "{ids:?}");
    assert!(ids.iter().any(|i| i.starts_with("leftover:") && i.contains("oldapp")), "{ids:?}");
    let fu = rec.iter().find(|r| r.id == "flatpak_unused").unwrap();
    assert_eq!(fu.targets, vec!["system:runtime/org.gnome.Platform/x86_64/45"]);
    let ok = rec.iter().find(|r| r.id == "old_kernels").unwrap();
    // Running kernel of the test host is unknown here; the newest fixture kernel is always kept.
    assert!(!ok.targets.contains(&"linux-image-6.8.0-31-generic".to_string()));
    assert!(!ids.contains(&"leftover:.ssh"));

    // Snapshot written and within budget.
    let md = std::fs::read_to_string(env.snapshot_md()).unwrap();
    assert!(md.contains("# SpaceLens snapshot") && md.contains("apt:bigeditor"));
    assert!(slens_core::snapshot::estimate_tokens(&md) < 4000);
    assert!(env.snapshot_json().exists());

    // Incremental: nothing changed -> everything reused.
    let rep2 = scan::run(&env, &cfg, &ScanOptions { scope: Scope::Apps, full: false, progress: &quiet }).unwrap();
    assert_eq!(rep2.measured, 0, "{rep2:?}");
    // Change one package -> only it is re-measured.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let cl = d.path().join("var/lib/dpkg/info/cowsay.list");
    let txt = std::fs::read_to_string(&cl).unwrap();
    std::fs::write(&cl, txt).unwrap();
    let rep3 = scan::run(&env, &cfg, &ScanOptions { scope: Scope::Apps, full: false, progress: &quiet }).unwrap();
    assert_eq!(rep3.measured, 1, "{rep3:?}");
}

#[test]
fn protected_plans_are_refused() {
    let d = tempfile::tempdir().unwrap();
    build_fixture(d.path()).unwrap();
    let env = env_for(d.path());
    let cfg = Config::default();
    scan::run(&env, &cfg, &ScanOptions { scope: Scope::Apps, full: false, progress: &quiet }).unwrap();
    let store = Store::open_ro(&env).unwrap().unwrap();
    let view = query::load_view(&store, &cfg).unwrap();
    let (mut protect, arch) = planner::protect_ctx(&env, &cfg);
    // Pretend the fixture's 6.5 kernel is the running one.
    protect.running_kernel = "6.5.0-10-generic".into();
    let ctx = PlanCtx { env: &env, cfg: &cfg, view: &view, reclaim: &[], updates: &[], protect, native_arch: arch };
    for id in ["apt:pop-desktop", "apt:coreutils"] {
        match planner::create_uninstall(&ctx, &UninstallRequest { app_ids: vec![id.into()], ..Default::default() }, "test") {
            Err(PlanError::Blocked(r)) => assert!(!r.is_empty()),
            other => panic!("{id} should be refused, got {other:?}"),
        }
    }
    // The running kernel's package is protected by the helper's rules as well.
    assert!(ctx.protect.apt_reason("linux-image-6.5.0-10-generic").is_some());
    assert!(ctx.protect.apt_reason("linux-image-6.8.0-31-generic").is_some(), "newest kernel kept");
    assert!(ctx.protect.apt_reason("linux-image-6.2.0-1-generic").is_none());
}

#[test]
fn full_uninstall_plan_items() {
    use slens_core::model::{RelatedKind, StepAction};
    let d = tempfile::tempdir().unwrap();
    build_fixture(d.path()).unwrap();
    let env = env_for(d.path());
    let cfg = Config { user_cache_min_mb: 1, ..Default::default() };
    scan::run(&env, &cfg, &ScanOptions { scope: Scope::All, full: false, progress: &quiet }).unwrap();
    let store = Store::open_ro(&env).unwrap().unwrap();
    let view = query::load_view(&store, &cfg).unwrap();
    let (mut protect, arch) = planner::protect_ctx(&env, &cfg);
    protect.running_kernel = "6.5.0-10-generic".into();
    let ctx = PlanCtx { env: &env, cfg: &cfg, view: &view, reclaim: &[], updates: &[], protect, native_arch: arch };
    let req = |ids: &[&str], select: Option<Vec<String>>| UninstallRequest {
        app_ids: ids.iter().map(|s| s.to_string()).collect(),
        full: Some(true),
        select,
        ..Default::default()
    };

    // A dependency only cowsay pulled in is an item, selected by default, purged by name.
    let p = planner::create_uninstall(&ctx, &req(&["apt:cowsay"], None), "test").unwrap();
    let dep = p.related_items.iter().find(|i| i.package.as_deref() == Some("libcow1")).expect("libcow1 item");
    assert!(dep.kind == RelatedKind::Dependency && dep.selected && dep.selectable);
    assert!(p.steps.iter().all(|s| s.action != StepAction::AptAutoremove));
    let purge = p.steps.iter().find(|s| s.action == StepAction::AptPurge).unwrap();
    assert!(purge.targets.contains(&"cowsay".to_string()) && purge.targets.contains(&"libcow1".to_string()));
    // Deselecting it keeps the package.
    let p2 = planner::create_uninstall(&ctx, &req(&["apt:cowsay"], Some(vec![])), "test").unwrap();
    assert!(!p2.steps.iter().any(|s| s.targets.contains(&"libcow1".to_string())));
    assert_ne!(p.content_hash, p2.content_hash, "selection is covered by the approval hash");

    // User data: config off, cache on by default; selecting the config adds it to the delete step.
    let p = planner::create_uninstall(&ctx, &req(&["apt:bigeditor"], None), "test").unwrap();
    let cfg_item = p.related_items.iter().find(|i| i.kind == RelatedKind::Config).expect("config item");
    let cache_item = p.related_items.iter().find(|i| i.kind == RelatedKind::Cache).expect("cache item");
    assert!(cfg_item.user_data && !cfg_item.selected && cfg_item.selectable);
    assert!(cache_item.selected && !cache_item.user_data);
    let del = p.steps.iter().find(|s| s.action == StepAction::DeletePaths).unwrap();
    assert_eq!(del.targets, vec![cache_item.path.clone().unwrap()]);
    let sel = vec![cfg_item.id.clone(), cache_item.id.clone()];
    let p3 = planner::create_uninstall(&ctx, &req(&["apt:bigeditor"], Some(sel.clone())), "test").unwrap();
    let del = p3.steps.iter().find(|s| s.action == StepAction::DeletePaths).unwrap();
    assert_eq!(del.targets.len(), 2);
    assert_eq!(
        p3.related_items.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
        p.related_items.iter().map(|i| i.id.clone()).collect::<Vec<_>>()
    );
    // Backup mode moves the selection instead of deleting it.
    let mut b = req(&["apt:bigeditor"], Some(sel));
    b.purge_data = Some("backup".into());
    let pb = planner::create_uninstall(&ctx, &b, "test").unwrap();
    assert!(pb.steps.iter().any(|s| s.action == StepAction::BackupPaths) && !pb.steps.iter().any(|s| s.action == StepAction::DeletePaths));
    // Unknown ids and protected apps are refused; a plain uninstall has no items.
    assert!(matches!(
        planner::create_uninstall(&ctx, &req(&["apt:cowsay"], Some(vec!["it_nope".into()])), "t"),
        Err(PlanError::BadRequest(_))
    ));
    assert!(matches!(planner::create_uninstall(&ctx, &req(&["apt:coreutils"], None), "t"), Err(PlanError::Blocked(_))));
    let plain =
        planner::create_uninstall(&ctx, &UninstallRequest { app_ids: vec!["apt:cowsay".into()], ..Default::default() }, "t").unwrap();
    assert!(plain.related_items.is_empty());
}
