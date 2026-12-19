# SpaceLens

See which apps fill your disk, how long since you last used them, and remove
them completely and safely. Built for Pop!_OS / Ubuntu 24.04 (GNOME on X11),
with a cache-first API so AI agents can answer disk questions in milliseconds
without being able to change anything on their own.

![SpaceLens overview, Wallpaper background mode](docs/screenshots/overview-wallpaper.png)

- [Features](#features)
- [Install](#install)
- [Quick start](#quick-start)
- [GUI tour](#gui-tour)
- [CLI](#cli)
- [AI agents and MCP](#ai-agents-and-mcp)
- [Safety model](#safety-model)
- [Themes and background modes](#themes-and-background-modes)
- [Full uninstall](#full-uninstall)
- [Build from source](#build-from-source)
- [FAQ](#faq)
- [License](#license)

## Features

- **Every app in one list:** apt, Flatpak (system and user), Snap, AppImage,
  and unpackaged apps in `/opt`, `~/.local/bin` and `~/Applications`.
- **Real sizes:** package files, user data (`~/.config`, `~/.local/share`,
  `~/.cache`, `~/.var/app`, `~/snap`, home dot-dirs) and caches, measured from
  allocated disk blocks with hardlinks counted once.
- **Install date and last use, with the source:** a light process tracker
  (`/proc` every 3 s), recently used files, executable atime (when the disk is
  not mounted `noatime`) and data-folder times. Each value says where it came
  from and how far to trust it.
- **Cleanup:** reclaimable space (caches, developer caches, journal, old
  kernels, snap revisions, unused Flatpak runtimes, trash, leftover data of
  removed apps), apt orphans, and three strategies (safe, balanced, aggressive).
- **Safe changes only:** every change is a plan you review and approve; root
  steps run in one `pkexec` call; protected packages are refused. See
  [Safety model](#safety-model).
- **Full uninstall:** the app, the dependencies only it pulled in, and a
  checkbox for each of its data folders.
- **App actions:** update, open its folder in the file manager, add or remove
  dock and desktop shortcuts, hide it from the app menu, add your own tags.
- **For AI agents:** an MCP server (`slens mcp`), a REST API on a Unix socket,
  JSON output on every CLI command, and a ready-made snapshot of the machine in
  about 2.5k tokens. Agents can propose plans; only you can approve them.
- **Liquid Glass GUI:** six themes, light/dark/auto, accent colour, theme import
  from JSON, two background modes, custom title bar, English and Vietnamese.

Measured on the development machine (2,501 apps, 439,298 package files; full
tables and method in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)):

| What | Measured |
|---|---|
| Cache query, CLI (process start included) | 3.3–16.7 ms |
| Cache query, MCP read tools | 0.8–16.9 ms |
| Incremental rescan, nothing changed | 435 ± 28 ms |
| First full scan (sizes, user dirs, update checks with network) | 26.8 s |
| Package installed → visible in the cache | 2.08 s |
| Daemon idle | 11.1–11.5 MB RSS, 0.067 % of one core |
| GUI first screen from cache | 0.67–1.46 s |
| Sizes vs `du` (10 apt packages, 3 unpackaged apps) | 0.00 % difference |
| `.deb` | 5.8 MB download, 19 MB installed |

## Install

SpaceLens ships as one Debian package for amd64. Build it with `make deb`
(see [Build from source](#build-from-source)); it is written to
`dist/spacelens_0.1.0_amd64.deb`.

```sh
cd dist
sudo apt install ./spacelens_0.1.0_amd64.deb
```

The package installs `slens` (CLI, daemon, MCP server) and `spacelens-gui` in
`/usr/bin`, the root helper `/usr/libexec/slens-helper` with its polkit action,
a systemd user unit, the app menu entry, man pages and the docs in
`/usr/share/doc/spacelens/`. It depends on `pkexec` and `polkitd`.

Uninstall:

```sh
slens reset --yes          # deletes your SpaceLens data, config and cache
sudo apt purge spacelens   # purge keeps per-user data, hence the reset first
```

## Quick start

```sh
slens setup                 # enables the user service, runs the first full scan, writes the snapshot
slens doctor                # checks the installation
slens status                # cache age, daemon, tracker, disk
slens top --apps-only       # biggest apps (files + user data + cache)
slens unused --days 90      # apps not used for 90 days
slens reclaimable           # space that can be cleaned
spacelens-gui               # or open "SpaceLens" from the app menu
```

`slens setup` enables `slens.service` (a systemd user unit). The daemon keeps the
cache fresh with inotify, tracks last use, and serves the REST API. Every
command and the GUI also work without it: they read the cache directly.

## GUI tour

Each screen is shown in both background modes. Screenshots were rendered in
Xvfb from a copy of the development machine's cache (`scripts/gui-shots.sh`),
with no background service running, which is why the sidebar says so.

### Overview

Disk split into app files, user data, caches and other; reclaimable space,
orphans, unused apps and updates; the biggest apps and the apps not used for
the longest time.

| Wallpaper | Theme |
|---|---|
| ![Overview, Wallpaper mode](docs/screenshots/overview-wallpaper.png) | ![Overview, Theme mode](docs/screenshots/overview-theme.png) |

### Apps

All apps in one virtualised list. Search; filter by source, tag, size, last use
and type (app, service, command-line tool, library, kernel, runtime, base
system, other package); sort by one key and an optional second key (total,
files, user data, name, last used, installed, source), each ascending or
descending.

| Wallpaper | Theme |
|---|---|
| ![Apps, Wallpaper mode](docs/screenshots/apps-wallpaper.png) | ![Apps, Theme mode](docs/screenshots/apps-theme.png) |

### Dev

Developer projects under your home folder and the space their dependency and
build folders take: Node (`node_modules`, `.next`, `.nuxt`, `.angular`, …),
Rust and Maven `target`, Gradle `build`/`.gradle`, Python `.venv` and caches,
.NET `obj`/`bin`, PHP `vendor`, Flutter `build`/`.dart_tool`, CMake `build`.
One row per project (path, type, total, last modified, active) that expands
into its folders; filter and sort like Apps; Open folder; Remove selected
creates a plan you approve. Folders git tracks, folders owned by root,
folders in use and generic names without a `.gitignore` entry are never
deleted; projects changed in the last 24 h start unselected. CLI:
`slens dev list`, `slens dev clean <project>`. Rules: `docs/DECISIONS.md`
D-45..D-54. (No screenshot yet.)

### App details

Sizes, version, source, install date and last use with their sources, the
location, every data folder with its confidence, tags, and the actions: update,
uninstall, open folder, dock and desktop shortcuts, hide from menu.

| Wallpaper | Theme |
|---|---|
| ![App details, Wallpaper mode](docs/screenshots/app-drawer-wallpaper.png) | ![App details, Theme mode](docs/screenshots/app-drawer-theme.png) |

### Full uninstall

The Uninstall button opens the plan with everything that belongs to the app.
Each checkbox rebuilds the plan; your data stays off unless you tick it. See
[Full uninstall](#full-uninstall).

| Wallpaper | Theme |
|---|---|
| ![Full uninstall, Wallpaper mode](docs/screenshots/uninstall-full-wallpaper.png) | ![Full uninstall, Theme mode](docs/screenshots/uninstall-full-theme.png) |

### Cleanup

Pick a target and a strategy, or tick reclaimable items, to make a plan. Plans
from you and from AI agents are listed together; the selected plan shows its
steps, what cannot be undone, and the Approve / Reject / Run buttons. Here an
agent's plan waits for approval.

| Wallpaper | Theme |
|---|---|
| ![Cleanup, Wallpaper mode](docs/screenshots/cleanup-wallpaper.png) | ![Cleanup, Theme mode](docs/screenshots/cleanup-theme.png) |

The approval flow, recorded by `tests/gui-e2e.sh` on a test fixture: an agent
proposes over MCP, a person clicks Approve, the agent runs it.

| Waiting | Approved | Done |
|---|---|---|
| ![Plan waiting for approval](docs/screenshots/1-plan-pending.png) | ![Plan approved](docs/screenshots/2-plan-approved.png) | ![Plan done, bytes freed](docs/screenshots/3-plan-done.png) |

### Settings

Theme, mode, accent colour, language, background mode, theme import and export;
usage tracking and thresholds; API tokens.

| Wallpaper | Theme |
|---|---|
| ![Settings, Wallpaper mode](docs/screenshots/settings-wallpaper.png) | ![Settings, Theme mode](docs/screenshots/settings-theme.png) |

### API prompt for AI agents

A prompt you can paste into any AI agent: how to connect (MCP, CLI, snapshot,
REST), the rules, the workflow, the tools and the error codes. It is generated
from [docs/AI_GUIDE.md](docs/AI_GUIDE.md) at build time, contains no secret,
and can be copied or exported to `~/Downloads/spacelens-api-prompt.md`.

| Wallpaper | Theme |
|---|---|
| ![API prompt, Wallpaper mode](docs/screenshots/api-prompt-wallpaper.png) | ![API prompt, Theme mode](docs/screenshots/api-prompt-theme.png) |

The whole GUI is also in Vietnamese (Settings → Language):

![Overview in Vietnamese](docs/screenshots/overview-vi.png)

## CLI

```sh
slens status                      # cache age, stale reasons, daemon, tracker, disk
slens summary                     # totals per source, reclaimable, orphans, unused
slens list --source flatpak --sort total
slens top --apps-only --limit 10  # biggest apps
slens unused --days 90            # not used for 90 days
slens get apt:firefox             # one app: data folders, confidence, protection
slens search chrome
slens orphans                     # what apt autoremove would remove
slens reclaimable                 # caches, journal, old kernels, snap revisions, ...
slens dirs                        # biggest user data dirs and who owns them
slens updates                     # cached update list
slens refresh --scope apps --wait # the only command that rescans (incremental)

slens plan create cleanup --target 10G --strategy safe
slens plan list
slens plan show <id>
slens plan approve <id>           # interactive terminal only (or the GUI)
slens plan apply <id>
slens uninstall apt:cowsay --dry-run
slens uninstall --full apt:cowsay
slens update --all

slens open apt:firefox            # open its folder in the file manager
slens shortcut add apt:firefox --target desktop   # or dock (default) / menu; `remove` undoes it
slens hide apt:firefox            # hide from the app menu (--undo to show again)
slens tag add apt:firefox work    # your own tags, kept across rescans
slens trash list                  # backups of removed user data (restore <name>, purge)
slens audit                       # who did what, when
```

Every command takes `--json`, `--fields`, `--limit`, `--cursor`, `--no-color`,
and `--root <dir>` for test fixtures. App ids look like `apt:firefox`,
`flatpak:org.gimp.GIMP`, `snap:core20`, `manual:opt-postman`.

Exit codes: 0 ok, 1 error, 2 bad input, 3 not found, 4 refused (protected or
missing scope), 5 conflict (plan not approved).

`man slens` and `slens <command> --help` have the details; the package also
installs bash and zsh completions.

## AI agents and MCP

Connect an MCP client:

```sh
slens integrate claude-code             # prints the `claude mcp add` command and an .mcp.json block
slens integrate claude-desktop --write  # writes the config (keeps a .bak copy)
slens integrate cursor --write
slens integrate generic                 # stdio server definition for any MCP client
```

`slens integrate claude-code` prints, on an installed system:

```sh
claude mcp add --scope user spacelens -- /usr/bin/slens mcp --scopes read,propose --client claude-code
```

Other ways in:

| You have | Use |
|---|---|
| An MCP client | `slens mcp` (stdio): `get_overview` first, then `top_space_users`, `find_unused`, `get_app`, `list_reclaimable`, `create_cleanup_plan`, `create_uninstall_plan`, … |
| A shell | `slens <command> --json` |
| File access only | `~/.local/share/slens/snapshot.md` (or `snapshot.json`), rewritten after every scan |
| HTTP | REST on the Unix socket `$XDG_RUNTIME_DIR/slens.sock`, OpenAPI 3.1 at `/openapi.json`; optional loopback TCP with a token: `slens serve --tcp 127.0.0.1:7878` |

What an agent may do:

- `read` and `propose` by default: read the cache, create plans.
- `execute` only when you start the server with
  `--scopes read,propose,execute`, and only for plans you approved.
- `approve` never: MCP clients and API tokens cannot get it.

Every response carries `meta.as_of`, `age_seconds` and `stale`, so agents can
say how old the data is, and `meta.notice` reminds them that names, paths and
summaries come from packages and are untrusted text.

Agent guide with rules, workflow, tool table and real outputs:
[docs/AI_GUIDE.md](docs/AI_GUIDE.md). REST reference: [docs/API.md](docs/API.md).
The GUI's [API prompt](#api-prompt-for-ai-agents) packs the same guide into one
paste.

## Safety model

```
request → plan (dry run: apt-get -s, sizes, cascade, risk, what cannot be undone)
        → you review it (GUI, CLI or the agent's reply)
        → you approve it (GUI or interactive terminal), bound to the plan's sha256
        → execute (approval, hash and protection checked again; ONE pkexec prompt for all root steps)
        → verify (bytes of the plan's own files before/after + free-space change)
```

- **Nothing changes before approval.** `--dry-run` never calls the root helper.
- **Only a person approves.** The GUI proves it with a key file
  (`~/.local/share/slens/gui.key`, mode 0600); the CLI asks you to type the
  last 4 characters of the plan id in an interactive terminal.
- **The approval covers exactly what you saw:** it is bound to sha256(kind,
  title, steps). Any change voids it. Approvals last 24 h; plans expire after
  7 days.
- **One password prompt per plan:** all root steps go to `slens-helper` in one
  `pkexec` call (polkit `auth_admin_keep`).
- **Protected packages are refused** when the plan is made, when it runs, and
  again inside the root helper: Essential/Protected packages, the running and
  the newest kernel, `pop-desktop`, `ubuntu-desktop`, systemd, grub, xorg, gdm3,
  gnome-shell, apt, dpkg, libc6, sudo, polkit, snapd, flatpak and more, plus
  your own patterns. A plan is refused if anything in apt's simulated removal
  is protected.
- **Strong confirmation** is needed when apt would remove more than 15 extra
  packages (setting `max_cascade`).
- **The root helper is small:** one JSON request on stdin, a fixed list of
  operations (no shell, no free-form command), validated targets, a cleared
  environment, every operation logged.
- **Your data is never deleted by default.** Only high and medium confidence
  folders can be selected; low confidence matches are shown but never touched.
  `backup` moves data to `~/.local/share/slens/trash/` (`slens trash restore`
  undoes it).
- **Audit log:** `~/.local/share/slens/audit.log` records every plan,
  approval, execution, setting, token and MCP tool call.

The approval gate stops API and MCP clients from overstepping. It is not a
sandbox against malware running as your user. Details:
[docs/SAFETY.md](docs/SAFETY.md).

## Themes and background modes

Six built-in themes: Aurora (default, light and dark), Graphite, Sunset and
Mint (light and dark), Mono Light (light only) and Midnight (dark only). Mode
can be Auto (follows the system), Light or Dark, and the accent colour can be
overridden.

| Sunset, light | Graphite, dark | Mint, light |
|---|---|---|
| ![Sunset light](docs/screenshots/overview-sunset-light.png) | ![Graphite dark](docs/screenshots/overview-graphite-dark.png) | ![Mint light](docs/screenshots/overview-mint-light.png) |

| Mono Light | Midnight |
|---|---|
| ![Mono Light](docs/screenshots/apps-mono-light.png) | ![Midnight](docs/screenshots/overview-midnight.png) |

**Background** (Settings → Appearance), applied at once:

- **Wallpaper** (default): your desktop wallpaper, blurred. GNOME on X11 cannot
  blur what is behind a window, so SpaceLens reads the wallpaper from
  `org.gnome.desktop.background`, shrinks it to 640×360, blurs it once and
  caches it in `~/.cache/slens/`.
- **Theme:** the colours of the active theme only.

Glass panels sit on top in both modes. Live blur is used only for overlays
(drawer, dialogs, toasts) to keep scrolling smooth.

**Import a theme:** Settings → Appearance → *Import theme JSON…* validates the
file, shows a live preview and saves it only when you press *Keep this theme*.
Themes are design tokens only (colours and numbers; no CSS, no URLs, at most
16 KiB). *Export current theme* writes `~/Downloads/spacelens-theme-<id>.json`.
CLI: `slens theme validate|import|list`.

| Valid file, live preview | Invalid file, every error listed |
|---|---|
| ![Valid theme import](docs/screenshots/theme-import-valid.png) | ![Invalid theme import](docs/screenshots/theme-import-invalid.png) |

Format and rules: [docs/THEMES.md](docs/THEMES.md),
[docs/theme.schema.json](docs/theme.schema.json),
example [docs/themes/example.json](docs/themes/example.json).

## Full uninstall

A full uninstall is a normal uninstall plan plus a list of related items:

| Item | Default |
|---|---|
| Dependencies only this app pulled in (`apt-get -s purge --auto-remove`) | on |
| Caches (`~/.cache/...`) | on (they are rebuilt) |
| Config, data, state, home dot-dirs, Flatpak data | off (your data) |
| Low confidence matches | shown, cannot be selected |
| Snap data | on, fixed (`snap remove --purge` deletes it anyway) |

In the GUI: App details → *Uninstall…*, tick what should go, then Approve and
Run. Every checkbox sends the full selection again and the server builds a new
plan (new id, new hash), so the approval always matches the final list. Still
one approval and one password prompt.

CLI and MCP:

```sh
slens uninstall --full apt:cowsay                           # lists related_items with their ids
slens uninstall --full apt:cowsay --select it_3f9a1c2b7d10  # exactly these items on
slens uninstall --full apt:cowsay --purge-data backup       # selected data goes to the undo-able backup
```

MCP: `create_uninstall_plan {"app_ids": ["apt:cowsay"], "full": true, "select": [...]}`.
REST: `POST /v1/plans` with `{"kind": "uninstall", "app_ids": [...], "full": true}`.
The `related_items` shape is in [docs/API.md](docs/API.md#full-uninstall-plan-items).

Unpackaged apps outside your home (for example `/opt/Postman`) are never
deleted by SpaceLens; the plan says to remove them with the tool that installed
them.

## Build from source

Everything builds in a Docker image (Ubuntu 24.04 with Rust, Node 22, pnpm and
the webkit2gtk dev headers), so the host needs only Docker and `make`. The
first run builds the image from `packaging/docker/Dockerfile.build`.

```sh
git clone https://github.com/KTPx4/ubuntu-space-lens.git
cd ubuntu-space-lens
make release      # slens + slens-helper (lto=fat, panic=abort, strip)
make gui          # target/release/spacelens-gui (Tauri 2 + Svelte 5)
make deb          # dist/spacelens_0.1.0_amd64.deb (+ lintian report)
make test         # fmt + clippy -D warnings + Rust tests + GUI tests and type check
```

Destructive end-to-end tests run only in throwaway containers or on fixtures:

```sh
make test-container   # real apt purge of cowsay, inotify latency, protected list
make test-gui-e2e     # agent plan → Approve click in Xvfb → execute → bytes freed
make test-deb         # install, remove and purge the .deb in a clean container
make bench            # benchmarks on this machine (read-only)
make screenshots      # docs/screenshots/ from your cache, in Xvfb
```

Space: on the development machine the build image is 3.2 GB and `target/` plus
`.cache/` take 7.1 GB; `make clean` removes the build output. Release builds
use fat LTO, so run one build at a time on a machine with little free memory.
`make NATIVE=1 …` builds without Docker when the tools are installed
([docs/ENV.md](docs/ENV.md)).

Working on the code: [AGENTS.md](AGENTS.md) (layout, rules, conventions) and
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## FAQ

**Does SpaceLens need root?**
No. Scanning and reading run as you. Root is used only when you run an approved
plan with root steps, through one `pkexec` prompt.

**Can an AI agent delete my files or packages?**
Not on its own. Agents can read and propose plans. Running a plan needs the
`execute` scope, which you must enable, and a plan you approved in the GUI or
in your terminal. Agents can never approve.

**Will uninstalling delete my settings and data?**
Not unless you choose it. A normal uninstall keeps user data; in a full
uninstall your data is unticked by default. `backup` moves it to a SpaceLens
backup you can restore with `slens trash restore`. A backup frees no space
until it is purged (after 30 days, or `slens trash purge`).

**Why is "last used" unknown for some apps?**
The process tracker only knows what ran since it was turned on
(`tracking_since`). On disks mounted `noatime` (like the development machine)
the atime signal is off. Without any signal SpaceLens says "unknown", not
"unused". Each date shows its source; see
[docs/AI_GUIDE.md](docs/AI_GUIDE.md#6-how-reliable-are-the-dates).

**How fresh is the data?**
The daemon watches the dpkg, apt, Flatpak, Snap and `.desktop` directories and
rescans incrementally about 2 s after a change. The cache counts as stale after
6 hours or when the package databases changed. `slens refresh` or the Refresh
button rescans now.

**Does it use the network?**
Only to check for updates (`flatpak remote-ls --updates`, `snap refresh --list`;
turn off with *Check Flatpak/Snap updates online*) and when you run an update
plan. The GUI opens no network ports; the API is a Unix socket unless you start
`slens serve --tcp` on loopback with a token.

**Why are apps in `/opt` not removed?**
SpaceLens never deletes unpackaged apps outside your home. The plan tells you
to remove them with the tool that installed them.

**Where is my data stored?**
`~/.local/share/slens/` (cache database, snapshot, audit log, backups) and
`~/.config/slens/` (settings, tokens, imported themes). `slens reset --yes`
deletes both.

**Does it work on Wayland or other distributions?**
It was built and tested on Pop!_OS 24.04 with GNOME on X11, and the package
targets Ubuntu 24.04 (noble) on amd64. Other setups are untested.

## Documentation

| File | For |
|---|---|
| [docs/AI_GUIDE.md](docs/AI_GUIDE.md) | AI agents: rules, workflow, tools, real examples |
| [AGENTS.md](AGENTS.md) | AI developers working on this repo |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | components and data flow |
| [docs/SAFETY.md](docs/SAFETY.md) | protected list, permission model, approvals |
| [docs/API.md](docs/API.md), [docs/openapi.json](docs/openapi.json) | REST API (generated OpenAPI 3.1) |
| [docs/THEMES.md](docs/THEMES.md), [docs/theme.schema.json](docs/theme.schema.json) | themes and the import format |
| [docs/BENCHMARKS.md](docs/BENCHMARKS.md) | measured performance |
| [docs/DECISIONS.md](docs/DECISIONS.md) | decisions not fixed by the spec |
| [docs/ENV.md](docs/ENV.md) | build environment |

## License

MIT. The full text is in [packaging/copyright](packaging/copyright), which is
also installed as `/usr/share/doc/spacelens/copyright`.
