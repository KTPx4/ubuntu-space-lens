# AGENTS.md — working on the SpaceLens repo

This file is for AI coding agents (and humans) changing this code. Agents that
only *use* SpaceLens should read `docs/AI_GUIDE.md` instead.

## Layout

```
crates/slens-core/     library: everything except the binaries' main()
  src/dpkg.rs          dpkg status / extended_states parser, dependency graph   (minimal subset)
  src/protected.rs     protected list (shared with the helper)                  (minimal subset)
  src/ops.rs           helper operation types + apt-get -s parser              (minimal subset)
  src/sanitize.rs      cleaning of untrusted system strings                    (minimal subset)
  src/scan/            apt, flatpak, snap, desktop, userdata, reclaim, updates + 2-phase runner
  src/store.rs         SQLite (WAL) schema, read-only and read-write handles
  src/tagger.rs        static tags (scan time) + dynamic tags (read time)
  src/query.rs         freshness meta, filter/sort/fields/paging
  src/snapshot.rs      snapshot.md / snapshot.json
  src/planner.rs       plans, apt simulation, approval binding (content hash)
  src/executor.rs      plan execution: pkexec helper batch + user-level steps, bytes freed
  src/service.rs       THE API: every CLI command, REST route, MCP tool and GUI call lands here
  src/server.rs        axum router + utoipa OpenAPI + auth (scopes, GUI key, tokens)
  src/actions.rs       open folder, shortcuts (menu/desktop/dock), hide
  src/dev.rs           dev projects: walker, allow-list, dev_clean plans + their own guard (+ service_dev.rs, server_dev.rs)
  src/testkit.rs       fixture builder for tests (`slens dev-fixture <dir>`)
crates/slens-cli/      `slens`: CLI (clap), daemon (inotify, scan manager), tracker, MCP stdio server
crates/slens-helper/   `slens-helper`: root helper (pkexec), depends only on the minimal core subset
gui/                   Tauri 2 (src-tauri, Rust) + Svelte 5 + TypeScript (src)
packaging/             build-deb.sh, polkit policy, systemd user unit, .desktop, icons, man pages
tests/                 container/GUI/deb end-to-end scripts, mcp_client.py
scripts/               dev.sh (build container), bench, screenshots, size verification
docs/                  see README
```

## Build and test

The host may lack `-dev` packages and clippy; everything runs in the build
container through `scripts/dev.sh` (the Makefile does this for you).

```sh
make lint            # cargo fmt --check + clippy --workspace --all-targets -D warnings
make test            # lint + cargo test --workspace + GUI vitest + svelte-check
./scripts/dev.sh cargo test -p slens-core --test fixture     # one suite
make gui && make deb
```

Destructive tests run ONLY in throwaway containers or on fixtures:
`tests/container-e2e.sh` (real apt purge of cowsay), `tests/gui-e2e.sh`
(Xvfb, real click on Approve), `tests/deb-install.sh`.

Memory: the host has ~3–4 GB free. Run builds one at a time; the release
profile uses fat LTO (the GUI link takes ~3 minutes).

## Rules

- **Never run destructive operations on the real machine** (package removal,
  deleting data) while testing. Use `--root <fixture>` (`slens dev-fixture`),
  containers, or `--dry-run`.
- No `unwrap()`/`expect()` outside tests. `cargo clippy -- -D warnings` and
  `cargo fmt` must be clean.
- Every new capability goes into `service.rs` first, then is exposed in CLI,
  REST (with a `#[utoipa::path]`), MCP (tool table in `crates/slens-cli/src/mcp.rs`)
  and, if user-facing, the GUI. Scope checks live in the service.
- Strings from the system pass through `sanitize.rs` before they are stored.
- Anything root does goes through `HelperOp` (`ops.rs`). The helper re-checks
  the protected list and runs `apt-get -s` itself. Never add a shell or a
  free-form command op.
- Approval is human-only: `approve` scope = GUI key or interactive TTY. Plans
  are bound to `content_hash`; never weaken that.
- Docs examples must be real output (`scripts/collect-examples.sh`); performance
  numbers must be measured (`scripts/bench.sh`, `scripts/gui-bench.sh`).
- Code, comments and docs in English; UI strings in `gui/src/lib/i18n.ts`
  (`en` default, `vi` complete — a test checks key parity).
- Record decisions not fixed by the spec in `docs/DECISIONS.md`.

## Conventions

- App ids: `apt:<pkg>[:<arch>]`, `flatpak:<id>[@<branch> for runtimes][~user]`,
  `snap:<name>`, `appimage:<sha256(path)[..12]>`, `manual:<slug>` (`opt-*`, `bin-*`).
- Timestamps: unix seconds inside, RFC 3339 UTC on the wire.
- Every response: `{meta, data}`; `meta` has `as_of`, `age_seconds`, `stale`.
- DB schema version in `store.rs` (`SCHEMA_VERSION`); add a migration step for changes.
