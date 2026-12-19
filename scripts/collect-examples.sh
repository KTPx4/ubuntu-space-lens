#!/usr/bin/env bash
# Collect REAL outputs for the docs from a data dir (default target/bench-host),
# masking the user's home path and name. Output: docs/examples/
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
S="$ROOT/target/release/slens"
export SLENS_DATA_DIR="${SLENS_DATA_DIR:-$ROOT/target/bench-host}" SLENS_SOCKET="${SLENS_SOCKET:-$ROOT/target/bench-host/none.sock}" NO_COLOR=1
EX="$ROOT/docs/examples"
mkdir -p "$EX"
U="$(id -un)"
mask() { sed -e "s|$SLENS_DATA_DIR|/home/user/.local/share/slens|g" -e "s|$HOME|/home/user|g" -e "s|/home/$U|/home/user|g" -e "s|\b$U\b|user|g"; }

# 1. A fresh agent session: overview -> biggest apps -> least recently used -> details.
cat > "$ROOT/target/dod3-steps.json" <<'J'
[{"tool": "get_overview"},
 {"tool": "top_space_users", "args": {"by": "total", "limit": 5, "apps_only": true}, "save": "top"},
 {"tool": "find_unused", "args": {"days": 90, "limit": 5}, "save": "unused"},
 {"tool": "get_app", "args": {"id": "$top.data.0.id", "fields": "id,display_name,total_human,size_on_disk,user_data_size,cache_size,last_used_at,last_used_source,last_used_note,data_paths"}},
 {"tool": "create_cleanup_plan", "args": {"target_bytes": "10G", "strategy": "safe"}, "save": "plan"},
 {"tool": "execute_plan", "args": {"plan_id": "$plan.id"}}]
J
rm -f "$ROOT/target/dod3.log"
python3 "$ROOT/tests/mcp_client.py" --log "$ROOT/target/dod3.log" --steps "$ROOT/target/dod3-steps.json" -- "$S" mcp --client fresh-agent > "$ROOT/target/dod3.json"
mask < "$ROOT/target/dod3.log" > "$EX/mcp-session.log"
python3 -c "import json;print(json.dumps(json.load(open('$ROOT/target/dod3.json'))['summary'], indent=1))" > "$EX/mcp-session-summary.json"

# 2. CLI JSON samples.
"$S" status --json | mask > "$EX/status.json"
"$S" summary --json | mask > "$EX/summary.json"
"$S" top --apps-only --limit 3 --json | mask > "$EX/top.json"
"$S" unused --days 90 --limit 3 --json | mask > "$EX/unused.json"
"$S" get apt:firefox --json | mask > "$EX/get-firefox.json"
"$S" reclaimable --json | mask > "$EX/reclaimable.json"
"$S" list --tag orphan --limit 3 --fields id,display_name,size_on_disk,tags --json | mask > "$EX/orphans.json"
python3 -c "import json;d=json.load(open('$ROOT/target/dod3.json'));print(json.dumps(d['saved']['plan'], indent=1))" | mask > "$EX/plan.json"
"$S" plan create uninstall apt:pop-desktop --json 2>/dev/null | mask > "$EX/refused-protected.json" || true
"$S" plan apply "$(python3 -c "import json;print(json.load(open('$ROOT/target/dod3.json'))['saved']['plan']['id'])")" --json 2>/dev/null | mask > "$EX/refused-not-approved.json" || true
"$S" snapshot | mask > "$EX/snapshot.md"
"$S" schema --kind openapi > "$ROOT/docs/openapi.json"
"$S" schema --kind mcp > "$EX/mcp-tools.json"
ls -la "$EX"
