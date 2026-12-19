# Architecture

```
            ┌──────────────── user session ─────────────────────────────────────────┐
            │                                                                        │
 AI agent ──┤ slens mcp (stdio) ─┐                                                   │
 (Claude,   │                    │                                                   │
  Cursor)   │ slens <cmd> ───────┼──► service.rs ──► store.rs (SQLite WAL, read-only)│
            │                    │        │   ▲                                      │
 GUI ───────┤ spacelens-gui ─────┤        │   │ ~/.local/share/slens/slens.db        │
 (Tauri)    │  Rust side: socket │        │   │ snapshot.md / snapshot.json          │
            │  or in-process     │        ▼   │                                      │
            │  router            │   planner / executor ──► pkexec ──► slens-helper  │──► apt-get / flatpak /
            │                    │                                     (root,        │    snap / journalctl
            │ slens daemon ──────┘  REST (axum) on $XDG_RUNTIME_DIR/slens.sock       │
            │  ├ inotify (dpkg, apt, flatpak, snap, desktop dirs) → debounce 2 s     │
            │  ├ scan manager → child `slens refresh --direct` (incremental)         │
            │  ├ tracker (/proc every 3 s, new pids only) → usage table every 30 s   │
            │  └ periodic: dirs every 6 h, updates every 12 h, backup retention      │
            └────────────────────────────────────────────────────────────────────────┘
```

## Components

| Part | Job |
|---|---|
| `slens-core` | Scanners, store, tagger, planner, executor, snapshot, service (API), REST router |
| `slens` (CLI) | Commands, `daemon`, `mcp`, `serve`; works without the daemon (reads the DB directly, scans in-process when needed) |
| `slens-helper` | The only root code. Reads one JSON request; whitelisted ops only |
| `spacelens-gui` | Tauri 2 + Svelte 5. The webview calls one `api` command; Rust forwards to the socket or dispatches the same axum router in-process. No network ports |

## Scanning

Two phases plus optional scopes, all incremental:

1. **Metadata (phase 1, ~0.2 s warm / 0.9 s cold):** `/var/lib/dpkg/status`,
   `extended_states`, all `info/*.list` files (parallel), `dpkg.log*` incl. `.gz`,
   Flatpak installation dirs (system + user, `metadata` + metainfo XML), snaps
   (`/snap/*/current/meta/snap.yaml`, `/var/lib/snapd/snaps/*.snap`), `.desktop`
   files, dock favourites. Builds every app record, static tags, orphans and
   protection; written to the DB at once so readers see a list immediately.
2. **Sizes (phase 2):** `lstat` of every file of every *changed* package
   (fingerprint = version + `.list` mtime/size), deduplicated by `(dev, inode)`,
   directories excluded; `du` (parallel, one filesystem, no symlinks, hardlinks
   once) for Flatpak/Snap/manual apps. Executable paths go to `exe_index` for the
   tracker. Checkpoints are written every 1.5 s.
3. **Dirs scope:** candidate dirs (`~/.config/*`, `~/.cache/*`, `~/.local/share/*`,
   `~/.local/state/*`, `~/.var/app/*`, `~/snap/*`, home dot-dirs) are measured in
   parallel and attributed to apps with a confidence: high (Flatpak/Snap per-app
   dirs, exact package name, known aliases such as `.mozilla`), medium (desktop
   id, `StartupWMClass`, executable or display name), low (prefix match). Then
   last-used heuristics and the reclaimable scan run.
4. **Updates scope:** `apt list --upgradable` (LC_ALL=C), `flatpak remote-ls
   --updates` (system + user), `snap refresh --list`, each with a timeout.
5. **Dev scope (`dev.rs`, also in `all`):** a pruned `read_dir` walk of the
   dev roots finds dependency/build folders by allow-listed name + marker file
   in the parent, sizes them with `du`, checks git (`ls-files`, `check-ignore`)
   and writes `dev_projects` / `dev_artifacts` (schema v2). Deletion is a
   `dev_clean` plan whose `delete_dev_artifacts` steps re-check every rule
   (D-45..D-54).

The global fingerprint (mtimes of the package databases and desktop dirs) makes
every response say `stale` when packages changed since the last scan.

## Data model

SQLite tables: `apps` (JSON per app + fingerprint + total bytes), `user_tags`,
`usage` (tracker), `exe_index`, `reclaimable`, `updates`, `user_dirs`, `plans`,
`meta`. Readers open the DB read-only; WAL lets the daemon write at the same time.
At read time `tagger::finalize` merges tracker usage, user tags and the dynamic
tags `large` / `unused`, so config changes apply without a rescan.

## Plans

`planner.rs` turns a request into steps (`apt_purge`, `apt_autoremove`,
`flatpak_uninstall`, `snap_remove`, `clean_user_cache`, `delete_paths`,
`backup_paths`, …). apt steps are simulated with `apt-get -s purge` and
`--auto-remove`; every package in the result is checked against the protected
list. The plan's `content_hash` (sha256 of kind + title + steps) is what an
approval binds to. `executor.rs` re-checks approval and protection, measures the
plan's own files before and after, batches all root steps into **one** helper
call (one password prompt), runs user steps in-process, and stores
`freed_bytes_measured` and `freed_bytes_df`.

## RAM view

`slens_core::ram` is live and stateless (D-55..D-64): each `GET /v1/ram` reads
`/proc/meminfo`, PSI and one `stat` per process, with `exe`/`cgroup`/app
mapping cached per `(pid, starttime)` (resolver shared with the tracker), and
units from the cgroup tree. Stop plans (`kind: stop`) go through the same
approve/execute flow; user steps run in-process (`systemctl --user`, `flatpak
kill`, pidfd signals), system services through `HelperOp::SystemdStop`.

## Freshness for AI clients

Every response carries `meta.as_of`, `age_seconds`, `stale` and the reasons.
The snapshot is rewritten after every scan. `refresh` is the only rescan path
and is rate limited for AI clients (default 60 s).

## Extension points (not in v1)

- fanotify (`FAN_OPEN_EXEC`) or eBPF exec tracing for exact last-used data
  without polling; both need privileges, so they would live in a separate
  system service.
- AppImage packaging of the GUI.
- More reclaimable sources (Docker images, language toolchains).
