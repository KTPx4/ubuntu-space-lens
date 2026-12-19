#!/usr/bin/env bash
# Destructive end-to-end test of the Dev tab, ONLY inside a throwaway container.
# A user `dev` gets fake projects for several stacks plus traps (git-tracked and
# not-ignored folders, a root-owned Docker build, a running process, a symlink,
# a packaged Electron app). SpaceLens scans them, a plan approved in a (pseudo)
# terminal deletes exactly the chosen folders, and folders that change after
# approval (symlink swap, new process, root-owned files) are refused at execution.
# Usage: tests/dev-e2e.sh [bin dir]   (default target/debug; needs the `slens` binary)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$(cd "${1:-$ROOT/target/debug}" && pwd)"
[ -x "$BIN/slens" ] || { echo "build slens first (cargo build -p slens-cli)"; exit 1; }
IMAGE="${SLENS_BUILD_IMAGE:-spacelens-build:2}"
LOG="${LOG:-$ROOT/target/dev-e2e.log}"

docker run --rm -i --user 0 -v "$BIN:/opt/slens:ro" "$IMAGE" bash -s <<'EOS' 2>&1 | tee "$LOG"
set -euo pipefail
pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; exit 1; }
id dev >/dev/null 2>&1 || useradd -m -s /bin/bash dev
H=/home/dev
as_dev() { runuser -u dev -- env HOME=$H PATH=/opt/slens:/usr/bin:/bin NO_COLOR=1 "$@"; }
S="as_dev /opt/slens/slens"
mk() { as_dev mkdir -p "$(dirname "$1")"; as_dev sh -c "head -c ${2:-1000} /dev/urandom > '$1'"; }

echo "== projects"
mk $H/code/web/package.json 10; mk $H/code/web/package-lock.json 10
mk $H/code/web/node_modules/lib/index.js 300000; mk $H/code/web/dist/app.js 20000
mk $H/code/rs/Cargo.toml 10; mk $H/code/rs/target/debug/app 400000; mk $H/code/rs/target/CACHEDIR.TAG 10
mk $H/code/rs/src/main.rs 100
mk $H/code/py/pyproject.toml 10; mk $H/code/py/.venv/pyvenv.cfg 10; mk $H/code/py/.venv/lib/x.py 50000
mk $H/code/py/pkg/__pycache__/m.cpython-312.pyc 3000; mk $H/code/py/pkg/m.py 100
mk $H/code/repo/package.json 10; mk $H/code/repo/package-lock.json 10; mk $H/code/repo/node_modules/x/i.js 1000
mk $H/code/repo/dist/lib.js 1000; mk $H/code/repo/build/out.js 70000; mk $H/code/repo/sub/package.json 10
mk $H/code/repo/sub/dist/new.js 1000
as_dev sh -c "cd $H/code/repo && printf '/build/\n/node_modules/\n' > .gitignore && git init -q && git add package.json dist/lib.js .gitignore"
mk $H/code/docker/package.json 10; mk $H/code/docker/package-lock.json 10
mkdir -p $H/code/docker/node_modules/pkg && head -c 5000 /dev/urandom > $H/code/docker/node_modules/pkg/a.js   # as root
mk $H/code/busy/Cargo.toml 10; mk $H/code/busy/target/debug/app 1000
mk $H/code/link/package.json 10; mk $H/code/link/package-lock.json 10; mk $H/precious/keep.txt 1000
as_dev ln -s $H/precious $H/code/link/node_modules
mk $H/code/swap/package.json 10; mk $H/code/swap/package-lock.json 10; mk $H/code/swap/node_modules/a.js 2000
mk $H/code/late/Cargo.toml 10; mk $H/code/late/target/x 2000
mk $H/code/late2/package.json 10; mk $H/code/late2/yarn.lock 10; mk $H/code/late2/node_modules/a.js 2000
mk $H/Apps/Tool/chrome-sandbox 10; mk $H/Apps/Tool/resources/app/package.json 10
mk $H/Apps/Tool/resources/app/package-lock.json 10; mk $H/Apps/Tool/resources/app/node_modules/x.js 9000
find $H/code $H/Apps -exec touch -h -d '3 days ago' {} +
mk $H/code/fresh/package.json 10; mk $H/code/fresh/package-lock.json 10; mk $H/code/fresh/node_modules/a.js 1000
as_dev sh -c "cd $H/code/busy/target && exec sleep 600" & sleep 0.3

echo "== scan"
$S refresh --scope dev --wait -q
$S dev list --json > /tmp/l.json
art() { jq -c --arg p "$H/$1" '[.data.projects[].artifacts[] | select(.path == $p)][0]' /tmp/l.json; }
proj() { jq -c --arg p "$H/$1" '[.data.projects[] | select(.path == $p)][0]' /tmp/l.json; }
n=$(jq '.data.projects_total' /tmp/l.json); echo "projects: $n"
[ "$(art code/web/node_modules | jq .default_selected)" = true ] && pass "web/node_modules selected by default" || fail "web nm: $(art code/web/node_modules)"
[ "$(art code/web/dist | jq -r .blocked)" = no_git ] && pass "dist outside git kept (no_git)" || fail "web dist: $(art code/web/dist)"
[ "$(art code/repo/dist | jq -r .blocked)" = tracked ] && pass "git-tracked dist kept" || fail "repo dist: $(art code/repo/dist)"
[ "$(art code/repo/sub/dist | jq -r .blocked)" = not_ignored ] && pass "dist not in .gitignore kept" || fail "sub dist: $(art code/repo/sub/dist)"
[ "$(art code/repo/build | jq -c '[.deletable, .confidence, .default_selected]')" = '[true,"medium",false]' ] && pass "ignored build deletable, not default" || fail "repo build: $(art code/repo/build)"
[ "$(art code/docker/node_modules | jq -r .blocked)" = owner ] && pass "root-owned node_modules kept" || fail "docker: $(art code/docker/node_modules)"
[ "$(art code/busy/target | jq -r .blocked)" = in_use ] && pass "target with a running process kept" || fail "busy: $(art code/busy/target)"
[ "$(art code/link/node_modules)" = null ] && pass "symlinked node_modules ignored" || fail "link found"
[ "$(proj Apps/Tool/resources/app)" = null ] && pass "packaged Electron app skipped" || fail "app found"
[ "$(proj code/fresh | jq .active)" = true ] && [ "$(art code/fresh/node_modules | jq .default_selected)" = false ] && pass "fresh project active, not selected" || fail "fresh: $(proj code/fresh)"
[ "$(jq -r '[.data.projects[].artifacts[] | select(.name == "__pycache__")][0].path_count' /tmp/l.json)" = 1 ] && pass "__pycache__ aggregated" || fail "pycache"

approve() {  # $1 = plan id
  local code=${1: -4}
  echo "$code" | runuser -u dev -- env HOME=$H PATH=/opt/slens:/usr/bin:/bin script -qec "/opt/slens/slens plan approve $1" /dev/null | tail -1
  $S plan show "$1" --json | jq -e '.status == "approved"' >/dev/null || fail "not approved: $1"
}
pid_of() { jq -r --arg p "$H/$1" '.data.projects[] | select(.path == $p) | .id' /tmp/l.json; }
aid_of() { jq -r --arg p "$H/$1" '.data.projects[].artifacts[] | select(.path == $p) | .id' /tmp/l.json; }

echo "== plan: default folders of web, rs, py"
p=$($S dev clean "$(pid_of code/web)" "$(pid_of code/rs)" "$(pid_of code/py)" --json)
id=$(echo "$p" | jq -r .id)
echo "$p" | jq -c '{id, kind, est_bytes, steps: [.steps[] | {action, paths: [.paths[].path]}]}'
$S plan apply "$id" --json >/dev/null 2>&1 && fail "executed before approval" || pass "refused before approval"
approve "$id"
$S plan apply "$id" --json > /tmp/r.json || true
jq -c '{status, freed: .result.freed_bytes_measured, steps: [.result.steps[] | {ok, message}]}' /tmp/r.json
[ "$(jq -r .status /tmp/r.json)" = done ] && pass "plan done" || fail "plan status $(jq -r .status /tmp/r.json)"
for d in code/web/node_modules code/rs/target code/py/.venv code/py/pkg/__pycache__; do [ ! -e "$H/$d" ] || fail "$d still there"; done
pass "node_modules, target, .venv, __pycache__ deleted"
for f in code/web/dist/app.js code/web/package.json code/rs/src/main.rs code/py/pkg/m.py; do [ -e "$H/$f" ] || fail "$f was deleted"; done
pass "sources, dist and project files kept"
[ "$(jq '.result.freed_bytes_measured' /tmp/r.json)" -ge 700000 ] && pass "freed $(jq '.result.freed_bytes_measured' /tmp/r.json) bytes (measured)" || fail "freed too little"

echo "== plan: medium folder with .gitignore proof"
id=$($S dev clean --artifacts "$(aid_of code/repo/build)" --json | jq -r .id)
approve "$id"; $S plan apply "$id" --json > /tmp/r.json || true
[ "$(jq -r .status /tmp/r.json)" = done ] && [ ! -e $H/code/repo/build ] && [ -e $H/code/repo/dist/lib.js ] && pass "ignored build deleted, tracked dist kept" || fail "$(cat /tmp/r.json)"

echo "== refused at plan time"
c=0; $S dev clean --artifacts "$(aid_of code/docker/node_modules)" --json >/tmp/e.json 2>&1 || c=$?
[ "$c" = 2 ] && pass "root-owned folder refused at plan time" || fail "exit $c $(cat /tmp/e.json)"

echo "== changed after approval: refused at execution"
id1=$($S dev clean --artifacts "$(aid_of code/swap/node_modules)" --json | jq -r .id)
id2=$($S dev clean --artifacts "$(aid_of code/late/target)" --json | jq -r .id)
id3=$($S dev clean --artifacts "$(aid_of code/late2/node_modules)" --json | jq -r .id)
approve "$id1"; approve "$id2"; approve "$id3"
as_dev sh -c "rm -rf $H/code/swap/node_modules && ln -s $H/precious $H/code/swap/node_modules"
as_dev sh -c "cd $H/code/late/target && exec sleep 600" & sleep 0.3
mkdir $H/code/late2/node_modules/root-made && touch $H/code/late2/node_modules/root-made/x   # as root
for i in "$id1" "$id2" "$id3"; do
  $S plan apply "$i" --json > /tmp/r.json || true
  echo "  $(jq -c '{status, msg: .result.steps[0].message}' /tmp/r.json)"
  [ "$(jq -r .status /tmp/r.json)" = failed ] || fail "plan $i was not refused"
done
[ -e $H/precious/keep.txt ] && pass "symlink swap refused, target kept"
[ -e $H/code/late/target/x ] && pass "process started after approval: refused"
[ -e $H/code/late2/node_modules/a.js ] && pass "root-owned files added after approval: refused, nothing deleted"

echo "== MCP"
out=$(printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_dev_projects","arguments":{"limit":3}}}' | $S mcp --scopes read)
echo "$out" | tail -1 | jq -e '.result.structuredContent.data.projects | length == 3' >/dev/null && pass "MCP list_dev_projects" || fail "MCP: $out"
kill %1 %2 2>/dev/null || true
echo "ALL DEV E2E PASSED"
EOS
grep -q "ALL DEV E2E PASSED" "$LOG"
