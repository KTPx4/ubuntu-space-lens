#!/usr/bin/env bash
# GUI cost of the RAM tab: the GUI runs in Xvfb inside the build container
# (software rendering = pessimistic) and talks to a `slens daemon` on THIS
# host (scratch socket and data dir, under `timeout`), so it shows the host's
# real process list. Measures GUI CPU (spacelens-gui + WebKit processes) for
# 30 s with the RAM tab open and the frame gaps reported by the view's
# SPACELENS_BENCH=ram hook. Read-only: nothing is stopped.
# Usage: scripts/gui-bench-ram.sh [data-dir-with-slens.db]
#   ROUTE=overview measures the same 30 s on another tab (baseline, no frame data).
#   FRAMES=0 measures the RAM tab without the frame-timing loop (its rAF loop costs CPU too).
#   GUI_BIN=target/debug/spacelens-gui SLENS_BIN=target/debug/slens for debug builds.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
S="${SLENS_BIN:-$ROOT/target/release/slens}"
G="${GUI_BIN:-target/release/spacelens-gui}"
D="$ROOT/target/bench-ram-gui"
rm -rf "$D"
mkdir -p "$D/config"
if [ -n "${1:-}" ] && [ -f "$1/slens.db" ]; then
  sqlite3 "$1/slens.db" ".backup $D/slens.db"
fi
printf 'theme = "aurora"\nappearance = "dark"\nwallpaper_background = false\n' > "$D/config/config.toml"
SLENS_DATA_DIR="$D" SLENS_SOCKET="$D/slens.sock" timeout 170 "$S" daemon --no-tracker > "$D/daemon.log" 2>&1 &
TP=$!
for _ in $(seq 1 100); do [ -S "$D/slens.sock" ] && break; sleep 0.1; done
DP=$(pgrep -P "$TP" | head -1)
hz=$(getconf CLK_TCK)
d0=$(awk '{print $14+$15}' "/proc/$DP/stat")
docker run --rm -i --user "$(id -u):$(id -g)" -e HOME=/tmp/home -e G="$G" -e ROUTE="${ROUTE:-ram}" -e FRAMES="${FRAMES:-1}" -e SPACELENS_FLAGS="${SPACELENS_FLAGS:-}" \
  -e SLENS_DATA_DIR=/work/target/bench-ram-gui -e SLENS_SOCKET=/work/target/bench-ram-gui/slens.sock \
  -v "$ROOT:/work" -w /work spacelens-build:2 bash -s <<'EOS'
set -euo pipefail
export XDG_RUNTIME_DIR=/tmp/xdg DISPLAY=:99 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
mkdir -p /tmp/xdg /tmp/home
Xvfb :99 -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &
sleep 1
rm -f /tmp/bench.json
B=ram; [ "$FRAMES" = 1 ] || B=none
SPACELENS_BENCH=$B SPACELENS_ROUTE="$ROUTE" SPACELENS_BENCH_OUT=/tmp/bench.json timeout 90 dbus-run-session -- "/work/$G" > /tmp/gui.log 2>&1 &
sleep 2
ticks_of() {
  local t=0
  for p in $(pgrep -f "$1"); do
    t=$((t + $(awk '{print $14+$15}' /proc/$p/stat 2>/dev/null || echo 0)))
  done
  echo $t
}
gui_ticks() { echo "$(ticks_of '^/work/.*spacelens-gui') $(ticks_of 'WebKitWebProcess') $(ticks_of 'WebKitNetworkProcess')"; }
if [ "$ROUTE" = ram ] && [ "$FRAMES" = 1 ]; then
  for i in $(seq 1 250); do [ -s /tmp/bench.json ] && break; sleep 0.3; [ "$i" = 10 ] && t0=$(gui_ticks) && s0=$(date +%s.%N); done
else
  sleep 3; t0=$(gui_ticks); s0=$(date +%s.%N); sleep 30
fi
t1=$(gui_ticks); s1=$(date +%s.%N)
hz=$(getconf CLK_TCK)
echo "frames: $(cat /tmp/bench.json 2>/dev/null || echo 'no result')"
python3 - "$t0" "$t1" "$s0" "$s1" "$hz" "$ROUTE" <<'PY'
import sys
a, b = [list(map(int, x.split())) for x in sys.argv[1:3]]
s0, s1, hz, route = float(sys.argv[3]), float(sys.argv[4]), int(sys.argv[5]), sys.argv[6]
el = s1 - s0
pc = [(y - x) / hz / el * 100 for x, y in zip(a, b)]
print(f"GUI CPU, {route} tab open, {el:.0f} s: total {sum(pc):.2f} % of one core (spacelens-gui {pc[0]:.2f} %, WebKitWebProcess {pc[1]:.2f} %, network {pc[2]:.2f} %)")
PY
tail -n 15 /tmp/gui.log
EOS
d1=$(awk '{print $14+$15}' "/proc/$DP/stat")
echo "daemon CPU during the GUI run: $(python3 -c "print(round(($d1-$d0)/$hz, 2))") s"
# The daemon ends when its timeout expires.
wait "$TP" 2>/dev/null || true
