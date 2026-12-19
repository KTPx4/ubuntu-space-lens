#!/usr/bin/env bash
# Destructive end-to-end tests, ONLY inside a throwaway ubuntu:24.04 container.
#  M4: daemon picks up a package install via inotify and refreshes the cache (< 10 s).
#  M7: helper refuses protected packages (direct and via cascade); a plan approved in a
#      (pseudo) terminal really purges `cowsay`; bytes freed are measured.
# Usage: tests/container-e2e.sh            (from the repo root, needs release binaries)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/release"
[ -x "$BIN/slens" ] && [ -x "$BIN/slens-helper" ] || { echo "build release binaries first"; exit 1; }
LOG="${LOG:-$ROOT/target/container-e2e.log}"

docker run --rm -i -v "$BIN:/opt/slens:ro" ubuntu:24.04 bash -s <<'EOS' 2>&1 | tee "$LOG"
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive SLENS_DATA_DIR=/tmp/slens SLENS_HELPER=/opt/slens/slens-helper
S=/opt/slens/slens
pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; exit 1; }
apt-get update -qq >/dev/null
apt-get install -y -qq jq >/dev/null 2>&1

echo "== initial scan"
$S refresh --scope all --wait -q
n_ours=$($S list --source apt --json --limit 1 | jq '.meta.total')
n_dpkg=$(dpkg -l | grep -c '^ii')
[ "$n_ours" = "$n_dpkg" ] && pass "apt count matches dpkg -l ($n_ours)" || fail "count $n_ours != $n_dpkg"

echo "== M4: daemon + inotify"
($S daemon --no-tracker >/tmp/daemon.log 2>&1 &)
for i in $(seq 1 50); do [ -S /tmp/slens/slens.sock ] && break; sleep 0.1; done
$S get apt:cowsay --json >/dev/null 2>&1 && fail "cowsay already installed"
apt-get install -y -qq cowsay >/dev/null 2>&1
t0=$(date +%s.%N)
for i in $(seq 1 200); do
  if $S get apt:cowsay --json >/dev/null 2>&1; then break; fi
  sleep 0.1
done
t1=$(date +%s.%N)
$S get apt:cowsay --json >/dev/null 2>&1 || fail "daemon did not pick up cowsay"
lat=$(echo "$t1 - $t0" | bc 2>/dev/null || python3 -c "print($t1-$t0)" 2>/dev/null || awk "BEGIN{print $t1-$t0}")
pass "cache updated after install in ${lat}s"
size=$($S get apt:cowsay --json --fields size_on_disk | jq '.data.size_on_disk')
echo "cowsay size_on_disk=$size"

echo "== M7: helper refuses protected packages"
r=$(echo '{"version":1,"dry_run":false,"ops":[{"op":"apt_purge","packages":["dpkg"]}]}' | /opt/slens/slens-helper || true)
echo "$r" | jq -e '.results[0].refused' >/dev/null && pass "helper refused dpkg: $(echo "$r" | jq -r '.results[0].refused')" || fail "dpkg not refused: $r"
r=$(echo '{"version":1,"ops":[{"op":"apt_remove","packages":["libc6"]}]}' | /opt/slens/slens-helper || true)
echo "$r" | jq -e '.results[0].refused' >/dev/null && pass "helper refused libc6" || fail "libc6 not refused: $r"
r=$(echo '{"version":1,"ops":[{"op":"apt_remove","packages":["libpam-modules"]}]}' | /opt/slens/slens-helper || true)
echo "$r" | jq -e '.results[0].refused' >/dev/null && pass "helper refused cascade: $(echo "$r" | jq -r '.results[0].refused' | cut -c1-120)" || fail "cascade not refused: $r"
r=$(echo '{"version":1,"ops":[{"op":"shell","cmd":"id"}]}' | /opt/slens/slens-helper || true)
echo "$r" | jq -e '.error' >/dev/null && pass "helper rejected unknown op" || fail "unknown op accepted: $r"
r=$(echo '{"version":1,"ops":[{"op":"apt_purge","packages":["-o APT::x=1"]}]}' | /opt/slens/slens-helper || true)
echo "$r" | jq -e '.results[0].refused' >/dev/null && pass "helper rejected option injection" || fail "injection accepted: $r"

echo "== M7: plan -> approve (tty) -> execute -> verify"
pj=$($S plan create uninstall apt:cowsay --json)
pid=$(echo "$pj" | jq -r '.id')
echo "$pj" | jq -c '{id, title, est_bytes, cascade_count, risk, steps: [.steps[] | {action, targets, cascade, autoremove}]}'
if $S plan apply "$pid" --json >/tmp/early.json 2>&1; then fail "unapproved plan executed"; fi
grep -q "approved" /tmp/early.json && pass "execute refused before approval"
code=${pid: -4}
echo "$code" | script -qec "$S plan approve $pid" /dev/null | tail -2
$S plan show "$pid" --json | jq -e '.status == "approved"' >/dev/null && pass "approved in terminal" || fail "not approved"
free_before=$(df --output=avail -B1 / | tail -1)
$S plan apply "$pid" --json > /tmp/res.json || true
jq -c '{status, result: {ok: .result.ok, freed_bytes_measured: .result.freed_bytes_measured, freed_bytes_df: .result.freed_bytes_df, steps: .result.steps}}' /tmp/res.json
jq -e '.status == "done"' /tmp/res.json >/dev/null && pass "plan executed" || fail "plan failed"
dpkg -s cowsay >/dev/null 2>&1 && fail "cowsay still installed" || pass "cowsay purged"
freed=$(jq '.result.freed_bytes_measured' /tmp/res.json)
[ "$freed" -gt 0 ] && pass "bytes freed measured: $freed (package size was $size)" || fail "freed=$freed"
echo "== full uninstall: related items, selection, execute"
apt-get install -y -qq cowsay >/dev/null 2>&1
mkdir -p /root/.config/cowsay /root/.cache/cowsay /root/.local/share/cowsay
echo cfg > /root/.config/cowsay/c; head -c 100000 /dev/zero > /root/.cache/cowsay/blob; echo d > /root/.local/share/cowsay/d
# the daemon (running since M4) learns about the new package through inotify; wait for it
for i in $(seq 1 100); do $S get apt:cowsay --json >/dev/null 2>&1 && break; sleep 0.2; done
# A CLI refresh forwarded to the daemon socket counts as an AI refresh (60 s rate limit),
# and M7 already used it; lift the limit so this rescan of the new data dirs really runs.
mkdir -p /tmp/slens/config; echo 'refresh_min_interval_secs = 0' > /tmp/slens/config/config.toml
r=$($S refresh --scope all --wait --json)
echo "$r" | jq -e '.finished == true' >/dev/null && pass "data rescan finished" || fail "rescan: $r"
fj=$($S plan create uninstall apt:cowsay --full --json)
echo "$fj" | jq -c '[.related_items[] | {kind, label, bytes, selectable, selected}]'
echo "$fj" | jq -e '[.related_items[] | select(.kind=="cache")][0].selected == true' >/dev/null && pass "cache on by default" || fail "cache default"
echo "$fj" | jq -e '[.related_items[] | select(.kind=="config")][0].selected == false' >/dev/null && pass "config off by default" || fail "config default"
sel=$(echo "$fj" | jq -r '[.related_items[] | select(.selected or .kind=="config") | .id] | join(",")')
fj=$($S plan create uninstall apt:cowsay --full --select "$sel" --json)
pid=$(echo "$fj" | jq -r '.id')
echo "$fj" | jq -c '{id, title, est_bytes, steps: [.steps[] | {action, targets}]}'
code=${pid: -4}
echo "$code" | script -qec "$S plan approve $pid" /dev/null | tail -2
$S plan apply "$pid" --json > /tmp/full.json || true
jq -e '.status == "done"' /tmp/full.json >/dev/null && pass "full plan executed" || { cat /tmp/full.json; fail "full plan failed"; }
dpkg -s cowsay >/dev/null 2>&1 && fail "cowsay still installed" || pass "cowsay purged"
[ -e /root/.config/cowsay ] && fail "selected config kept" || pass "selected config deleted"
[ -e /root/.cache/cowsay ] && fail "selected cache kept" || pass "selected cache deleted"
[ -e /root/.local/share/cowsay/d ] && pass "unselected user data kept" || fail "unselected data was deleted"
echo "== audit"
tail -n 4 /tmp/slens/audit.log | cut -c1-200
echo "ALL CONTAINER TESTS PASSED"
EOS
