#!/usr/bin/env python3
"""Click the center of a [data-testid] element reported in SPACELENS_READY_FILE.

Usage: xclick.py <ready.json> <testid> [wheel-down steps]   (uses XTest on $DISPLAY)
With a step count, the mouse wheel is turned down that many times over the
element instead of clicking (scrolls the view under it).
"""
import ctypes
import json
import sys
import time

info = json.load(open(sys.argv[1]))
rect = (info.get("rects") or {}).get(sys.argv[2])
if not rect:
    print(f"no rect for {sys.argv[2]}: {list((info.get('rects') or {}).keys())}", file=sys.stderr)
    sys.exit(2)
steps = int(sys.argv[3]) if len(sys.argv) > 3 else 0
g = info["geometry"]
scale = g.get("scale", 1.0)
x = int(g.get("inner_x", g["x"]) + (rect["x"] + rect["w"] / 2) * scale)
y = int(g.get("inner_y", g["y"]) + (rect["y"] + rect["h"] / 2) * scale)
xlib = ctypes.cdll.LoadLibrary("libX11.so.6")
xtst = ctypes.cdll.LoadLibrary("libXtst.so.6")
xlib.XOpenDisplay.restype = ctypes.c_void_p
d = ctypes.c_void_p(xlib.XOpenDisplay(None))
xtst.XTestFakeMotionEvent(d, -1, x, y, 0)
xlib.XFlush(d)
time.sleep(0.15)
button = 5 if steps else 1  # X11 button 5 = wheel down
for _ in range(max(steps, 1)):
    xtst.XTestFakeButtonEvent(d, button, True, 0)
    xlib.XFlush(d)
    time.sleep(0.08)
    xtst.XTestFakeButtonEvent(d, button, False, 0)
    xlib.XFlush(d)
    time.sleep(0.05)
xlib.XCloseDisplay(d)
print(f"{'scrolled ' + str(steps) + 'x over' if steps else 'clicked'} {sys.argv[2]} at {x},{y}")
