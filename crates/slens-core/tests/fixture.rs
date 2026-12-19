//! End-to-end scanner tests against a fake system root (`--root` fixture).
//! Nothing here touches the real system.

use slens_core::config::Config;
use slens_core::env::{Env, EnvOverrides};
use slens_core::model::{Progress, Source};
use slens_core::planner::{self, PlanCtx, PlanError, UninstallRequest};
use slens_core::query;
use slens_core::scan::{self, ScanOptions, Scope};
use slens_core::store::Store;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

struct Pkg<'a> {
    name: &'a str,
    section: &'a str,
    priority: &'a str,
    essential: bool,
    depends: &'a str,
    files: &'a [(&'a str, usize)],
    auto: bool,
}

fn write(p: &Path, data: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

pub fn build_fixture(root: &Path) {
    let pkgs = [
        Pkg { name: "coreutils", section: "utils", priority: "required", essential: true, depends: "", files: &[("/usr/bin/ls", 40_000)], auto: false },
        Pkg { name: "pop-desktop", section: "metapackages", priority: "optional", essential: false, depends: "gnome-shell, network-manager", files: &[], auto: false },
        Pkg { name: "gnome-shell", section: "gnome", priority: "optional", essential: false, depends: "libfoo1", files: &[("/usr/bin/gnome-shell", 120_000)], auto: true },
        Pkg { name: "network-manager", section: "net", priority: "optional", essential: false, depends: "", files: &[("/usr/sbin/NetworkManager", 80_000), ("/usr/lib/systemd/system/NetworkManager.service", 900)], auto: true },
        Pkg { name: "libfoo1", section: "libs", priority: "optional", essential: false, depends: "", files: &[("/usr/lib/x86_64-linux-gnu/libfoo.so.1", 300_000)], auto: true },
        Pkg { name: "cowsay", section: "games", priority: "optional", essential: false, depends: "libcow1", files: &[("/usr/games/cowsay", 20_000), ("/usr/share/cowsay/cows/default.cow", 2_000)], auto: false },
        Pkg { name: "libcow1", section: "libs", priority: "optional", essential: false, depends: "", files: &[("/usr/lib/x86_64-linux-gnu/libcow.so.1", 50_000)], auto: true },
        Pkg { name: "oldlib0", section: "libs", priority: "optional", essential: false, depends: "", files: &[("/usr/lib/x86_64-linux-gnu/libold.so.0", 700_000)], auto: true },
        Pkg { name: "bigeditor", section: "editors", priority: "optional", essential: false, depends: "", files: &[("/usr/bin/bigeditor", 2_000_000), ("/usr/share/applications/bigeditor.desktop", 200)], auto: false },
        Pkg { name: "devtool-dev", section: "libdevel", priority: "optional", essential: false, depends: "", files: &[("/usr/include/devtool.h", 10_000)], auto: false },
        Pkg { name: "linux-image-6.8.0-31-generic", section: "kernel", priority: "optional", essential: false, depends: "", files: &[("/boot/vmlinuz-6.8.0-31-generic", 1_000_000)], auto: true },
        Pkg { name: "linux-image-6.5.0-10-generic", section: "kernel", priority: "optional", essential: false, depends: "", files: &[("/boot/vmlinuz-6.5.0-10-generic", 1_000_000)], auto: true },
        Pkg { name: "linux-image-6.2.0-1-generic", section: "kernel", priority: "optional", essential: false, depends: "", files: &[("/boot/vmlinuz-6.2.0-1-generic", 1_000_000)], auto: true },
    ];
    let mut status = String::new();
    let mut ext = String::new();
    for p in &pkgs {
        let size: usize = p.files.iter().map(|f| f.1).sum::<usize>() / 1024 + 1;
        status.push_str(&format!(
            "Package: {}\nStatus: install ok installed\nPriority: {}\nSection: {}\nInstalled-Size: {size}\nArchitecture: amd64\nVersion: 1.0-1\n{}{}Description: {} package\n line two\n\n",
            p.name,
            p.priority,
            p.section,
            if p.essential { "Essential: yes\n" } else { "" },
            if p.depends.is_empty() { String::new() } else { format!("Depends: {}\n", p.depends) },
            p.name
        ));
        ext.push_str(&format!("Package: {}\nArchitecture: amd64\nAuto-Installed: {}\n\n", p.name, if p.auto { 1 } else { 0 }));
        let mut list = String::from("/.\n/usr\n/usr/bin\n");
        for (f, n) in p.files {
            let path = root.join(f.trim_start_matches('/'));
            write(&path, &vec![7u8; *n]);
            if f.contains("/bin/") || f.contains("/sbin/") || f.contains("/games/") {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            list.push_str(f);
            list.push('\n');
        }
        write(&root.join(format!("var/lib/dpkg/info/{}.list", p.name)), list.as_bytes());
    }
    // Hardlink inside one package: counted once.
    std::fs::hard_link(root.join("usr/games/cowsay"), root.join("usr/games/cowthink")).unwrap();
    let mut cl = std::fs::read_to_string(root.join("var/lib/dpkg/info/cowsay.list")).unwrap();
    cl.push_str("/usr/games/cowthink\n");
    write(&root.join("var/lib/dpkg/info/cowsay.list"), cl.as_bytes());
    // A removed package with leftover config.
    status.push_str("Package: oldapp\nStatus: deinstall ok config-files\nArchitecture: amd64\nVersion: 1\nDescription: old\n\n");
    write(&root.join("var/lib/dpkg/status"), status.as_bytes());
    write(&root.join("var/lib/dpkg/arch"), b"amd64\n");
    write(&root.join("var/lib/apt/extended_states"), ext.as_bytes());
    write(&root.join("var/log/dpkg.log"), b"2026-01-02 10:00:00 install cowsay:amd64 <none> 1.0-1\n2026-01-03 10:00:00 remove oldapp:amd64 1 <none>\n");
    {
        use std::io::Write;
        let f = std::fs::File::create(root.join("var/log/dpkg.log.2.gz")).unwrap();
        let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        gz.write_all(b"2025-06-01 09:00:00 install bigeditor:amd64 <none> 1.0-1\n").unwrap();
        gz.finish().unwrap();
    }
    write(&root.join("etc/os-release"), b"PRETTY_NAME=\"Fixture OS 1.0\"\n");
    write(&root.join("usr/share/applications/bigeditor.desktop"), b"[Desktop Entry]\nType=Application\nName=Big Editor\nExec=/usr/bin/bigeditor %F\nStartupWMClass=BigEditor\n");
    // apt cache
    write(&root.join("var/cache/apt/archives/foo_1.0_amd64.deb"), &vec![1u8; 300_000]);
    write(&root.join("var/log/journal/abc/system.journal"), &vec![1u8; 100_000]);
    // Flatpak app + used runtime + unused runtime.
    let fp = root.join("var/lib/flatpak");
    let app = fp.join("app/org.example.Paint/x86_64/stable/abc123");
    write(&app.join("metadata"), b"[Application]\nname=org.example.Paint\nruntime=org.gnome.Platform/x86_64/46\ncommand=paint\n");
    write(&app.join("files/bin/paint"), &vec![3u8; 500_000]);
    write(&app.join("files/share/metainfo/org.example.Paint.metainfo.xml"), b"<component><name>Paint</name><summary>Draw things</summary><releases><release version=\"2.1\"/></releases></component>");
    write(&app.join("export/share/applications/org.example.Paint.desktop"), b"[Desktop Entry]\nType=Application\nName=Paint\nExec=flatpak run org.example.Paint\n");
    std::os::unix::fs::symlink("abc123", fp.join("app/org.example.Paint/x86_64/stable/active")).unwrap();
    std::os::unix::fs::symlink("x86_64/stable", fp.join("app/org.example.Paint/current")).unwrap();
    for (id, br, n) in [("org.gnome.Platform", "46", 900_000), ("org.gnome.Platform", "45", 800_000)] {
        let d = fp.join(format!("runtime/{id}/x86_64/{br}/def"));
        write(&d.join("metadata"), format!("[Runtime]\nname={id}\n").as_bytes());
        write(&d.join("files/lib/x.so"), &vec![4u8; n]);
        std::os::unix::fs::symlink("def", fp.join(format!("runtime/{id}/x86_64/{br}/active"))).unwrap();
    }
    write(&fp.join("exports/share/applications/org.example.Paint.desktop"), b"[Desktop Entry]\nType=Application\nName=Paint\nExec=flatpak run org.example.Paint\nX-Flatpak=org.example.Paint\n");
    // Snap with a disabled revision.
    write(&root.join("var/lib/snapd/snaps/hello_10.snap"), &vec![5u8; 200_000]);
    write(&root.join("var/lib/snapd/snaps/hello_11.snap"), &vec![5u8; 210_000]);
    write(&root.join("snap/hello/11/meta/snap.yaml"), b"name: hello\nversion: 2.10\nsummary: Hello world\ntype: app\n");
    std::os::unix::fs::symlink("11", root.join("snap/hello/current")).unwrap();
    // Home: user data, caches, leftovers, trash, AppImage.
    let h = root.join("home/user");
    write(&h.join(".config/bigeditor/settings.json"), &vec![b'x'; 40_000]);
    write(&h.join(".cache/bigeditor/cache.bin"), &vec![b'x'; 150_000_000 / 1000]);
    write(&h.join(".cache/huge-cache/blob"), &vec![b'z'; 1_200_000]);
    write(&h.join(".cache/thumbnails/normal/a.png"), &vec![b'p'; 30_000]);
    write(&h.join(".var/app/org.example.Paint/config/x"), &vec![b'c'; 20_000]);
    write(&h.join(".var/app/org.gone.App/data/y"), &vec![b'g'; 2_000_000]);
    write(&h.join(".config/oldapp/conf"), &vec![b'o'; 1_100_000]);
    write(&h.join(".local/share/Trash/files/deleted.txt"), &vec![b't'; 50_000]);
    write(&h.join(".ssh/id_rsa"), b"secret");
    let ai = h.join("Applications/Tool.AppImage");
    write(&ai, &vec![9u8; 300_000]);
    std::fs::set_permissions(&ai, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(&root.join("fixture/apt-upgradable.txt"), b"Listing...\ncowsay/noble 1.1-1 amd64 [upgradable from: 1.0-1]\n");
}

fn env_for(root: &Path) -> Env {
    Env::detect(EnvOverrides { root: Some(root.to_path_buf()), ..Default::default() })
}

fn quiet(_: &Progress) {}

#[test]
fn full_fixture_scan() {
    let d = tempfile::tempdir().unwrap();
    build_fixture(d.path());
    let env = env_for(d.path());
    let mut cfg = Config::default();
    cfg.user_cache_min_mb = 1;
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
    for want in ["apt_cache", "snap_old_revisions", "flatpak_unused", "old_kernels", "apt_orphans", "thumbnails", "trash", "user_cache:huge-cache"] {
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
    build_fixture(d.path());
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
