# Decisions

Choices the specification did not fix, or where the implementation differs from
it. Each was the simplest safe option that met the requirement.

## Environment and tooling

- **D-01 Builds run in a Docker image.** The agent sandbox has `no_new_privs`
  (no `sudo`/`pkexec`), the host lacks `libwebkit2gtk-4.1-dev` and its apt
  `cargo` has no clippy/rustfmt. `packaging/docker/Dockerfile.build` (Ubuntu
  24.04 = Pop!_OS 24.04 base) holds Rust stable, Node 22, pnpm, webkit2gtk dev
  headers, lintian, hyperfine and Xvfb. Nothing was installed on the host.
  `make NATIVE=1` builds natively when the tools exist.
- **D-02 MCP is implemented directly** (newline-delimited JSON-RPC 2.0 on stdio)
  instead of `rmcp` 3.16. The surface is small (initialize, tools, resources,
  prompts, ping), it avoids a large async dependency tree in the CLI, and it lets
  one server support both the handshake revisions (2024-11-05 … 2025-11-25) and
  the per-request-metadata revision 2026-07-28 (`server/discover`,
  `resultType`).
- **D-03 Read-only parsing of `/var/lib/dpkg`.** Reading `status`, `info/*.list`
  and `dpkg.log*` directly is ~50× faster than spawning `dpkg-query`. Lintian's
  `uses-dpkg-database-directly` is overridden with this reason. Every change still
  goes through `apt-get` in the root helper.
- **D-04 Library lines:** Tauri 2.13 (3.0 is alpha), axum 0.8, utoipa 5.5 (6.0
  was released days earlier; 5.5 compiles cleanly with axum 0.8 and emits
  OpenAPI 3.1), rusqlite 0.44 bundled, Svelte 5.61, Vite 8, TypeScript 5.9
  (TypeScript 7 is the new native compiler; 5.9 is what svelte-check and the
  Svelte plugin are tested against). All versions were checked with
  `cargo search`/`cargo info`/`npm view` and by compiling, not from memory.
- **D-05 No sub-agents.** The user asked for parallel Sonnet sub-agents mid-way;
  this session had no spawn tool, and the host had 3–4 GB free RAM, so work
  stayed sequential.

## Scanner and data

- **D-06 Scans run in a child process** (`slens refresh --direct`) started by the
  daemon, so scan memory (~80–90 MB) is returned to the system and the daemon
  idles at ~11 MB.
- **D-07 atime heuristic is automatic.** It is used only when the mount of
  `/usr/bin` is not `noatime`. This machine mounts `/` with `noatime`, so here
  last-used comes from the tracker, `recently-used.xbel` and data-folder mtimes.
- **D-08 Tracker details.** When `/proc/<pid>/exe` is not readable it falls back
  to an absolute `argv[0]`; scripts run by interpreters (python, perl, node,
  bash, gjs, …) are matched by their script path; Flatpak apps by the
  `app-flatpak-<id>` cgroup; snaps by `/snap/<name>/`; AppImages by `$APPIMAGE`;
  unpackaged apps by their install directory prefix. Running apps count as used
  at every 30-second flush.
- **D-09 Orphans follow apt exactly:** roots are manual packages, Essential and
  protected ones; Depends, Pre-Depends, Recommends and Suggests are followed (apt
  defaults), all installed alternatives and providers are kept, and versioned
  kernel packages of the running and the two newest kernels are kept (apt's
  `VersionedKernelPackages`). On this machine the result equals
  `apt-get -s autoremove`.
- **D-10 Shared files** listed by several packages count once, for the first
  package in name order; directories never count (they are shared).
- **D-11 `user_data_size`/`cache_size` count only high/medium confidence folders;**
  low-confidence matches are shown with their size but not added.
- **D-12 Flatpak runtime ids** are `flatpak:<id>@<branch>`, and refs of the user
  installation get a `~user` suffix, so ids contain no `/` and stay unique when
  the same ref is installed system-wide and per user.
- **D-13 Unpackaged apps** are found from `.desktop` files whose program no package
  owns, top-level `/opt/*` dirs no package owns, and AppImages / ELF binaries
  ≥ 1 MiB in `~/.local/bin` and `~/Applications`.
- **D-14 Extra reclaimable sources:** big `~/.cache/*` entries (≥ 100 MB),
  developer caches outside `~/.cache` (npm, Cargo, Gradle, pnpm, NuGet, Maven),
  leftover data of removed Flatpaks/snaps/packages (`~/.var/app/<id>` of an
  uninstalled app, `~/.config/<pkg>` of a package `dpkg.log` shows as removed),
  apt orphans, and SpaceLens backups. Unused Flatpak runtimes are one item per
  installation (the user installation needs no root).
- **D-15 Defaults:** `unused_days` 90, `large_threshold_mb` 500, `stale_hours` 6,
  `max_cascade` 15, tracker every 3 s, user-dir refresh every 6 h, update check
  every 12 h, journal vacuum target 200 MB, backup retention 30 days, AI refresh
  rate limit 60 s.

## Plans and safety

- **D-16 Approval** is bound to sha256(kind, title, steps), valid 24 h; plans
  expire after 7 days. Only the GUI (via `gui.key`) and an interactive terminal
  can approve. MCP clients and API tokens can never get the `approve` scope.
- **D-17 The newest installed kernel is protected** in addition to the running
  one, so a bootable fallback always remains.
- **D-18 All root steps of a plan go to the helper in one call** — one password
  prompt (`auth_admin_keep`) per plan.
- **D-19 System Flatpak data:** `flatpak uninstall --system --delete-data` run as
  root would look in root's home, so for system installs the user's
  `~/.var/app/<id>` is removed by a separate user-level step instead.
- **D-20 Unpackaged apps outside `$HOME`** (e.g. `/opt/Postman`) are never deleted
  by SpaceLens; the plan says to remove them with the tool that installed them.
- **D-21 Cleanup strategies:** `safe` = low-risk junk only (caches, apt cache,
  journal, thumbnails, snap revisions, unused runtimes); `balanced` = + orphans,
  old kernels, trash, leftover data, unused apps (keeping their data);
  `aggressive` = + data of unused apps and big apps with unknown last use
  installed more than `unused_days` ago.
- **D-22 Dry runs never call the root helper** (no password prompt): apt changes
  were already simulated when the plan was made.

- **D-32 Full uninstall = the same plan plus `related_items`.** `UninstallRequest`
  gets `full: true` and `select: [item id…]`. The planner lists everything that
  belongs to the app and is not yet in the plan: dependencies only this app
  pulled in (the `apt-get -s purge --auto-remove` result) and the app's data
  dirs from the scan (`~/.config`, `~/.local/share`, `~/.local/state`,
  `~/.cache`, `~/.var/app`, `~/snap`, home dot-dirs). Each is a `RelatedItem`
  (shape in `docs/API.md` → "Full uninstall"). Defaults: dependencies and caches
  ON (regenerable); config, data, state, dot-dirs and flatpak data OFF (user
  data). Low-confidence matches are listed with `selectable: false` (the same
  "never deleted automatically" rule as D-11). Snap data is `selectable: false,
  selected: true`: `snap remove --purge` deletes it anyway. Item ids are stable
  (`it_` + 12 hex of sha256(kind, key)), so a client toggles a checkbox by
  sending the full wanted set again in `select`; the server rebuilds the plan.
  Selection is part of the plan steps, so it is covered by `content_hash`;
  `related_items` is derived output, never trusted by the executor. Selected
  dependencies are purged by name in the same `apt_purge` step as the app (so one
  `apt-get -s` simulates the real final set; unselected packages that apt would
  still remove show up in `cascade`). Selected data goes in one user-level
  `delete_paths` step (`backup_paths` when `purge_data` is `backup`), so there is
  still ONE pkexec prompt for all root steps. Flatpak `--delete-data` is not used
  in full mode; data is a normal item.
- **D-33 `open_folder` asks the file manager over D-Bus first.** Order:
  `org.freedesktop.FileManager1.ShowFolders` (then `ShowItems` for a file) via
  `gdbus`; else the default handler of `inode/directory` from `xdg-mime`, unless
  it is Baobab (Disk Usage Analyzer) or another disk analyser, in which case a
  known file manager is tried (`nautilus`, `nemo`, `dolphin`, `thunar`, `pcmanfm`,
  `caja`). `xdg-open` is no longer used. The D-Bus session address is taken from
  `DBUS_SESSION_BUS_ADDRESS` or derived as `unix:path=$XDG_RUNTIME_DIR/bus`, so it
  works from the systemd user daemon. *Superseded by D-40.*
- **D-40 Open folder runs in the caller's session and walks the XDG handlers itself**
  (supersedes D-33). The GUI dispatches `POST /v1/apps/{id}/open` to its in-process
  router, never the daemon socket: the daemon has the systemd user environment, which
  can be stale or another session's (here it said `ubuntu:GNOME` on a COSMIC host, and
  GIO's GNOME list chose Baobab). CLI and MCP already run it in-process. Order:
  1. `org.freedesktop.FileManager1` `ShowItems`/`ShowFolders`, only when the name has an
     owner or is activatable (`NameHasOwner`, `ListActivatableNames`), so desktops
     without one skip the call timeout.
  2. Every `inode/directory` handler in XDG MIME Applications order:
     `$XDG_CURRENT_DESKTOP-mimeapps.list` then `mimeapps.list` in config home, config
     dirs, data home and data dirs (`[Default Applications]` first, then `[Added
     Associations]`), then `mimeinfo.cache` of each `applications` dir (or the entries'
     own `MimeType=` when a dir has no cache), minus `[Removed Associations]`. Skipped:
     disk analysers (by id or `Exec`), `Hidden=true`, `Terminal=true`, non-`Application`
     entries, a missing `TryExec` or program.
  3. Known binaries: `cosmic-files`, `nautilus`, `nemo`, `caja`, `thunar`, `dolphin`,
     `pcmanfm`, `pcmanfm-qt`, `io.elementary.files`, `peony`, `dde-file-manager`,
     `spacefm`, `konqueror`.
  `xdg-open`, `gio open` and `xdg-mime` are never called: they cannot skip analysers and
  `xdg-utils` is only a Recommends. The child gets its own process group and is reaped by
  a thread. When `/proc/self/cgroup` ends in a `.service` (the daemon), it starts through
  `systemd-run --user --scope --collect`, so the unit's `MemoryMax` does not count it and
  a daemon restart does not kill it; a direct spawn is the fallback if `systemd-run`
  fails within 300 ms. Tests: unit fixture with a fake `XDG_DATA_DIRS` (analyser first,
  CosmicFiles second, no `xdg-mime`) and `tests/open-folder-e2e.sh` case 1b.

## Packaging

- **D-23 Purge keeps per-user data** (Debian policy forbids maintainer scripts
  touching home directories). `postrm purge` removes `/etc/slens` and the helper
  log and prints how to delete user data; `slens reset --yes` does it per user.
- **D-24 `/etc/slens/protected.list`** is a conffile read only by the root helper,
  so local protection rules cannot be weakened by a user-writable file.
- **D-25 `make test`** runs lint, all Rust tests and the GUI unit tests and type
  check. The destructive tests (real apt purge, GUI click in Xvfb, .deb install)
  are separate targets that only run in throwaway containers.
- **D-26 AppImage of the GUI** (optional in the spec) was not built.

## GUI

- **D-27 The GUI talks to the daemon socket, or runs the same axum router
  in-process** when no daemon is running, so it always opens from the cache.
- **D-28 Glass without live blur on large surfaces.** The wallpaper is
  pre-blurred in Rust and painted as the background; live `backdrop-filter` is
  kept for overlays (drawer, dialogs, toasts). Blurred inset shadows were removed
  from panels and the Apps table is a flat glass surface: measured scroll p50
  went from 44–58 ms to 16–25 ms per frame.
- **D-29 `WEBKIT_DISABLE_DMABUF_RENDERER=1` by default** in `spacelens-gui`
  (overridable): on this machine it cut first paint from 1.82 s to ~1.0 s.
- **D-30 Screenshots were rendered in Xvfb** inside the build container from a
  copy of the real cache (the host session was locked). The approval click in
  `tests/gui-e2e.sh` is a real XTest click on the Approve button.
- **D-31 Test hooks** (`SPACELENS_ROUTE`, `SPACELENS_READY_FILE`, `SPACELENS_BENCH`,
  `SPACELENS_IMPORT_THEME`, `SPACELENS_FLAGS`, `slens dev-fixture`) exist for
  benchmarks, screenshots and end-to-end tests; none of them can approve or run
  a plan.

- **D-34 Background mode reuses `wallpaper_background`.** The two modes
  (Wallpaper, Theme) are the existing boolean in settings, shown as a radio pair.
  No schema change in `crates/`. The switch is live: App.svelte already loads or
  drops the wallpaper when the setting changes.
- **D-35 Apps type filter** maps the model to eight types: `runtime` and `base`
  come from `kind`; `kernel`, `library`, `service`, `cli` from the static tags (in
  that order); `kind == app` is `app`; anything else is `package`. Sort keys:
  total, files, data (user data + cache), name, last used, installed, source;
  one primary and one optional secondary key, each asc/desc. Unknown dates sort
  last in both directions; the final tiebreak is the name. Done in the GUI
  (`src/lib/appsort.ts`) because all apps are already loaded for filtering.
  *The two-dropdown sort UI is superseded by D-41.*
- **D-41 Apps sort = clickable headers that stack** (supersedes the sort UI of D-35;
  keys, unknown-date order and the name tiebreak stay). Clicking a header that is
  not sorted on appends it as the next level with its default direction (sizes and
  dates descending, name and source ascending); clicking a sorted header flips its
  direction in place. With no levels chosen the order is Total ↓ (shown as a chip
  marked "default"), and the first click replaces that default, so the first column
  clicked is the primary key; clicking Total first flips it. A chip row
  ("1 Name ↑ · 2 Files ↓ ×") removes one level, "Clear sort" removes all. A new
  Total column makes `total` a header; `source` has no column and is offered with
  the other unsorted keys in an "Add sort level" menu. Only the primary header has
  `aria-sort` ascending/descending, the others `none` (ARIA allows one sorted
  header); rows stay a virtual list, so only the header row has table roles. The
  levels are saved in the settings as `apps_sort = ["name:asc", "size:desc"]`
  (at most 8, each `key:asc|desc`, validated in `Config::validate`; empty =
  default) via `PUT /v1/settings`, 600 ms after the last click, so each saved
  change is one `settings` audit entry. Unknown keys in the file are dropped by the
  GUI.
- **D-36 API prompt is generated, not written.** `src/lib/aiprompt.ts` cuts the
  connect table, rules, workflow block, tool table and error table out of
  `docs/AI_GUIDE.md` (imported with `?raw` at build time) and adds the REST URL and
  a `<TOKEN>` placeholder. A test checks that every tool in the guide appears in
  the prompt. The prompt never contains a real token. Export writes
  `~/Downloads/spacelens-api-prompt.md` (Tauri command `export_prompt`, 256 KiB cap).
- **D-37 Custom title bar.** `decorations: false`, a Svelte title bar, minimize/maximize/close
  buttons, and 8 invisible edge handles that call `startResizeDragging` so resizing works without
  the GTK frame. Dragging starts on the first mouse move (`startDragging`), double click calls
  `toggleMaximize`. Tauri's `data-tauri-drag-region` was tried first and dropped: it starts the
  window manager's move grab on mouse down, which swallowed the second press, so double-click
  maximize never fired (measured with openbox and metacity in `tests/titlebar-e2e.sh`).
  Colors come from theme tokens. Capabilities: minimize, toggle-maximize, is-maximized, close,
  start-dragging, start-resize-dragging.
- **D-38 Full uninstall UI** follows D-32: the Uninstall button creates a plan
  with `full: true`; each checkbox sends the whole `select` list again and the
  drawer shows the new plan. User data is off by default because the server
  defaults it off. One Approve and one Run, as for any plan.
- **D-39 Related-item text is English in the CLI, MCP and API.** The CLI has no
  i18n mechanism, so `slens uninstall --full` prints kinds, notes and labels in
  English. The GUI does not show the server `note`: it maps the three cases
  (snap data, low confidence, protected) and the kinds to `en`/`vi` keys
  (`uninstall.note.*`, `uninstall.kind.*`).

## Dev projects

- **D-45 A dev folder is found by name AND marker.** A folder is an artifact
  only when its name is on the allow-list for a marker file in its parent
  (`node_modules`, `.next`, `.nuxt`, `.angular`, `.svelte-kit`, `.turbo`,
  `.parcel-cache` next to `package.json`; `target` next to `Cargo.toml` or
  `pom.xml`; `build`/`.gradle` next to `build.gradle*`/`settings.gradle*`;
  `build`/`.dart_tool` next to `pubspec.yaml`; `.venv`/`venv` with `pyvenv.cfg`
  inside, `.tox`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache` next to
  `pyproject.toml`/`requirements*.txt`/`setup.py`/`setup.cfg`/`Pipfile`; `obj`
  next to `*.csproj`/`*.fsproj`/`*.vbproj`). `__pycache__` anywhere inside a
  Python project is one aggregated artifact per project. The project type comes
  from the same markers (`spring-boot` from the pom/gradle text, `android` from
  `com.android`, `flutter` vs `dart` from `pubspec.yaml`). Go `vendor` (with
  `go.mod`) is never listed: it is committed source.
- **D-46 Generic names are medium confidence and need git proof.** `build`,
  `dist` (Node), `build`/`cmake-build-*` (CMake), `bin` (only with a .NET
  project file, not a `.sln` alone) and `vendor` (PHP, not with `go.mod`) are
  `medium`. A `node_modules` with no lockfile next to it and no package-manager
  state inside (`.package-lock.json`, `.modules.yaml`, `.yarn-integrity`,
  `.yarn-state.yml`) is also `medium`: it may be a copied or vendored tree.
  `CACHEDIR.TAG` inside makes a generic folder `high`. A medium folder is
  deletable only inside a git repository AND when `git check-ignore` says it
  is ignored; otherwise it is listed with `blocked: no_git` or `not_ignored`.
  Medium folders are never selected by default.
- **D-47 Tracked = source.** Any folder in which `git ls-files` finds a file is
  `blocked: tracked`, whatever its name. git runs with `GIT_OPTIONAL_LOCKS=0`,
  `core.fsmonitor=false` and the caller's `GIT_DIR`/`GIT_WORK_TREE` removed;
  one call per repository per scan. A git error blocks the folders of that repo
  (`git_error`), it never unblocks them.
- **D-48 The walker is pruned and read-only.** `read_dir` plus dirent file
  types (no `stat` per file); symlinks are never followed; hidden folders,
  `~/snap`, `node_modules`, `__pycache__`, `site-packages`, `dev_exclude`
  entries and other filesystems are not entered; a folder with `pyvenv.cfg`,
  `CACHEDIR.TAG` or a packaged-app file (`chrome-sandbox`, `resources.pak`,
  `icudtl.dat`, `app.asar`, `node_modules.asar`, `product-info.json`) is not
  entered, so an Electron app or JetBrains IDE unpacked in `~/Downloads` is not
  a project. A found artifact is sized with `util::du` and not walked further.
  A mount point counts as another filesystem only when its `st_dev` differs from
  its root's: on this host `~/Documents` is a bind mount of the same disk and
  must be walked. Defaults: `dev_roots = ["~"]`, `dev_max_depth = 6`,
  `dev_exclude = []`; roots outside `$HOME` are ignored (listed in
  `skipped_roots`). `$HOME` itself is never a project.
- **D-49 Scan in the scan child, cache first.** `Scope::Dev` runs in the same
  `slens refresh --direct` child as the other scopes (`all` includes it), so
  its memory is returned when it ends. Results go to `dev_projects` and
  `dev_artifacts` (schema v2; v1 databases migrate in place). The daemon
  rescans every `dev_refresh_hours` (24, 0 = only on request), with no inotify.
  The cache is `stale` after that time or when `dev_roots`, `dev_exclude` or
  `dev_max_depth` changed since the scan (hash in `meta.dev_cfg`).
- **D-50 Active projects are not selected.** At read time a project is
  `recent` when the newest mtime of the folder, its top-level entries (artifacts
  excluded), `.git/index` and its artifacts is less than 24 h old, and `in_use`
  when a process of this user has its cwd inside (`/proc/*/cwd`). `active` =
  either. Nothing of an active project is `default_selected`, and a folder with
  a process cwd or executable inside is `blocked: in_use`.
- **D-51 Own step, own guard: `delete_dev_artifacts`.** Dev deletions are a new
  plan kind `dev_clean` with steps `delete_dev_artifacts` (user level, never
  root). `executor::check_user_path` is not used and not loosened: it refuses
  `~/Documents`, where the owner's projects are. The step is a plan like any
  other (content hash, human-only approval, 24 h approval TTL).
- **D-52 Everything is checked again at execution.** For every folder, right
  before `remove_dir_all`: absolute, normalized, UTF-8 path; not a symlink and
  no symlink on the way (`canonicalize` equals the path); inside `$HOME`, inside
  a configured dev root, no hidden folder between `$HOME` and it, not excluded;
  directly inside the project (`__pycache__`: anywhere inside, only `.pyc`/`.pyo`
  files); the allow-list rule for the project's current markers; the git checks
  of D-46/D-47; no mount point inside; no process inside; every folder inside
  owned by this user and on the same filesystem. A failing folder is skipped and
  reported, the others in the step still run. Folders inside without owner
  write permission get `u+rwx` first (Go module caches, read-only npm packages).
- **D-53 Root-owned artifacts are reported, never deleted.** A folder owned by
  another uid (typically a Docker build as root) is `blocked: owner` at scan
  time and refused at plan time; there is no pkexec path for it.
- **D-54 Dev data is not added to Overview or reclaimable.** Global caches
  (`~/.npm`, `~/.cargo`, `~/.m2`, Gradle, pnpm) stay `dev_cache` items in
  Cleanup; the dev walker never enters hidden folders, so nothing is counted
  twice. Folder text from the scan is English in CLI/MCP/API (`reason`, `regen`);
  the GUI translates kinds and blocked reasons, not `reason`.

## Memory

- **D-55 The RAM view is stateless.** `ram::sample()` behind `GET /v1/ram`
  reads `/proc/meminfo`, `/proc/pressure/memory` and one `/proc/<pid>/stat` per
  process on each call. Nothing is stored (no schema change) and nothing samples
  in the background: with no caller, no RAM code runs. The response is never
  stale (`meta.age_seconds` 0).
- **D-56 Used memory is `MemTotal - MemAvailable`**, never a sum of RSS. Per
  process and per group, `rss_bytes` is `/proc/<pid>/stat` field 24 × page size
  and labelled approximate (shared pages count in every process). `smaps` /
  PSS are never read in the poll loop. Pressure comes from PSI `some avg10`:
  `none` < 0.5 %, `low` < 5 %, `medium` < 20 %, else `high`.
- **D-57 New pids only.** `exe`, `cgroup`, `/proc/<pid>/status` (real uid) and
  the app mapping are read once per `(pid, starttime)` and kept in an
  in-process cache, with the protection decision. Kernel threads (half of all
  pids here) are re-read only every 30 s. The resolver of the last-used tracker
  moved to `slens_core::ram::resolve` and is shared (tracker behaviour
  unchanged).
- **D-58 Grouping.** A process belongs to the app of its user app scope's
  oldest process (`app-*.scope`, so helpers of Chrome or Firefox join the app),
  else to its own app (`exe_index`, as the tracker), else to its systemd unit
  with the instance suffix dropped (`app-gnome-firefox-1234.scope` and
  `kirocrew-rt-<16 hex>.scope` → one group; only all-digit or ≥ 8-hex
  suffixes count), else to its process name. Lists return the top `limit`
  (default 100, max 500) by memory and sum the rest in `*_other`.
- **D-59 Units come from the cgroup tree**, not `systemctl`: `system.slice`
  (2 levels), the caller's `session-*.scope` and `user@<uid>.service` (4
  levels), with `memory.current` (includes page cache, said in a note). Other
  users' managers are not listed. `systemctl` runs only when a plan executes.
- **D-60 Stopping is a plan (`kind: stop`).** `POST /v1/ram/stop` (MCP
  `create_stop_plan`, `slens ram stop`) creates it; a human approves as for any
  plan; `execute_plan` runs it. Stop plans expire 5 minutes after creation
  (pids go stale). Process targets are `pid:starttime:exe`; at execution the
  process is looked up again: gone or a new start time → skipped and never
  signalled, a different exe → refused. Signals go through a pidfd opened and
  re-checked just before `pidfd_send_signal`. Execution does not trigger a disk
  rescan.
- **D-61 SIGTERM first, SIGKILL only as a second plan.** A stop sends SIGTERM
  and waits up to 5 s; processes still running fail the step with their names.
  `force: true` makes a new plan with a `kill_processes` (or
  `kill_user_units`) step, shown in the GUI as "Force stop" only after a stop
  failed. Groups whose processes all live in their own user units stop with
  `systemctl --user stop <unit>`; Flatpak apps with `flatpak kill <id>`; other
  groups by signal. Force is not offered for system services.
- **D-62 System services need root through a narrow `HelperOp::SystemdStop`.**
  Units must match `^[A-Za-z0-9][A-Za-z0-9@._:-]*\.service$` and are checked
  against `PROTECTED_UNITS` in `protected.rs` plus `/etc/slens/protected.list`
  inside the helper, which runs `/usr/bin/systemctl stop --no-ask-password --`
  only. The executor re-checks the unit against the live cgroup tree first. All
  root steps of a plan still share one pkexec prompt (D-18).
- **D-63 What can never be stopped** (refused at plan time and at execution):
  PID 1, kernel threads, processes of other users, SpaceLens itself and every
  ancestor of it and of any protected process (so the terminal of a Kiro CLI or
  the GUI's parents are safe), the session leader, `systemd --user`, the display
  server and compositor, session managers, dbus, pipewire/wireplumber/pulse,
  portals, polkit agents, keyrings, ssh/gpg agents, sshd, getty/login, the Kiro
  gateway (`kirocrew*`, `kiro-cli*`, anything in a `kirocrew*` cgroup or under
  `~/.kiro`), and processes in protected units (`systemd-*`, `dbus*`, `polkit*`,
  `gdm*`, display managers, `NetworkManager*`, `user@*`, `session-*.scope`,
  `getty@*`, `ssh*`, `udisks2`, `upower`, `accounts-daemon`, `slens*`, portal,
  audio and GNOME shell/settings units). A process that only sits in a
  protected unit's cgroup (a helper an app forked before moving to its own
  scope) does not protect its parent. A process whose `exe` cannot be read is
  not stoppable by signal (its identity cannot be checked).
- **D-64 GUI polling and suggestions.** The RAM tab polls only while it is
  mounted and `document.visibilityState` is `visible`: totals every second,
  the list every two seconds, one request in flight at most. A poll whose
  visible text is unchanged is dropped before it reaches Svelte state, meters
  move in whole percent and CPU is shown in whole percent, because each DOM
  change costs a full software-composited frame (`docs/BENCHMARKS.md` → RAM
  view). The only "optimize" hint is real: a stoppable group with ≥ 300 MiB RSS
  and no CPU use for ≥ 10 minutes of observation, offered as a normal stop plan.
  There is no "RAM cleaner" and no cache dropping.

## Extra commands beyond the spec

`slens dirs`, `hide`, `token create|list|revoke`, `trash list|restore|purge`,
`audit`, `reset`, `setup`, and hidden `completions`, `manpage`, `dev-fixture`.
