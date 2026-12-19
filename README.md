# SpaceLens

See which apps fill your disk, how long since you used them, and remove them
completely and safely. Built for Pop!_OS / Ubuntu 24.04 (GNOME, X11).

- **Everything in one list:** apt, Flatpak (system + user), Snap, AppImage and
  unpackaged apps in `/opt`, `~/.local/bin`, `~/Applications`.
- **Real sizes:** files, user data (`~/.config`, `~/.cache`, `~/.var/app`, …)
  and caches, measured from disk blocks, hardlinks counted once.
- **Last used:** a light process tracker plus heuristics, always with the source.
- **Safe removal:** dry-run → plan → preview → your approval → run → bytes freed
  measured. Protected packages (kernel in use, Essential, pop-desktop, systemd,
  grub, xorg, apt, dpkg, libc6, …) are refused, also inside the root helper.
- **For AI agents:** a cached snapshot (`~/.local/share/slens/snapshot.md`,
  ~2.5k tokens) and an MCP server (`slens mcp`) answer in milliseconds without
  scanning. Agents can propose plans; only you can approve them.
- **Liquid Glass GUI** with 6 themes, light/dark/auto, accent colour and theme
  import from JSON.

![Overview](docs/screenshots/overview-aurora-dark.png)

## Install

```sh
sudo apt install ./dist/spacelens_0.1.0_amd64.deb
slens setup          # enables the user service, first scan, snapshot
slens doctor         # checks the installation
spacelens-gui        # or open "SpaceLens" from the app menu
```

Connect an AI agent:

```sh
slens integrate claude-code       # prints the `claude mcp add` command
slens integrate claude-desktop --write
slens integrate cursor --write
```

Uninstall: `slens reset --yes` (deletes your SpaceLens data), then
`sudo apt purge spacelens`.

## Use

```sh
slens status                      # cache age, daemon, tracker, disk
slens top --apps-only             # biggest apps (files + data + cache)
slens unused --days 90            # not used for 90 days
slens reclaimable                 # caches, journal, old kernels, snap revisions, …
slens get apt:firefox             # one app in detail (data folders + confidence)
slens plan create cleanup --target 10G --strategy safe
slens plan approve <id>           # interactive terminal only (or the GUI)
slens plan apply <id>
slens uninstall apt:cowsay --dry-run
slens refresh --scope apps --wait # the only command that rescans (incremental)
```

Every command supports `--json`, `--fields`, `--limit`, `--cursor`,
`--no-color`, and `--root <dir>` for fixtures. Exit codes: 0 ok, 1 error,
2 bad input, 3 not found, 4 refused (protected / scope), 5 conflict (plan not
approved).

## Build

Everything builds in a Docker image (Ubuntu 24.04 + Rust + Node + webkit2gtk
dev headers), so the host needs only Docker:

```sh
make release      # slens + slens-helper (lto=fat, panic=abort, strip)
make gui          # target/release/spacelens-gui (Tauri 2 + Svelte 5)
make test         # fmt + clippy -D warnings + Rust tests + GUI tests/typecheck
make deb          # dist/spacelens_0.1.0_amd64.deb (+ lintian report)
make test-container test-gui-e2e test-deb   # destructive tests, containers only
make bench        # benchmarks on this machine (read-only)
```

`make NATIVE=1 …` builds without Docker if the tools are installed
(see `docs/ENV.md`).

## Documentation

| File | For |
|---|---|
| `docs/AI_GUIDE.md` | AI agents: rules, workflow, tools, real examples |
| `AGENTS.md` | AI developers working on this repo |
| `docs/ARCHITECTURE.md` | components and data flow |
| `docs/SAFETY.md` | protected list, permission model, approvals |
| `docs/API.md`, `docs/openapi.json` | REST API (generated OpenAPI 3.1) |
| `docs/THEMES.md`, `docs/theme.schema.json` | themes and the import format |
| `docs/BENCHMARKS.md` | measured performance |
| `docs/DECISIONS.md` | decisions not fixed by the spec |
| `docs/ENV.md` | build environment |

License: MIT.
