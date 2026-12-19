#!/usr/bin/env bash
# Benchmarks on THIS machine (read-only: scans and queries only).
# Uses a separate data dir (target/bench-host) so the real cache is untouched.
# Results: target/bench/results.md (+ raw hyperfine JSON).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
S="$ROOT/target/release/slens"
OUT="$ROOT/target/bench"
mkdir -p "$OUT" "$ROOT/target/tools"
HF="$ROOT/target/tools/hyperfine"
if [ ! -x "$HF" ]; then
  id=$(docker create spacelens-build:2)
  docker cp "$id:/usr/bin/hyperfine" "$HF"
  docker rm "$id" >/dev/null
fi
export SLENS_DATA_DIR="$ROOT/target/bench-host" SLENS_SOCKET="$ROOT/target/bench-host/none.sock" NO_COLOR=1
rm -rf "$SLENS_DATA_DIR"
mkdir -p "$SLENS_DATA_DIR"
R="$OUT/results.md"
: > "$R"
md() { echo "$*" >> "$R"; }

md "## Run $(date -Iseconds) ($(nproc) threads, $(free -g | awk '/Mem:/{print $2}') GiB RAM, kernel $(uname -r))"
md ""
echo "== first full scan (fresh DB, page cache warm from earlier runs)"
/usr/bin/time -f '%e s, max RSS %M kB' -o "$OUT/full.time" "$S" refresh --scope all --wait --direct --full --json > "$OUT/full.json" 2>/dev/null
md "### First full scan (scope all, fresh database)"
md '```json'
python3 -c "import json;d=json.load(open('$OUT/full.json'));print(json.dumps({k:d[k] for k in ['duration_ms','phase1_ms','sizes_ms','dirs_ms','updates_ms','apps','measured','files_statted','user_dirs','updates']}))" >> "$R"
md '```'
md "wall/RSS (includes child processes such as \`apt list\`): $(cat "$OUT/full.time")"
md ""

echo "== scans with hyperfine"
"$HF" -N --warmup 1 --runs 10 --export-json "$OUT/scan.json" --export-markdown "$OUT/scan.md" \
  -n "refresh apps (incremental, nothing changed)" "$S refresh --scope apps --wait --direct -q" \
  -n "refresh dirs (user data re-measured)" "$S refresh --scope dirs --wait --direct -q" >/dev/null
md "### Scans (hyperfine, 10 runs)"
cat "$OUT/scan.md" >> "$R"
md ""

echo "== queries"
"$HF" -N --warmup 3 --runs 30 --export-json "$OUT/query.json" --export-markdown "$OUT/query.md" \
  -n "slens status --json" "$S status --json" \
  -n "slens summary --json" "$S summary --json" \
  -n "slens list --limit 50 --json" "$S list --limit 50 --json" \
  -n "slens top --apps-only --limit 10 --json" "$S top --apps-only --limit 10 --json" \
  -n "slens unused --days 90 --json" "$S unused --days 90 --json" \
  -n "slens get apt:firefox --json" "$S get apt:firefox --json" \
  -n "slens snapshot" "$S snapshot" >/dev/null
md "### Cache queries, CLI process start included (hyperfine, 30 runs)"
cat "$OUT/query.md" >> "$R"
md ""

echo "== MCP"
cat > "$OUT/mcp-steps.json" <<'J'
[{"tool":"get_overview"},{"tool":"get_status"},{"tool":"top_space_users","args":{"limit":10,"apps_only":true}},
 {"tool":"find_unused","args":{"days":90,"limit":10}},{"tool":"list_reclaimable"},{"tool":"get_app","args":{"id":"apt:firefox"}},
 {"tool":"list_apps","args":{"tag":"gui-app","limit":20}},{"tool":"create_cleanup_plan","args":{"target_bytes":"5G","strategy":"safe"}}]
J
: > "$OUT/mcp-bench.log"
python3 "$ROOT/tests/mcp_client.py" --log "$OUT/mcp-bench.log" --steps "$OUT/mcp-steps.json" -- "$S" mcp --client bench > "$OUT/mcp.json"
md "### MCP tool calls (stdio round trip measured by the client)"
md "| call | ms | result chars |"
md "|---|---:|---:|"
python3 -c "
import json
for s in json.load(open('$OUT/mcp.json'))['summary']:
    print(f\"| {s['call']} | {s['ms']} | {s.get('text_chars', '')} |\")" >> "$R"
md ""

echo "== snapshot size"
tok=$(python3 -c "import sys;t=open('$SLENS_DATA_DIR/snapshot.md').read();print(len(t), (len(t)+3)//4)")
md "### snapshot.md: $tok (characters, estimated tokens at 4 chars/token)"
md ""

echo "== daemon idle (tracker on)"
timeout 75 "$S" daemon > "$OUT/daemon.log" 2>&1 &
sleep 2
DP=$(pgrep -n -f "slens daemon" || true)
sleep 13
rss15=$(awk '/VmRSS/{print $2}' /proc/$DP/status)
t0=$(awk '{print $14+$15}' /proc/$DP/stat)
sleep 45
t1=$(awk '{print $14+$15}' /proc/$DP/stat)
rss60=$(awk '/VmRSS/{print $2}' /proc/$DP/status)
hz=$(getconf CLK_TCK)
cpu=$(python3 -c "print(round(($t1-$t0)/$hz/45*100, 3))")
seen=$(sqlite3 "$SLENS_DATA_DIR/slens.db" "select count(*) from usage" 2>/dev/null || echo 0)
md "### Daemon idle (tracker polling /proc every 3 s)"
md "| metric | value |"
md "|---|---:|"
md "| VmRSS after 15 s | ${rss15} kB |"
md "| VmRSS after 60 s | ${rss60} kB |"
md "| CPU over 45 s idle | ${cpu} % of one core |"
md "| apps seen by tracker | ${seen} |"
md ""
wait || true
echo "== RAM view"
md "### RAM view (scripts/bench-ram.sh)"
SLENS_BIN="$S" "$ROOT/scripts/bench-ram.sh" "$SLENS_DATA_DIR" >> "$R"
echo "results in $R"
cat "$R"
