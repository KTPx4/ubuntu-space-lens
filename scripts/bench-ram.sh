#!/usr/bin/env bash
# RAM view budget on THIS machine (read-only: it samples /proc and never stops
# anything). Starts its own daemon on a scratch socket and data dir, under
# `timeout`, and measures:
#  - JSON size and server-side sample time per view (warm cache)
#  - daemon CPU with no RAM requests (tab closed) vs the GUI's poll pattern
#    (totals every 1 s, list every 2 s = tab open), and daemon RSS
# Usage: scripts/bench-ram.sh [data-dir-with-slens.db]   (markdown on stdout)
#   SLENS_BIN=target/debug/slens to measure a debug build.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
S="${SLENS_BIN:-$ROOT/target/release/slens}"
D="$ROOT/target/bench-ram"
SECS="${BENCH_SECS:-40}"
rm -rf "$D"
mkdir -p "$D/config"
if [ -n "${1:-}" ] && [ -f "$1/slens.db" ]; then
  sqlite3 "$1/slens.db" ".backup $D/slens.db"
fi
echo 'refresh_min_interval_secs = 3600' > "$D/config/config.toml"
export SLENS_DATA_DIR="$D" SLENS_SOCKET="$D/slens.sock" NO_COLOR=1
timeout $((SECS * 2 + 35)) "$S" daemon > "$D/daemon.log" 2>&1 &
TP=$!
for _ in $(seq 1 100); do [ -S "$D/slens.sock" ] && break; sleep 0.1; done
DP=$(pgrep -P "$TP" | head -1)
[ -n "$DP" ] || { echo "daemon did not start"; exit 1; }
hz=$(getconf CLK_TCK)
ticks() { awk '{print $14+$15}' "/proc/$DP/stat"; }
rss() { awk '/VmRSS/{print $2}' "/proc/$DP/status"; }
sleep 15

python3 - "$D/slens.sock" "$SECS" "$DP" "$hz" <<'PY'
import json, socket, sys, time
sock, secs, dp, hz = sys.argv[1], int(sys.argv[2]), sys.argv[3], int(sys.argv[4])

def get(path):
    s = socket.socket(socket.AF_UNIX)
    s.connect(sock)
    s.sendall(f"GET {path} HTTP/1.1\r\nHost: slens\r\nConnection: close\r\n\r\n".encode())
    data = b""
    while True:
        b = s.recv(65536)
        if not b:
            break
        data += b
    s.close()
    return data.split(b"\r\n\r\n", 1)[1]

def ticks2():
    f = open(f"/proc/{dp}/stat").read().rsplit(")", 1)[1].split()
    return int(f[11]), int(f[12])

def ticks():
    return sum(ticks2())

def rss():
    return next(int(l.split()[1]) for l in open(f"/proc/{dp}/status") if l.startswith("VmRSS"))

def pct(v, q):
    v = sorted(v)
    return v[min(len(v) - 1, int(len(v) * q))]

rss_base = rss()
# Warm the per-pid cache, then one sample per view.
for _ in range(3):
    get("/v1/ram?view=all&limit=100")
print(f"| view | JSON bytes | sample_ms (server) | rows |")
print(f"|---|---:|---:|---:|")
counts = None
for view in ["totals", "groups", "processes", "units", "all"]:
    body = get(f"/v1/ram?view={view}&limit=100")
    d = json.loads(body)["data"]
    counts = d["counts"] if view != "totals" else counts
    rows = sum(len(d.get(k) or []) for k in ["groups", "processes", "units"])
    print(f"| {view} | {len(body)} | {d['sample_ms']} | {rows} |")
print()
print(f"processes sampled: {counts['processes']} (+{counts['kernel_threads']} kernel threads), groups {counts['groups']}")
print()

rss0 = rss()
t0 = ticks()
time.sleep(secs)
t1 = ticks()
closed = (t1 - t0) / hz / secs * 100

ms, n_list, n_tot = [], 0, 0
u0, s0 = ticks2()
t0 = u0 + s0
start = time.time()
i = 0
while time.time() - start < secs:
    i += 1
    view = "groups" if i % 2 == 0 else "totals"
    d = json.loads(get(f"/v1/ram?view={view}&limit=100"))["data"]
    if view == "groups":
        ms.append(d["sample_ms"])
        n_list += 1
    else:
        n_tot += 1
    time.sleep(max(0.0, start + i - time.time()))
u1, s1 = ticks2()
t1 = u1 + s1
el = time.time() - start
open_pct = (t1 - t0) / hz / el * 100
rss1 = rss()
print("| metric | value |")
print("|---|---:|")
print(f"| daemon CPU, no RAM requests ({secs} s) | {closed:.3f} % of one core |")
print(f"| daemon CPU, GUI poll pattern ({n_tot} totals + {n_list} groups in {el:.0f} s) | {open_pct:.3f} % of one core |")
print(f"| CPU per poll cycle (1 groups + 1 totals request) | {(open_pct - closed) / 100 * 2 * 1000:.2f} ms |")
print(f"| of which user / kernel time | {(u1 - u0) / hz * 1000 / max(1, n_list):.2f} ms / {(s1 - s0) / hz * 1000 / max(1, n_list):.2f} ms |")
print(f"| groups sample_ms p50 / p95 / max | {pct(ms, 0.5)} / {pct(ms, 0.95)} / {max(ms)} |")
print(f"| daemon VmRSS: before any RAM request / after warm-up / after polling | {rss_base} kB / {rss0} kB / {rss1} kB |")
PY
# The daemon ends when its timeout expires.
wait "$TP" 2>/dev/null || true
