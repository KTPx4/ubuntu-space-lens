//! Fake system root used by tests (`--root` fixtures). Never touches the real system.

use std::os::unix::fs::PermissionsExt;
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

fn write(p: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, data)
}

/// Build a complete fixture tree (dpkg, flatpak, snap, desktop files, home dirs).
pub fn build_fixture(root: &Path) -> std::io::Result<()> {
    let pkgs = [
        Pkg {
            name: "coreutils",
            section: "utils",
            priority: "required",
            essential: true,
            depends: "",
            files: &[("/usr/bin/ls", 40_000)],
            auto: false,
        },
        Pkg {
            name: "pop-desktop",
            section: "metapackages",
            priority: "optional",
            essential: false,
            depends: "gnome-shell, network-manager",
            files: &[],
            auto: false,
        },
        Pkg {
            name: "gnome-shell",
            section: "gnome",
            priority: "optional",
            essential: false,
            depends: "libfoo1",
            files: &[("/usr/bin/gnome-shell", 120_000)],
            auto: true,
        },
        Pkg {
            name: "network-manager",
            section: "net",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/usr/sbin/NetworkManager", 80_000), ("/usr/lib/systemd/system/NetworkManager.service", 900)],
            auto: true,
        },
        Pkg {
            name: "libfoo1",
            section: "libs",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/usr/lib/x86_64-linux-gnu/libfoo.so.1", 300_000)],
            auto: true,
        },
        Pkg {
            name: "cowsay",
            section: "games",
            priority: "optional",
            essential: false,
            depends: "libcow1",
            files: &[("/usr/games/cowsay", 20_000), ("/usr/share/cowsay/cows/default.cow", 2_000)],
            auto: false,
        },
        Pkg {
            name: "libcow1",
            section: "libs",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/usr/lib/x86_64-linux-gnu/libcow.so.1", 50_000)],
            auto: true,
        },
        Pkg {
            name: "oldlib0",
            section: "libs",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/usr/lib/x86_64-linux-gnu/libold.so.0", 700_000)],
            auto: true,
        },
        Pkg {
            name: "bigeditor",
            section: "editors",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/usr/bin/bigeditor", 2_000_000), ("/usr/share/applications/bigeditor.desktop", 200)],
            auto: false,
        },
        Pkg {
            name: "devtool-dev",
            section: "libdevel",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/usr/include/devtool.h", 10_000)],
            auto: false,
        },
        Pkg {
            name: "linux-image-6.8.0-31-generic",
            section: "kernel",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/boot/vmlinuz-6.8.0-31-generic", 1_000_000)],
            auto: true,
        },
        Pkg {
            name: "linux-image-6.5.0-10-generic",
            section: "kernel",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/boot/vmlinuz-6.5.0-10-generic", 1_000_000)],
            auto: true,
        },
        Pkg {
            name: "linux-image-6.2.0-1-generic",
            section: "kernel",
            priority: "optional",
            essential: false,
            depends: "",
            files: &[("/boot/vmlinuz-6.2.0-1-generic", 1_000_000)],
            auto: true,
        },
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
            write(&path, &vec![7u8; *n])?;
            if f.contains("/bin/") || f.contains("/sbin/") || f.contains("/games/") {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            }
            list.push_str(f);
            list.push('\n');
        }
        write(&root.join(format!("var/lib/dpkg/info/{}.list", p.name)), list.as_bytes())?;
    }
    // Hardlink inside one package: counted once.
    std::fs::hard_link(root.join("usr/games/cowsay"), root.join("usr/games/cowthink"))?;
    let mut cl = std::fs::read_to_string(root.join("var/lib/dpkg/info/cowsay.list"))?;
    cl.push_str("/usr/games/cowthink\n");
    write(&root.join("var/lib/dpkg/info/cowsay.list"), cl.as_bytes())?;
    // A removed package with leftover config.
    status.push_str("Package: oldapp\nStatus: deinstall ok config-files\nArchitecture: amd64\nVersion: 1\nDescription: old\n\n");
    write(&root.join("var/lib/dpkg/status"), status.as_bytes())?;
    write(&root.join("var/lib/dpkg/arch"), b"amd64\n")?;
    write(&root.join("var/lib/apt/extended_states"), ext.as_bytes())?;
    write(
        &root.join("var/log/dpkg.log"),
        b"2026-01-02 10:00:00 install cowsay:amd64 <none> 1.0-1\n2026-01-03 10:00:00 remove oldapp:amd64 1 <none>\n",
    )?;
    {
        use std::io::Write;
        let f = std::fs::File::create(root.join("var/log/dpkg.log.2.gz"))?;
        let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        gz.write_all(b"2025-06-01 09:00:00 install bigeditor:amd64 <none> 1.0-1\n")?;
        gz.finish()?;
    }
    write(&root.join("etc/os-release"), b"PRETTY_NAME=\"Fixture OS 1.0\"\n")?;
    write(
        &root.join("usr/share/applications/bigeditor.desktop"),
        b"[Desktop Entry]\nType=Application\nName=Big Editor\nExec=/usr/bin/bigeditor %F\nStartupWMClass=BigEditor\n",
    )?;
    // apt cache
    write(&root.join("var/cache/apt/archives/foo_1.0_amd64.deb"), &vec![1u8; 300_000])?;
    write(&root.join("var/log/journal/abc/system.journal"), &vec![1u8; 100_000])?;
    // Flatpak app + used runtime + unused runtime.
    let fp = root.join("var/lib/flatpak");
    let app = fp.join("app/org.example.Paint/x86_64/stable/abc123");
    write(&app.join("metadata"), b"[Application]\nname=org.example.Paint\nruntime=org.gnome.Platform/x86_64/46\ncommand=paint\n")?;
    write(&app.join("files/bin/paint"), &vec![3u8; 500_000])?;
    write(
        &app.join("files/share/metainfo/org.example.Paint.metainfo.xml"),
        b"<component><name>Paint</name><summary>Draw things</summary><releases><release version=\"2.1\"/></releases></component>",
    )?;
    write(
        &app.join("export/share/applications/org.example.Paint.desktop"),
        b"[Desktop Entry]\nType=Application\nName=Paint\nExec=flatpak run org.example.Paint\n",
    )?;
    std::os::unix::fs::symlink("abc123", fp.join("app/org.example.Paint/x86_64/stable/active"))?;
    std::os::unix::fs::symlink("x86_64/stable", fp.join("app/org.example.Paint/current"))?;
    for (id, br, n) in [("org.gnome.Platform", "46", 900_000), ("org.gnome.Platform", "45", 800_000)] {
        let d = fp.join(format!("runtime/{id}/x86_64/{br}/def"));
        write(&d.join("metadata"), format!("[Runtime]\nname={id}\n").as_bytes())?;
        write(&d.join("files/lib/x.so"), &vec![4u8; n])?;
        std::os::unix::fs::symlink("def", fp.join(format!("runtime/{id}/x86_64/{br}/active")))?;
    }
    write(
        &fp.join("exports/share/applications/org.example.Paint.desktop"),
        b"[Desktop Entry]\nType=Application\nName=Paint\nExec=flatpak run org.example.Paint\nX-Flatpak=org.example.Paint\n",
    )?;
    // Snap with a disabled revision.
    write(&root.join("var/lib/snapd/snaps/hello_10.snap"), &vec![5u8; 200_000])?;
    write(&root.join("var/lib/snapd/snaps/hello_11.snap"), &vec![5u8; 210_000])?;
    write(&root.join("snap/hello/11/meta/snap.yaml"), b"name: hello\nversion: 2.10\nsummary: Hello world\ntype: app\n")?;
    std::os::unix::fs::symlink("11", root.join("snap/hello/current"))?;
    // Home: user data, caches, leftovers, trash, AppImage.
    let h = root.join("home/user");
    write(&h.join(".config/bigeditor/settings.json"), &vec![b'x'; 40_000])?;
    write(&h.join(".cache/bigeditor/cache.bin"), &vec![b'x'; 150_000_000 / 1000])?;
    write(&h.join(".cache/huge-cache/blob"), &vec![b'z'; 1_200_000])?;
    write(&h.join(".cache/thumbnails/normal/a.png"), &vec![b'p'; 30_000])?;
    write(&h.join(".var/app/org.example.Paint/config/x"), &vec![b'c'; 20_000])?;
    write(&h.join(".var/app/org.gone.App/data/y"), &vec![b'g'; 2_000_000])?;
    write(&h.join(".config/oldapp/conf"), &vec![b'o'; 1_100_000])?;
    write(&h.join(".local/share/Trash/files/deleted.txt"), &vec![b't'; 50_000])?;
    write(&h.join(".ssh/id_rsa"), b"secret")?;
    let ai = h.join("Applications/Tool.AppImage");
    write(&ai, &vec![9u8; 300_000])?;
    std::fs::set_permissions(&ai, std::fs::Permissions::from_mode(0o755))?;
    write(&root.join("fixture/apt-upgradable.txt"), b"Listing...\ncowsay/noble 1.1-1 amd64 [upgradable from: 1.0-1]\n")?;
    Ok(())
}
