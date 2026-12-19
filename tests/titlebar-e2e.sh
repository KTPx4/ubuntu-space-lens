#!/usr/bin/env bash
# Custom title bar (decorations: false) under a real window manager: drag, minimize, maximize,
# double-click maximize, edge resize and close, driven with XTest (xdotool) in Xvfb + openbox.
# Runs in a throwaway root container (installs openbox/xdotool with apt; needs network).
# Needs target/release/spacelens-gui. Usage: tests/titlebar-e2e.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
[ -x "$ROOT/target/release/spacelens-gui" ] || { echo "build the GUI first (make gui)"; exit 1; }
docker run --rm -i -e WM="${WM:-openbox}" -v "$ROOT:/work:ro" -w /tmp spacelens-build:2 bash -s <<'EOS' 2>&1 | tee "${LOG:-/tmp/titlebar-e2e.log}"
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq "$WM" xdotool x11-utils wmctrl >/dev/null 2>&1
export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/xdg DISPLAY=:99 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
export SLENS_ROOT=/tmp/fx SLENS_DATA_DIR=/tmp/slens-data
mkdir -p /tmp/home /tmp/xdg; chmod 700 /tmp/xdg
S=/work/target/release/slens
$S dev-fixture /tmp/fx >/dev/null
$S refresh --scope all --wait -q
Xvfb :99 -screen 0 2600x1600x24 -nolisten tcp >/dev/null 2>&1 &
sleep 1
$WM >/tmp/wm.log 2>&1 &
sleep 1
rm -f /tmp/ready.json
SPACELENS_ROUTE=cleanup SPACELENS_READY_FILE=/tmp/ready.json dbus-run-session -- /work/target/release/spacelens-gui >/tmp/gui.log 2>&1 &
for i in $(seq 1 200); do grep -q tb-close /tmp/ready.json 2>/dev/null && break; sleep 0.2; done
grep -q tb-close /tmp/ready.json || { cat /tmp/gui.log; echo "FAIL: GUI did not become ready"; exit 1; }
sleep 1
python3 - <<'PY'
import json, re, subprocess, sys, time

def sh(*a):
    return subprocess.run(a, capture_output=True, text=True).stdout

def fail(m):
    print("FAIL:", m); sys.exit(1)

def ok(m):
    print("PASS:", m)

rects = json.load(open("/tmp/ready.json"))["rects"]
for k in ("tb-drag", "tb-min", "tb-max", "tb-close", "edge-SouthEast"):
    if k not in rects:
        fail(f"missing {k}; have {sorted(rects)}")
ok("drag region and min/max/close buttons and edge handles are in the page")

wid = None
for l in sh("wmctrl", "-l").splitlines():
    if "SpaceLens" in l:
        wid = l.split()[0]
if not wid:
    fail("window not found: " + sh("wmctrl", "-l"))
wid_dec = str(int(wid, 16))

def geom():
    g = {}
    for l in sh("xdotool", "getwindowgeometry", "--shell", wid_dec).splitlines():
        if "=" in l:
            a, b = l.split("=")
            g[a] = int(b)
    return g

def state():
    return sh("xprop", "-id", wid, "_NET_WM_STATE", "WM_STATE")

def maximized():
    return "_NET_WM_STATE_MAXIMIZED_HORZ" in state() and "_NET_WM_STATE_MAXIMIZED_VERT" in state()

def pt(key, dx=0, dy=0):
    # element centre from the initial rects, kept relative to the window's left/right edge
    g0 = geom0
    r = rects[key]
    cx = r["x"] + (40 if key == "tb-drag" else r["w"] / 2)  # the drag span stretches with the window
    if key == "tb-drag":
        g0 = dict(g0, WIDTH=10**6)  # always anchor to the left edge
    cy = r["y"] + r["h"] / 2
    g = geom()
    if cx > g0["WIDTH"] / 2:
        x = g["X"] + g["WIDTH"] - (g0["WIDTH"] - cx)
    else:
        x = g["X"] + cx
    return int(x + dx), int(g["Y"] + cy + dy)

def click(key, n=1):
    x, y = pt(key)
    sh("xdotool", "mousemove", str(x), str(y))
    time.sleep(0.2)
    sh("xdotool", "click", "--repeat", str(n), "--delay", "25", "1")
    time.sleep(1.2)

geom0 = geom()
print("window", wid, geom0)
hints = sh("xprop", "-id", wid, "_MOTIF_WM_HINTS")
print(hints.strip())
if re.search(r"= 0x2, 0x0, 0x0, 0x0, 0x0", hints):
    ok("window has no native decorations")
else:
    print("NOTE: could not confirm undecorated from _MOTIF_WM_HINTS")

# 1. drag by the drag region
g1 = geom()
x, y = pt("tb-drag")
sh("xdotool", "mousemove", str(x), str(y)); time.sleep(0.2)
sh("xdotool", "mousedown", "1"); time.sleep(0.3)
for i in range(1, 9):
    sh("xdotool", "mousemove", str(x + 15 * i), str(y + 10 * i)); time.sleep(0.05)
sh("xdotool", "mouseup", "1"); time.sleep(1)
g2 = geom()
if (g2["X"], g2["Y"]) != (g1["X"], g1["Y"]):
    ok(f"drag moved the window {g1['X']},{g1['Y']} -> {g2['X']},{g2['Y']}")
else:
    fail("drag did not move the window")

# 2. edge resize (south-east corner)
x, y = pt("edge-SouthEast", dx=0, dy=0)
sh("xdotool", "mousemove", str(x), str(y)); time.sleep(0.2)
sh("xdotool", "mousedown", "1"); time.sleep(0.3)
for i in range(1, 9):
    sh("xdotool", "mousemove", str(x + 12 * i), str(y + 8 * i)); time.sleep(0.05)
sh("xdotool", "mouseup", "1"); time.sleep(1)
g3 = geom()
if g3["WIDTH"] > g2["WIDTH"] and g3["HEIGHT"] > g2["HEIGHT"]:
    ok(f"edge resize {g2['WIDTH']}x{g2['HEIGHT']} -> {g3['WIDTH']}x{g3['HEIGHT']}")
else:
    fail(f"edge resize did not grow the window: {g2} -> {g3}")

# 3. maximize button, then restore
click("tb-max")
if maximized():
    ok("maximize button maximizes")
else:
    fail("maximize button: " + state())
click("tb-max")
if not maximized():
    ok("maximize button restores")
else:
    fail("restore failed")

# 4. double-click on the drag region
click("tb-drag", n=2)
if maximized():
    ok("double-click on the title bar maximizes")
else:
    fail("double-click did not maximize: " + state())
click("tb-drag", n=2)
if not maximized():
    ok("double-click again restores")
else:
    fail("double-click did not restore")

# 5. minimize
click("tb-min")
st = state()
if "Iconic" in st or "_NET_WM_STATE_HIDDEN" in st:
    ok("minimize button minimizes")
else:
    fail("minimize: " + st)
sh("xdotool", "windowmap", wid_dec); sh("wmctrl", "-ia", wid); time.sleep(1)

# 6. close
click("tb-close")
time.sleep(1.5)
alive = subprocess.run(["pgrep", "-x", "spacelens-gui"], capture_output=True).returncode == 0
if not alive:
    ok("close button ends the process")
else:
    fail("GUI still running after close")
print("TITLEBAR E2E PASSED")
PY
EOS
