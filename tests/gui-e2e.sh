#!/usr/bin/env bash
# End-to-end: AI agent creates a plan over MCP -> a human approves it in the GUI
# (real click via XTest in Xvfb) -> the agent executes it over MCP -> bytes freed
# are measured. Runs in the build container on a fixture root (nothing on the
# host is touched). Logs and screenshots go to target/gui-e2e/.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/target/gui-e2e"
rm -rf "$OUT" && mkdir -p "$OUT"
docker run --rm -i --user "$(id -u):$(id -g)" -e HOME=/tmp/home -v "$ROOT:/work" -w /work spacelens-build:2 bash -s <<'EOS' 2>&1 | tee "$OUT/run.log"
set -euo pipefail
OUT=/work/target/gui-e2e
S=/work/target/release/slens
export SLENS_ROOT=/tmp/fx XDG_RUNTIME_DIR=/tmp/xdg DISPLAY=:99 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
mkdir -p /tmp/home /tmp/xdg
$S dev-fixture /tmp/fx
$S refresh --scope all --wait -q
($S daemon --no-tracker > $OUT/daemon.log 2>&1 &)
for i in $(seq 1 50); do $S status --json | grep -q '"daemon_running": *true' && break; sleep 0.2; done
Xvfb :99 -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &

echo "== 1. AI agent inspects the machine and proposes a plan (MCP)"
cat > /tmp/steps1.json <<'J'
[{"tool": "get_overview"},
 {"tool": "list_reclaimable", "save": "rec"},
 {"tool": "create_cleanup_plan", "args": {"reclaim_ids": ["leftover:/.var/app/org.gone.App", "trash", "thumbnails"]}, "save": "plan"},
 {"tool": "execute_plan", "args": {"plan_id": "$plan.id"}}]
J
python3 /work/tests/mcp_client.py --log $OUT/mcp-session.log --steps /tmp/steps1.json -- $S mcp --scopes read,propose,execute --client e2e-agent > /tmp/r1.json
PLAN=$(python3 -c "import json;print(json.load(open('/tmp/r1.json'))['saved']['plan']['id'])")
python3 -c "import json;d=json.load(open('/tmp/r1.json'));print(json.dumps(d['summary']))"
EST=$(python3 -c "import json;print(json.load(open('/tmp/r1.json'))['saved']['plan']['est_bytes'])")
echo "plan $PLAN est_bytes=$EST (execute before approval was refused: $(python3 -c "import json;print(json.load(open('/tmp/r1.json'))['summary'][-1]['isError'])"))"

echo "== 2. Human approves it in the GUI"
rm -f /tmp/ready.json
SPACELENS_ROUTE=cleanup SPACELENS_READY_FILE=/tmp/ready.json timeout 40 dbus-run-session -- /work/target/release/spacelens-gui > $OUT/gui.log 2>&1 &
GPID=$!
for i in $(seq 1 150); do grep -q plan-pending /tmp/ready.json 2>/dev/null && break; sleep 0.2; done
python3 /work/scripts/screenshot.py /tmp/ready.json $OUT/1-plan-pending.png
python3 /work/scripts/xclick.py /tmp/ready.json approve
for i in $(seq 1 50); do grep -q plan-approved /tmp/ready.json 2>/dev/null && break; sleep 0.2; done
python3 /work/scripts/screenshot.py /tmp/ready.json $OUT/2-plan-approved.png
$S plan show $PLAN --json > /tmp/p.json
python3 -c "import json;p=json.load(open('/tmp/p.json'));a=p['approval'];assert p['status']=='approved' and a['via']=='gui', p['status'];print('approved via', a['via'], 'hash', a['hash'][:16])"

echo "== 3. AI agent executes the approved plan (MCP)"
cat > /tmp/steps2.json <<J
[{"tool": "execute_plan", "args": {"plan_id": "$PLAN"}, "save": "done"},
 {"tool": "get_status"}]
J
before=$(du -sb /tmp/fx/home/user/.var/app/org.gone.App /tmp/fx/home/user/.local/share/Trash /tmp/fx/home/user/.cache/thumbnails | awk '{s+=$1} END {print s}')
python3 /work/tests/mcp_client.py --log $OUT/mcp-session.log --steps /tmp/steps2.json -- $S mcp --scopes read,propose,execute --client e2e-agent > /tmp/r2.json
python3 - <<'P'
import json
d = json.load(open('/tmp/r2.json'))
p = d['saved']['done']
r = p['result']
print('status', p['status'], 'freed_bytes_measured', r['freed_bytes_measured'], 'freed_bytes_df', r['freed_bytes_df'])
for s in r['steps']:
    print('  step', s['id'], s['ok'], s['message'], s['freed_bytes'])
assert p['status'] == 'done' and r['freed_bytes_measured'] > 0
P
test ! -e /tmp/fx/home/user/.var/app/org.gone.App && echo "leftover data removed"
wait $GPID || true

echo "== 4. GUI shows the result"
rm -f /tmp/ready.json
SPACELENS_ROUTE=cleanup SPACELENS_READY_FILE=/tmp/ready.json timeout 20 dbus-run-session -- /work/target/release/spacelens-gui >> $OUT/gui.log 2>&1 &
GPID=$!
for i in $(seq 1 150); do grep -q plan-done /tmp/ready.json 2>/dev/null && break; sleep 0.2; done
sleep 1
python3 /work/scripts/screenshot.py /tmp/ready.json $OUT/3-plan-done.png
wait $GPID || true
echo "== audit log"
cut -c1-220 /tmp/fx/home/user/.local/share/slens/audit.log | grep -E "plan_|mcp:execute|mcp:create" 
echo "GUI E2E PASSED"
EOS
cp "$OUT"/*.png "$ROOT/docs/screenshots/" 2>/dev/null || true
