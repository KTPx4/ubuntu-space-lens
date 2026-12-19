#!/usr/bin/env python3
"""Capture a region of the X11 screen (the SpaceLens window) to PNG.

Usage: screenshot.py <ready.json> <out.png>
The GUI writes its window geometry to SPACELENS_READY_FILE when ready.
"""
import json
import sys

import gi

gi.require_version("Gdk", "3.0")
from gi.repository import Gdk  # noqa: E402


def main() -> int:
    info = json.load(open(sys.argv[1]))
    g = info.get("geometry") or {}
    root = Gdk.get_default_root_window()
    x, y, w, h = int(g.get("x", 0)), int(g.get("y", 0)), int(g.get("w", 1280)), int(g.get("h", 820))
    pb = Gdk.pixbuf_get_from_window(root, x, y, w, h)
    if pb is None:
        print("capture failed", file=sys.stderr)
        return 1
    pb.savev(sys.argv[2], "png", [], [])
    print(f"saved {sys.argv[2]} {w}x{h} at {x},{y}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
