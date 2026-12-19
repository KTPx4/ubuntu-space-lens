#!/usr/bin/env bash
# Runs inside the build container (see gui-flags-bench.sh).
set -euo pipefail
export XDG_RUNTIME_DIR=/tmp/xdg DISPLAY=:99 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
mkdir -p /tmp/xdg /tmp/home
Xvfb :99 -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &
sleep 1
IFS=';' read -ra SETS <<< "$FLAGSETS"
for fl in "${SETS[@]}"; do
  rm -f /tmp/bench.json
  SPACELENS_FLAGS="$fl" SPACELENS_BENCH=scroll SPACELENS_ROUTE=apps SPACELENS_BENCH_OUT=/tmp/bench.json \
    timeout 30 dbus-run-session -- /work/target/release/spacelens-gui > /tmp/b.log 2>&1 &
  gp=$!
  for _ in $(seq 1 140); do [ -s /tmp/bench.json ] && break; sleep 0.2; done
  res=$(python3 -c "import json;d=json.load(open('/tmp/bench.json'));print('p50',d['p50_ms'],'p95',d['p95_ms'],'frames',d['frames'])" 2>/dev/null || echo none)
  echo "[$fl] $res"
  wait "$gp" || true
done
