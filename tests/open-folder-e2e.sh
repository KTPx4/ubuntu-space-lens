#!/usr/bin/env bash
# `slens open` must show the folder through org.freedesktop.FileManager1 and must never start
# a disk analyser (baobab) even when it is the inode/directory default.
# Runs in the build container on a fixture root with a private session bus (dbus-run-session);
# the fake file manager is a python3-gi service that logs every call.
# Needs target/release/slens (or SLENS_BIN=target/debug/slens). Usage: tests/open-folder-e2e.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${SLENS_BIN:-target/release/slens}"
[ -x "$ROOT/$BIN" ] || { echo "build $BIN first"; exit 1; }
docker run --rm -i --user "$(id -u):$(id -g)" -e HOME=/tmp/home -e S="/work/$BIN" -v "$ROOT:/work:ro" -w /tmp spacelens-build:2 \
  dbus-run-session -- bash -s <<'EOS' 2>&1 | tee "${LOG:-/tmp/open-folder-e2e.log}"
set -euo pipefail
pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; exit 1; }
mkdir -p /tmp/home/.config /tmp/bin /tmp/xdg
export SLENS_ROOT=/tmp/fx XDG_RUNTIME_DIR=/tmp/xdg SLENS_DATA_DIR=/tmp/slens-data
export XDG_DATA_HOME=/tmp/home/.local/share XDG_CONFIG_HOME=/tmp/home/.config
$S dev-fixture /tmp/fx >/dev/null
$S refresh --scope all --wait -q
# An app whose folder exists (the fixture has several).
APP=""
for id in $($S list --json --limit 200 | jq -r '.data[].id'); do
  if $S open "$id" --dry-run >/dev/null 2>&1; then APP=$id; break; fi
done
[ -n "$APP" ] || fail "no fixture app with an openable folder"
echo "app: $APP"

# Fake analyser and fake file manager on PATH: each leaves a marker when started.
for b in baobab nautilus; do
  printf '#!/bin/sh\necho "%s $*" >> /tmp/launched\n' "$b" > /tmp/bin/$b; chmod +x /tmp/bin/$b
done
# baobab is the inode/directory default (as on the user's machine).
mkdir -p /tmp/home/.local/share/applications
printf '[Desktop Entry]\nType=Application\nName=Disk Usage Analyzer\nExec=baobab %%U\nMimeType=inode/directory;\n' > /tmp/home/.local/share/applications/org.gnome.baobab.desktop
printf '[Default Applications]\ninode/directory=org.gnome.baobab.desktop\n' > /tmp/home/.config/mimeapps.list
export PATH=/tmp/bin:$PATH
: > /tmp/launched

echo "== 1. no FileManager1 on the bus: fallback must pick nautilus, never baobab"
$S open "$APP" >/dev/null 2>&1 || true
sleep 1
grep -q '^nautilus' /tmp/launched && pass "fallback started nautilus" || fail "nautilus not started: $(cat /tmp/launched)"
grep -q baobab /tmp/launched && fail "baobab was started" || pass "baobab not started"

echo "== 1b. analyser first in mimeinfo.cache, CosmicFiles second: CosmicFiles, and xdg-mime is never asked"
# A fake xdg-mime that would answer baobab; it must not be called.
printf '#!/bin/sh\necho "xdg-mime $*" >> /tmp/launched\necho org.gnome.baobab.desktop\n' > /tmp/bin/xdg-mime
printf '#!/bin/sh\necho "cosmic-files $*" >> /tmp/launched\n' > /tmp/bin/cosmic-files
chmod +x /tmp/bin/xdg-mime /tmp/bin/cosmic-files
mkdir -p /tmp/share/applications
printf '[MIME Cache]\ninode/directory=org.gnome.baobab.desktop;com.system76.CosmicFiles.desktop;\n' > /tmp/share/applications/mimeinfo.cache
printf '[Desktop Entry]\nType=Application\nName=Files\nTryExec=cosmic-files\nExec=cosmic-files %%U\nMimeType=inode/directory;\n' \
  > /tmp/share/applications/com.system76.CosmicFiles.desktop
: > /tmp/launched
XDG_DATA_DIRS=/tmp/share:/usr/share XDG_CURRENT_DESKTOP=COSMIC $S open "$APP" >/dev/null 2>&1 || fail "slens open failed"
sleep 1
grep -q '^cosmic-files /' /tmp/launched && pass "CosmicFiles started" || fail "CosmicFiles not started: $(cat /tmp/launched)"
grep -Eq '^(baobab|nautilus|xdg-mime)' /tmp/launched && fail "wrong program: $(cat /tmp/launched)" || pass "no baobab, no xdg-mime"
rm -f /tmp/bin/cosmic-files /tmp/bin/xdg-mime

echo "== 2. fake FileManager1 on the bus: the call goes over D-Bus, nothing is launched"
: > /tmp/launched; : > /tmp/fm1.log
python3 - <<'PY' &
import sys
from gi.repository import Gio, GLib
XML = """<node><interface name="org.freedesktop.FileManager1">
<method name="ShowFolders"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>
<method name="ShowItems"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>"""
def call(conn, sender, path, iface, method, params, inv):
    open("/tmp/fm1.log", "a").write(f"{method} {params.unpack()}\n")
    inv.return_value(None)
def acquired(conn, name):
    conn.register_object("/org/freedesktop/FileManager1", Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], call, None, None)
    open("/tmp/fm1.ready", "w").write("1")
Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.FileManager1", Gio.BusNameOwnerFlags.NONE, acquired, None, None)
GLib.timeout_add_seconds(25, lambda: sys.exit(0))
GLib.MainLoop().run()
PY
for i in $(seq 1 50); do [ -e /tmp/fm1.ready ] && break; sleep 0.2; done
$S open "$APP" >/dev/null 2>&1 || fail "slens open failed with FileManager1 present"
sleep 1
cat /tmp/fm1.log
grep -Eq '^Show(Folders|Items) ' /tmp/fm1.log && pass "FileManager1 received the request" || fail "no FileManager1 call"
[ -s /tmp/launched ] && fail "something was launched: $(cat /tmp/launched)" || pass "no process launched (baobab included)"
echo "OPEN FOLDER E2E PASSED"
EOS
