#!/usr/bin/env bash
# RAM stop plans end to end, ONLY inside a throwaway container that runs systemd
# (privileged + private cgroup namespace, so systemd manages just its own
# subtree). Every process stopped here is a dummy started by this script inside
# the container: a user unit, a user app scope, plain user processes and a
# system service. Checks:
#  - user unit and app scope stop via `systemctl --user stop` after a tty approval
#  - user process: SIGTERM; SIGTERM ignored -> failed, then a separate force plan
#  - refusals: PID 1, a root process, an ancestor of slens, dbus.service
#  - identity binding: exe changed after planning -> refused; pid reused with a
#    new start time (ns_last_pid) -> the new process is never signalled
#  - root helper `systemd_stop`: protected/invalid names refused, a dummy service stopped
# Usage: tests/ram-e2e.sh   (BIN=target/debug to use debug binaries)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$(cd "$ROOT/${BIN:-target/release}" && pwd)"
[ -x "$BIN/slens" ] && [ -x "$BIN/slens-helper" ] || { echo "build slens and slens-helper first"; exit 1; }
LOG="${LOG:-$ROOT/target/ram-e2e.log}"
IMG=spacelens-e2e-systemd:1
if ! docker image inspect "$IMG" >/dev/null 2>&1; then
  docker build -q -t "$IMG" - <<'DOCKER'
FROM ubuntu:24.04
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      systemd systemd-sysv dbus dbus-user-session jq procps util-linux >/dev/null && rm -rf /var/lib/apt/lists/*
CMD ["/sbin/init"]
DOCKER
fi
C="slens-ram-e2e-$$"
cleanup() { docker rm -f "$C" >/dev/null 2>&1 || true; }
trap cleanup EXIT
docker run -d --name "$C" --privileged --cgroupns=private --tmpfs /run --tmpfs /run/lock \
  -v "$BIN:/opt/slens:ro" "$IMG" >/dev/null
for _ in $(seq 1 100); do
  s=$(docker exec "$C" systemctl is-system-running 2>/dev/null || true)
  case "$s" in running|degraded) break ;; esac
  sleep 0.2
done

docker exec -i "$C" bash -s <<'EOS' 2>&1 | tee "$LOG"
set -euo pipefail
pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; exit 1; }
useradd -m -s /bin/bash tester
loginctl enable-linger tester
U=$(id -u tester)
for _ in $(seq 1 100); do [ -S /run/user/$U/bus ] && break; sleep 0.1; done
[ -S /run/user/$U/bus ] || fail "user manager did not start"
export SLENS_DATA_DIR=/tmp/slens-tester SLENS_HELPER=/opt/slens/slens-helper
# Run a command as tester with a user-manager environment.
T() { setpriv --reuid tester --regid tester --init-groups env HOME=/home/tester XDG_RUNTIME_DIR=/run/user/$U \
        DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$U/bus SLENS_DATA_DIR=$SLENS_DATA_DIR NO_COLOR=1 "$@"; }
S=/opt/slens/slens
approve() { local code=${1: -4}; echo "$code" | T script -qec "$S plan approve $1" /dev/null | tail -1; }
plan_id() { jq -r '.id'; }
alive() { kill -0 "$1" 2>/dev/null && [ "$(awk '{print $22}' /proc/$1/stat 2>/dev/null)" = "$2" ]; }
start_of() { awk '{print $22}' /proc/$1/stat; }

echo "== user unit and app scope"
T systemd-run --user --quiet --unit=e2edummy.service sleep 600
T systemd-run --user --quiet --scope --unit=app-e2e-sleeper-4242.scope sleep 600 &
for _ in $(seq 1 50); do T systemctl --user is-active -q app-e2e-sleeper-4242.scope && break; sleep 0.1; done
g=$(T $S ram --json --limit 500)
echo "$g" | jq -c '[.data.groups[] | select(.id|test("e2edummy|e2e-sleeper")) | {id, processes, stop_via, protected}]'
echo "$g" | jq -e '.data.groups[] | select(.id=="unit:e2edummy") | .stop_via=="unit"' >/dev/null && pass "dummy user unit listed, stop via unit" || fail "e2edummy group: $g"
echo "$g" | jq -e '.data.totals.used_bytes > 0' >/dev/null && pass "totals present"
p=$(T $S ram stop --group unit:e2edummy --group unit:app-e2e-sleeper --json)
id=$(echo "$p" | plan_id)
echo "$p" | jq -c '{id, kind, title, steps: [.steps[] | {action, targets}]}'
T $S plan apply "$id" --json >/tmp/early.json 2>&1 && fail "unapproved stop plan executed" || pass "execute refused before approval"
T systemctl --user is-active -q e2edummy.service && pass "unit still running before approval"
approve "$id"
T $S plan apply "$id" --json >/tmp/r.json || true
jq -c '{status, steps: [.result.steps[] | {ok, message}]}' /tmp/r.json
jq -e '.status=="done"' /tmp/r.json >/dev/null && pass "unit stop plan done" || fail "unit plan: $(cat /tmp/r.json)"
T systemctl --user is-active -q e2edummy.service && fail "e2edummy still active" || pass "e2edummy.service stopped"
T systemctl --user is-active -q app-e2e-sleeper-4242.scope && fail "scope still active" || pass "app scope stopped"

echo "== user process: SIGTERM"
T sleep 600 &
sleep 0.3
v=$(pgrep -u tester -n -x sleep)
vs=$(start_of "$v")
id=$(T $S ram stop --pid "$v" --json | plan_id)
approve "$id"
T $S plan apply "$id" --json >/tmp/r.json || true
jq -e '.status=="done"' /tmp/r.json >/dev/null && pass "process stop done: $(jq -r '.result.steps[0].message' /tmp/r.json)" || fail "$(cat /tmp/r.json)"
alive "$v" "$vs" && fail "sleep $v still alive" || pass "sleep $v stopped"

echo "== SIGTERM ignored -> failed, then force is a separate plan"
T sh -c "trap '' TERM; while :; do sleep 1; done" &
sleep 0.5
v=$(pgrep -u tester -n -x sh)
vs=$(start_of "$v")
id=$(T $S ram stop --pid "$v" --json | plan_id)
approve "$id"
T $S plan apply "$id" --json >/tmp/r.json || true
jq -e '.status=="failed"' /tmp/r.json >/dev/null && pass "stop reported: $(jq -r '.result.steps[0].message' /tmp/r.json | cut -c1-120)" || fail "$(cat /tmp/r.json)"
alive "$v" "$vs" && pass "TERM-ignoring process still alive" || fail "process died on SIGTERM"
fp=$(T $S ram stop --pid "$v" --force --json)
echo "$fp" | jq -e '.steps[0].action=="kill_processes"' >/dev/null && pass "force plan uses SIGKILL step" || fail "$fp"
id=$(echo "$fp" | plan_id)
approve "$id"
T $S plan apply "$id" --json >/tmp/r.json || true
jq -e '.status=="done"' /tmp/r.json >/dev/null && pass "force plan done" || fail "$(cat /tmp/r.json)"
alive "$v" "$vs" && fail "still alive after SIGKILL" || pass "killed"
pkill -u tester -x sleep || true

echo "== refusals (exit 4 = refused)"
sleep 600 &
rootsleep=$!
set +e
T $S ram stop --pid 1 --json >/tmp/x.json; c1=$?
T $S ram stop --pid "$rootsleep" --json >/tmp/x2.json; c2=$?
T bash -c '/opt/slens/slens ram stop --pid $$ --json; exit $?' >/tmp/x3.json; c3=$?
T $S ram stop --unit dbus.service --json >/tmp/x4.json; c4=$?
set -e
[ "$c1" = 4 ] && pass "PID 1 refused: $(jq -r '.reasons[0]' /tmp/x.json)" || fail "pid 1: $c1 $(cat /tmp/x.json)"
[ "$c2" = 4 ] && pass "root process refused: $(jq -r '.reasons[0]' /tmp/x2.json)" || fail "root proc: $c2 $(cat /tmp/x2.json)"
[ "$c3" = 4 ] && pass "ancestor of slens refused: $(jq -r '.reasons[0]' /tmp/x3.json)" || fail "ancestor: $c3 $(cat /tmp/x3.json)"
[ "$c4" = 4 ] && pass "dbus.service refused: $(jq -r '.reasons[0]' /tmp/x4.json)" || fail "dbus: $c4 $(cat /tmp/x4.json)"
kill "$rootsleep"

echo "== identity: exe changed after planning"
T sh -c 'sleep 2; exec sleep 600' &
sleep 0.3
v=$(pgrep -u tester -n -x sh)
id=$(T $S ram stop --pid "$v" --json | plan_id)
sleep 2.5
[ "$(readlink /proc/$v/exe)" = /usr/bin/sleep ] || fail "exec did not happen"
approve "$id"
T $S plan apply "$id" --json >/tmp/r.json || true
jq -e '.status=="failed"' /tmp/r.json >/dev/null && pass "refused: $(jq -r '.result.steps[0].message' /tmp/r.json)" || fail "$(cat /tmp/r.json)"
kill -0 "$v" && pass "process with the new exe was not signalled"
kill "$v"

echo "== identity: pid reused with a new start time"
ok=0
for attempt in 1 2 3; do
  T sleep 600 &
  sleep 0.3
  v=$(pgrep -u tester -n -x sleep)
  vs=$(start_of "$v")
  id=$(T $S ram stop --pid "$v" --json | plan_id)
  kill "$v"; sleep 0.3
  sleep 1   # the new process gets a later start time (clock ticks)
  echo $((v - 1)) > /proc/sys/kernel/ns_last_pid
  setpriv --reuid tester --regid tester --init-groups sleep 600 &
  n=$!
  sleep 0.2
  if [ "$n" = "$v" ]; then ok=1; break; fi
  kill "$n" 2>/dev/null || true
done
[ "$ok" = 1 ] || fail "could not reuse pid $v"
ns=$(start_of "$n")
[ "$ns" != "$vs" ] && pass "pid $v reused (start time $vs -> $ns)"
approve "$id"
T $S plan apply "$id" --json >/tmp/r.json || true
echo "result: $(jq -c '{status, msg: .result.steps[0].message}' /tmp/r.json)"
alive "$n" "$ns" && pass "new process with the reused pid was not signalled" || fail "reused pid was signalled"
kill "$n"

echo "== root helper systemd_stop"
# (a unit named slens* is protected, see the first run of this script)
H=/opt/slens/slens-helper
systemd-run --quiet --unit=e2edummysys.service sleep 600
r=$(echo '{"version":1,"ops":[{"op":"systemd_stop","units":["dbus.service"]}]}' | $H || true)
echo "$r" | jq -e '.results[0].refused' >/dev/null && pass "helper refused dbus.service: $(echo "$r" | jq -r '.results[0].refused')" || fail "$r"
for bad in 'a;b.service' '-x.service' 'foo.scope' 'user@1000.service' 'slens.service'; do
  r=$(jq -nc --arg u "$bad" '{version:1, ops:[{op:"systemd_stop", units:[$u]}]}' | $H || true)
  echo "$r" | jq -e '.results[0].refused' >/dev/null && pass "helper refused '$bad'" || fail "'$bad' accepted: $r"
done
r=$(echo '{"version":1,"dry_run":true,"ops":[{"op":"systemd_stop","units":["e2edummysys.service"]}]}' | $H)
echo "$r" | jq -e '.ok and (.results[0].stdout_tail|test("would run systemctl stop"))' >/dev/null && pass "helper dry run" || fail "$r"
systemctl is-active -q e2edummysys.service || fail "dry run stopped the service"
r=$(echo '{"version":1,"ops":[{"op":"systemd_stop","units":["e2edummysys.service"]}]}' | $H)
echo "$r" | jq -e '.ok' >/dev/null && pass "helper stopped e2edummysys.service" || fail "$r"
systemctl is-active -q e2edummysys.service && fail "e2edummysys still active" || pass "e2edummysys.service inactive"
echo "ALL RAM E2E TESTS PASSED"
EOS
