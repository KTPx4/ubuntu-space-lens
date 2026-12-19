# Benchmarks

All numbers were measured on the development machine on 2026-12-19 with the
release build (lto=fat, codegen-units=1). Nothing here is estimated.

Machine: Pop!_OS 24.04, kernel 7.2.15, 16 threads, 15 GiB RAM (about 3–4 GiB
free during the runs, other workloads active), ext4 `/` on NVMe mounted
`noatime`. Package database: 2,430 apt packages, 46 Flatpak refs, 6 snaps,
19 unpackaged apps; 439,298 package files.

Reproduce: `make bench` (scans + queries + MCP + daemon, `scripts/bench.sh`),
`scripts/gui-bench.sh <data-dir>` (GUI in Xvfb), `scripts/verify-sizes.sh`
(sizes vs `du`), `tests/container-e2e.sh` (inotify latency, real uninstall).

## Budget vs measured

| Target (spec §12) | Measured | Verdict |
|---|---|---|
| Phase 1 < 1 s | 865 ms on a fresh database; 190–220 ms warm | ✅ |
| First full scan: record it | 26.8 s (`scope all`: phase 1 0.9 s, sizes 10.6 s, user dirs 7.2 s, update checks incl. network 8.0 s) | recorded |
| Incremental scan < 2 s | 435 ± 28 ms (`refresh apps`, nothing changed); 1.24 s with user dirs re-measured | ✅ |
| Cache query (CLI/MCP) < 50 ms | CLI 3.3–16.7 ms incl. process start; MCP 0.8–16.9 ms per read tool | ✅ |
| Daemon idle RSS < 25 MB | 11.1–11.5 MB with the tracker on | ✅ |
| Daemon idle CPU ~0 % | 0.067 % of one core over 45 s | ✅ |
| GUI opens < 1.5 s | first screen from cache 0.67–1.46 s; all lists loaded 0.79–1.59 s (host, final build, 3 runs; the 1.46/1.59 s run was the first after a rebuild) | ✅ first screen; all-data once 0.09 s over |
| Scroll 5,000 rows smooth | host: p50 22 ms, p95 27 ms per frame (45 fps median) | ✅ (see notes) |
| .deb size reasonable | 5.8 MB (installed 19 MB) | ✅ |
| `snapshot.md` ≤ 4k tokens | 9,812 chars ≈ 2,453 tokens | ✅ |
| Cache refresh after a package change < 10 s | 2.08 s (container, `apt-get install cowsay` → visible in `slens get`) | ✅ |
| Sizes within 2 % of `du` (10 packages) | 0.00 % for all 10 apt packages and 3 unpackaged apps | ✅ |

## Dev scan

Measured 2026-12-19 22:05 with the **debug** build (`target/debug/slens`, not
optimised; the release build was not measured) on this host's real `$HOME`,
read-only, fresh data dir: `/usr/bin/time slens refresh --scope dev --wait
--direct --json`. Defaults: root `~`, depth 6. Found 19 projects, 29 folders,
34.5 GiB (21.7 GiB of it the `target` folders of four SpaceLens worktrees),
573 directories read by the walker.

| Run | Wall | `dev_ms` | Max RSS | Budget |
|---|---:|---:|---:|---|
| 1st (page cache cold for the 34.5 GiB being sized) | 7.05 s | 6,996 | 19.5 MB | – |
| 2nd (warm) | 0.67 s | 631 | 18.4 MB | ≤ 3 s, ≤ 100 MB ✅ |
| 3rd (warm) | 0.64 s | 608 | 18.9 MB | ≤ 3 s, ≤ 100 MB ✅ |

Reading the cached result (`slens dev list --json`, 20 KB): 0.00–0.01 s, max
RSS 13.6 MB. Almost all scan time is `du` of the found folders (millions of
files in `target`); the walk itself reads 573 directories. Another `slens
daemon` (release, pid 55268) and the installed one were running during the runs.

## Scans

First full scan on a fresh database (`slens refresh --scope all --wait --full`):

```json
{"duration_ms": 26761, "phase1_ms": 865, "sizes_ms": 10634, "dirs_ms": 7170, "updates_ms": 8016, "apps": 2501, "measured": 2501, "files_statted": 439298, "user_dirs": 177, "updates": 404}
```

`/usr/bin/time` reports max RSS 485 MB for that run; that is the `apt list
--upgradable` child process. The scanner itself:

| Run | Wall | Max RSS |
|---|---:|---:|
| `refresh --scope apps --full` (re-measure all 439k files, warm cache) | 7.33 s | 89 MB |
| `refresh --scope apps` (incremental) | 0.54 s | 82 MB |
| `refresh --scope dirs` | 1.37 s | 86 MB |

The daemon runs scans in a child process, so this memory is returned when the
scan ends and does not count toward the daemon's idle RSS.

hyperfine, 10 runs:

| Command | Mean [ms] | Min [ms] | Max [ms] |
|:---|---:|---:|---:|
| `refresh apps (incremental, nothing changed)` | 434.6 ± 27.5 | 364.3 | 455.8 |
| `refresh dirs (user data re-measured)` | 1238.3 ± 50.1 | 1160.4 | 1311.1 |

Phase-1 breakdown (warm, `SLENS_TIMING=1`): dpkg status + 2,438 `.list` files
89 ms, dpkg.log* (incl. `.gz`) 11 ms, ownership pass 31 ms, Flatpak 2 ms,
snap 1 ms, dock favourites (`gsettings`, in parallel) 22 ms, building app
records 17 ms, DB write 19 ms. Before optimisation phase 1 took 470–1,007 ms;
replacing a 450k-entry ownership map with a lookup of only the needed paths
brought it to ~190 ms.

## Queries (hyperfine, 30 runs, process start included)

| Command | Mean [ms] | Min [ms] | Max [ms] |
|:---|---:|---:|---:|
| `slens status --json` | 9.3 ± 1.2 | 7.4 | 12.5 |
| `slens summary --json` | 16.7 ± 1.7 | 14.4 | 20.6 |
| `slens list --limit 50 --json` | 16.2 ± 0.9 | 14.5 | 18.6 |
| `slens top --apps-only --limit 10 --json` | 15.9 ± 1.7 | 13.1 | 18.8 |
| `slens unused --days 90 --json` | 16.7 ± 2.3 | 13.5 | 21.1 |
| `slens get apt:firefox --json` | 3.8 ± 0.4 | 2.9 | 5.0 |
| `slens snapshot` | 3.3 ± 0.3 | 2.7 | 4.1 |

## MCP (stdio round trip measured by `tests/mcp_client.py`)

| call | ms | result chars |
|---|---:|---:|
| initialize | 2.5 | |
| get_overview | 2.1 | 9812 |
| get_status | 3.7 | 982 |
| top_space_users | 10.2 | 4255 |
| find_unused | 10.8 | 4387 |
| list_reclaimable | 1.2 | 10023 |
| get_app | 0.8 | 1558 |
| list_apps | 10.1 | 8205 |
| create_cleanup_plan | 26.2 | 1678 |

## Daemon idle

| metric | value |
|---|---:|
| VmRSS after 15 s | 11,464 kB |
| VmRSS after 60 s | 11,120 kB |
| CPU over 45 s idle (tracker polling `/proc` every 3 s) | 0.067 % of one core |
| apps seen by the tracker in that minute | 70 |

## Sizes vs `du`

`scripts/verify-sizes.sh`: apt packages are compared with `du -c` over exactly
the non-directory paths of their `.list` file; unpackaged apps with `du -sx`.

| App | SpaceLens (bytes) | du (bytes) | Diff |
|---|---:|---:|---:|
| apt:google-chrome-stable | 473,927,680 | 473,927,680 | 0.00 % |
| apt:code | 1,144,762,368 | 1,144,762,368 | 0.00 % |
| apt:libc6 | 13,762,560 | 13,762,560 | 0.00 % |
| apt:coreutils | 6,651,904 | 6,651,904 | 0.00 % |
| apt:python3.12-minimal | 8,105,984 | 8,105,984 | 0.00 % |
| apt:gcc-13 | 544,768 | 544,768 | 0.00 % |
| apt:git | 20,869,120 | 20,869,120 | 0.00 % |
| apt:bash | 1,720,320 | 1,720,320 | 0.00 % |
| apt:libgtk-3-0t64 | 9,785,344 | 9,785,344 | 0.00 % |
| apt:docker-ce | 116,445,184 | 116,445,184 | 0.00 % |
| manual:jetbrainsd | 2,787,966,976 | 2,787,966,976 | 0.00 % |
| manual:jetbrains-idea | 4,461,416,448 | 4,461,416,448 | 0.00 % |
| manual:antigravity-ide | 652,132,352 | 652,132,352 | 0.00 % |

Hardlink handling is covered by unit/fixture tests (`util::tests::du_counts_hardlinks_once`,
fixture `cowsay`/`cowthink`).

## GUI

Startup = process start → first screen painted from cache (`first-paint`) and
→ all lists loaded (`all-data`), reported by the app itself (`SPACELENS_READY_FILE`).

| Where | first paint | all data |
|---|---:|---:|
| Host, final build (DMABUF renderer off by default, 3 runs) | 1,463 / 680 / 666 ms | 1,590 / 802 / 791 ms |
| Host, DMABUF renderer on (1 run) | 1,824 ms | 1,981 ms |
| Host, before the default change, renderer off by env (3 runs) | 1,197 / 1,053 / 998 ms | 1,387 / 1,311 / 1,230 ms |
| Xvfb, software rendering (5 runs) | 1,208 / 865 / 860 / 851 / 867 ms | 1,423 / 1,040 / 1,047 / 1,022 / 1,060 ms |

Scrolling the Apps list through 5,000 rows (the 2,501 real apps duplicated),
120 px per frame for 20 s, frame times from `requestAnimationFrame`:

| Build | Where | p50 | p95 | frames in 20 s |
|---|---|---:|---:|---:|
| before fix | Xvfb | 44–58 ms | 55–75 ms | 346–436 |
| before fix | host | 54 ms | 63 ms | 363 |
| after fix | Xvfb | 16–25 ms | 17–39 ms | 735–1,239 |
| after fix | host | 22 ms | 27 ms | 894 |

The fix came from an A/B run over CSS feature flags (`scripts/gui-flags-bench.sh`):
blurred **inset** box-shadows and full-size pseudo-element layers on the scroll
container repainted on every frame. Glass panels now use outer shadows plus the
rim/sheen pseudo-elements, and the Apps table is a flat glass surface. Note: the
host measurements ran while the session was locked, so the compositor may have
throttled frames; the numbers are an upper bound for the GUI's own cost.

## RAM view

Measured 2026-12-19 on this host (16 threads, 15.3 GiB RAM, kernel
7.2.15-76070215-generic, about 250 user processes + 250 kernel threads, other
agents' builds running). Debug builds (`target/debug/slens`,
`target/debug/spacelens-gui`) unless a row says release; the release GUI was
measured once after the 0.2.0 merge and was not cheaper in Xvfb. Scripts: `scripts/bench-ram.sh` (daemon,
called by `scripts/bench.sh`) and `scripts/gui-bench-ram.sh` (GUI in Xvfb,
software rendering, talking to a host daemon on a scratch socket).

### Budget vs measured

| Item | Budget | Measured (debug) | |
|---|---|---|---|
| One `sample()`, groups view | ≤ 10 ms, ≤ 64 KB JSON | p50 4.6 ms, p95 8.8 ms; 30.8 KB (`all` view: 80.9 KB) | ✅ |
| Daemon CPU, GUI poll pattern (totals 1 s + list 2 s) | ≤ 0.5 % | 0.400 % of one core over 40 s | ✅ |
| Daemon CPU, tab closed | unchanged | 0.025–0.050 % (no RAM code runs without a request) | ✅ |
| Daemon RSS | < 25 MB, ≤ +2 MB | 18.0 MB before any RAM request, 19.9 MB after warm-up, 20.4 MB after 40 s of polling (+2.3 MB) | ⚠️ +0.3 MB over |
| GUI CPU, RAM tab open | ≤ 2 % | 2.0–3.5 % (4 runs), one run 6.3 % under host load; Overview tab baseline 0.20 %. Release 0.2.0: 4.9–5.7 % (3 runs); Overview baseline 0.17 % | ❌ over in debug and release (Xvfb) |
| GUI frames, RAM tab open | none > 33 ms | 2,033 frames in 30 s, p50 16 ms, p95 17 ms, max 30 ms, 0 over 33 ms | ✅ |

### Daemon (`scripts/bench-ram.sh`, real host `/proc`, warm per-pid cache)

| view | JSON bytes | `sample_ms` |
|---|---:|---:|
| totals | 740 | 0.31 |
| groups | 30,826 | 12.02 (single cold-ish call; p50 over 20 polls 4.56) |
| processes | 29,952 | 12.13 |
| units | 21,933 | 11.93 |
| all | 80,925 | 11.46 |

| Change | CPU per poll cycle | daemon CPU, poll pattern | groups `sample_ms` p50 / p95 |
|---|---:|---:|---:|
| first version | 11.5–15.5 ms | 0.600–0.825 % | 7.0–9.8 / 17.2–25.3 |
| kernel threads re-read every 30 s only, reused path buffer | 7.0 ms (5 ms user, 3 ms kernel) | 0.400 % | 4.56 / 8.76 |

Kernel threads are half of all pids; their `stat` was read on every poll for
nothing.

### GUI (`scripts/gui-bench-ram.sh`, Xvfb + llvmpipe, debug GUI)

| Change | GUI CPU (spacelens-gui + WebKit) | frames > 33 ms in 30 s (max) |
|---|---:|---:|
| first version | 5.1–9.4 % | 15 (78 ms) |
| A/B on the first version: totals only / list only / both | 3.8 % / 2.8 % / 6.9 % | – |
| skip a poll whose visible text is unchanged, whole-percent meters | 2.5–3.6 % | 0 (26 ms) |
| + CPU column in whole percent (final) | 2.0–3.5 % | 0 (30 ms) |
| release GUI + daemon (0.2.0), app cache from `target/bench-host`, load average 1.7–1.9 | 4.9–5.7 % (3 runs; WebKit 3.8–4.6 %, `spacelens-gui` 1.1 %) | 0–1 (37 ms) |
| same, empty cache (script default, no data-dir argument) | 8.7–12.9 % (2 runs) | 8–38 (129 ms) |

Every DOM change costs one software-composited frame of the whole window here
(~35–55 ms of WebKit CPU), so the fix was to make polls that change nothing on
screen touch no DOM at all. The Rust side (`spacelens-gui`, debug) is
0.5–0.6 % of the total; a release build and GPU compositing on a real session
were not measured.

## Package

| Item | Value |
|---|---|
| `dist/spacelens_0.2.0_amd64.deb` | 6.4 MB (xz; 0.1.0 was 5.8 MB) |
| Installed size | 21 MB |
| `slens` | 8.5 MB |
| `slens-helper` | 0.56 MB |
| `spacelens-gui` | 11.8 MB |
| lintian | 0 errors, 0 warnings (one documented override) |
