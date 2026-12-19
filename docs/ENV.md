# Build and test environment

Recorded on 2026-12-19 on the development machine (the target machine).

## Host (raw command output)

```text
$ lsb_release -a
Distributor ID:	Pop
Description:	Pop!_OS 24.04 LTS
Release:	24.04
Codename:	noble

$ uname -r
7.2.15-76070215-generic

$ echo $XDG_SESSION_TYPE $XDG_CURRENT_DESKTOP
x11 ubuntu:GNOME

$ df -h /
Filesystem      Size  Used Avail Use% Mounted on
/dev/nvme0n1p5  138G  117G   15G  90% /

$ rustc --version; cargo --version
rustc 1.95.0 (59807616e 2026-04-14)
cargo 1.95.0 (f2d3ce0bd 2026-03-21)

$ node --version; pnpm --version
v22.22.2
12.5.1

$ apt policy libwebkit2gtk-4.1-0
libwebkit2gtk-4.1-0:
  Installed: 2.52.6-0ubuntu0.24.04.1
  Candidate: 2.52.6-0ubuntu0.24.04.2
  Version table:
     2.52.6-0ubuntu0.24.04.2 500
        500 http://apt.pop-os.org/ubuntu noble-updates/main amd64 Packages

$ which flatpak snap docker pkexec
/usr/bin/flatpak
/usr/bin/snap
/usr/bin/docker
/usr/bin/pkexec

$ dpkg -l | wc -l
2443
```

Other facts that shaped decisions:

- 16 CPU threads, 15 GiB RAM, about 4 GiB free while other workloads run.
- `/` is ext4 mounted with `noatime`: file access times never change, so the
  atime "last used" heuristic is automatically disabled on this machine (see
  `docs/DECISIONS.md`, D-07). The process tracker is the main signal.
- The agent sandbox runs with `no_new_privs`: `sudo` and `pkexec` cannot be used
  by the build agent. Docker works.
- The host has the runtime `libwebkit2gtk-4.1-0` 2.52.6 but **not** the `-dev`
  headers, and host `cargo` (1.95, from apt) has no `clippy`/`rustfmt`.

## Build container

Because of the two points above, every build, lint, test and packaging step runs
in a Docker image built from `packaging/docker/Dockerfile.build`
(Ubuntu 24.04 = same base as Pop!_OS 24.04, so binaries run on the host).
`scripts/dev.sh <cmd>` runs a command in it with the repo mounted at `/work` and
the current uid, so build outputs belong to the user.

```text
rustc 1.100.1 (20ddd0171 2026-11-25)
cargo 1.100.1 (3acc79c0c 2026-11-05)
clippy 0.1.100 (20ddd01716 2026-11-25)
v22.22.2
12.5.1
hyperfine 1.18.0-2build1
libwebkit2gtk-4.1-dev 2.52.6-0ubuntu0.24.04.2
lintian 2.117.0ubuntu1.6
```

Nothing was installed on the host. To build natively instead, install
`libwebkit2gtk-4.1-dev librsvg2-dev libayatana-appindicator3-dev lintian hyperfine`
and rustup (stable + clippy + rustfmt), then run `make NATIVE=1 ...`.
