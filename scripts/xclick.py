#!/usr/bin/env python3
"""Click the center of a [data-testid] element reported in SPACELENS_READY_FILE.

Usage: xclick.py <ready.json> <testid>   (uses XTest on $DISPLAY)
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
xtst.XTestFakeButtonEvent(d, 1, True, 0)
xlib.XFlush(d)
time.sleep(0.08)
xtst.XTestFakeButtonEvent(d, 1, False, 0)
xlib.XFlush(d)
xlib.XCloseDisplay(d)
print(f"clicked {sys.argv[2]} at {x},{y}")
