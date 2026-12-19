#!/usr/bin/env bash
# GUI benchmarks in Xvfb (software rendering = pessimistic):
#  - startup: process start -> first paint / all data rendered (5 runs)
#  - scroll: 5,000-row Apps list scrolled top to bottom, frame times
# Usage: scripts/gui-bench.sh <data-dir-with-slens.db>
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SRC="${1:?data dir with slens.db}"
DATA="$ROOT/target/bench-data"
mkdir -p "$DATA/config"
rm -f "$DATA"/slens.db*
sqlite3 "$SRC/slens.db" ".backup $DATA/slens.db"
cp "$SRC"/snapshot.* "$DATA/"
printf 'theme = "aurora"\nappearance = "dark"\nwallpaper_background = false\n' > "$DATA/config/config.toml"
docker run --rm -i --user "$(id -u):$(id -g)" -e HOME=/tmp/home -e SLENS_DATA_DIR=/work/target/bench-data -v "$ROOT:/work" -w /work spacelens-build:2 bash -s <<'EOS'
set -euo pipefail
export XDG_RUNTIME_DIR=/tmp/xdg DISPLAY=:99 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
mkdir -p /tmp/xdg /tmp/home
Xvfb :99 -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &
sleep 1
G=/work/target/release/spacelens-gui
for i in 1 2 3 4 5; do
  rm -f /tmp/ready.json
  SPACELENS_READY_FILE=/tmp/ready.json timeout 8 dbus-run-session -- $G > /tmp/start-$i.log 2>&1 &
  gp=$!
  wait $gp || true
  echo "startup run $i: $(grep -o 'ready stage=[^ ]* \(ms=[0-9]*\|[0-9]*ms-in-webview ms=[0-9]*\)' /tmp/start-$i.log | tr '\n' ' ')"
done
rm -f /tmp/bench.json
SPACELENS_BENCH=scroll SPACELENS_ROUTE=apps SPACELENS_BENCH_OUT=/tmp/bench.json timeout 40 dbus-run-session -- $G > /tmp/bench.log 2>&1 &
gp=$!
for i in $(seq 1 190); do [ -s /tmp/bench.json ] && break; sleep 0.2; done
echo "scroll: $(cat /tmp/bench.json 2>/dev/null || echo 'no result')"
wait $gp || true
EOS
