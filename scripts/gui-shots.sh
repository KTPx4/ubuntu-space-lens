#!/usr/bin/env bash
# Screenshots of the main GUI screens, rendered in Xvfb inside the build
# container from a COPY of the real cache (the package databases are mounted
# read-only so freshness checks match the host). Output: docs/screenshots/*.png
# The main screens are taken in both background modes: <screen>-wallpaper.png
# (blurred desktop wallpaper) and <screen>-theme.png (theme colours only).
# Usage: scripts/gui-shots.sh <data-dir-with-slens.db>   (ONLY="name ..." for a subset)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SRC="${1:?data dir with slens.db}"
DATA="$ROOT/target/shots-data"
mkdir -p "$DATA" "$ROOT/docs/screenshots"
rm -f "$DATA"/slens.db*
sqlite3 "$SRC/slens.db" ".backup $DATA/slens.db"
# The shots go into a public repo: drop your plan history from the copy (plan titles
# and steps can name private apps and files).
sqlite3 "$DATA/slens.db" "DELETE FROM plans;"
cp "$SRC"/snapshot.* "$DATA/"
WALL="$(gsettings get org.gnome.desktop.background picture-uri-dark 2>/dev/null | tr -d "'" | sed 's|^file://||' | python3 -c 'import sys,urllib.parse;print(urllib.parse.unquote(sys.stdin.read().strip()))')"
WALLDIR="$(dirname "$WALL")"
H="$HOME"
ro=()
# /etc/apt too: the image's apt.conf.d (docker-autoremove-suggests) would make
# `apt-get -s --auto-remove` list packages the host keeps.
for p in /etc/apt /var/lib/dpkg /var/lib/apt /var/lib/flatpak /var/lib/snapd/snaps /var/lib/snapd/desktop /snap /usr/share/applications \
         "$H/.local/share/applications" "$H/.local/share/flatpak" "$WALLDIR"; do
  [ -e "$p" ] && ro+=(-v "$p:$p:ro")
done
docker run --rm -i --user "$(id -u):$(id -g)" -e HOME=/tmp/home -e SLENS_HOME="$H" -e XDG_CACHE_HOME=/work/target/shots-cache -e SLENS_DATA_DIR=/work/target/shots-data -e SLENS_DISK_PATH=/var/lib/dpkg -e ONLY="${ONLY:-}" \
  -e SPACELENS_WALLPAPER="$WALL" -v "$ROOT:/work" "${ro[@]}" -w /work spacelens-build:2 bash -s <<'EOS'
set -euo pipefail
export XDG_RUNTIME_DIR=/tmp/xdg DISPLAY=:99 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
mkdir -p $XDG_RUNTIME_DIR /tmp/home /work/target/shots-cache /work/target/shots-data/config
Xvfb :99 -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &
# An AI agent proposes a plan over MCP (stored in the copied cache only), so the
# Cleanup shots show a plan waiting for human approval.
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent","version":"1"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"create_cleanup_plan","arguments":{"reclaim_ids":["old_kernels","journal","thumbnails"]}}}' \
  | /work/target/release/slens mcp --client agent | tail -1 | cut -c1-300
sleep 1
GUI=/work/target/release/spacelens-gui
# Optional per shot: CLICK=<testid> clicks it and waits for the "plan-" ready stage;
# WHEEL=<testid>:<n> turns the mouse wheel down n times over it.
shot() { # name route theme appearance [extra env]
  local name=$1 route=$2 theme=$3 mode=$4 extra=${5:-}
  if [ -n "${ONLY:-}" ] && [[ " $ONLY " != *" $name "* ]]; then return 0; fi
  printf 'theme = "%s"\nappearance = "%s"\nwallpaper_background = %s\nlanguage = "%s"\n' "$theme" "$mode" "${WALLBG:-true}" "${LANGX:-en}" > /work/target/shots-data/config/config.toml
  rm -f /tmp/ready.json
  env SPACELENS_ROUTE="$route" SPACELENS_READY_FILE=/tmp/ready.json $extra timeout "${TMO:-14}" dbus-run-session -- "$GUI" >/tmp/gui-$name.log 2>&1 &
  local gpid=$!
  local want=all-data
  [ "${WALLBG:-true}" = true ] && want=wallpaper
  for i in $(seq 1 100); do grep -q "$want" /tmp/ready.json 2>/dev/null && break; sleep 0.2; done
  sleep 2
  if [ -n "${CLICK:-}" ]; then
    python3 /work/scripts/xclick.py /tmp/ready.json "$CLICK"
    for i in $(seq 1 60); do grep -q '"stage":"plan-' /tmp/ready.json 2>/dev/null && break; sleep 0.2; done
    sleep 1
  fi
  if [ -n "${WHEEL:-}" ]; then
    python3 /work/scripts/xclick.py /tmp/ready.json "${WHEEL%:*}" "${WHEEL#*:}"
    sleep 1.5
  fi
  python3 /work/scripts/screenshot.py /tmp/ready.json "/work/docs/screenshots/$name.png" || cat /tmp/gui-$name.log
  grep -i wallpaper /tmp/gui-$name.log || true
  echo "$name: $(grep -o 'ready stage=[^ ]* ms=[0-9]*' /tmp/gui-$name.log | tr '\n' ' ')"
  wait "$gpid" || true
}
for bg in wallpaper theme; do
  WALLBG=true
  [ "$bg" = theme ] && WALLBG=false
  shot overview-$bg overview aurora dark
  shot apps-$bg apps aurora dark
  shot app-drawer-$bg drawer:apt:google-chrome-stable aurora dark
  shot cleanup-$bg cleanup aurora dark
  shot settings-$bg settings aurora dark
  # Wheel over a theme tile: it never passes over the prompt box, which would scroll itself.
  WHEEL=theme-aurora:40 TMO=18 shot api-prompt-$bg settings aurora dark
done
# Last, because the click stores a new (pending) plan in the copied cache.
for bg in wallpaper theme; do
  WALLBG=true
  [ "$bg" = theme ] && WALLBG=false
  CLICK=uninstall TMO=20 shot uninstall-full-$bg drawer:apt:code aurora dark
done
WALLBG=true
shot theme-import-valid settings aurora dark "SPACELENS_IMPORT_THEME=/work/docs/themes/example.json"
shot theme-import-invalid settings aurora dark "SPACELENS_IMPORT_THEME=/work/docs/themes/invalid-example.json"
LANGX=vi shot overview-vi overview aurora dark
WALLBG=false
shot overview-sunset-light overview sunset light
shot overview-graphite-dark overview graphite dark
shot overview-mint-light overview mint light
shot apps-mono-light apps mono-light light
shot overview-midnight overview midnight dark
EOS
# Shrink: a 256-colour palette (libimagequant through Pillow) keeps text sharp at ~40 % of the size.
# Shots where the palette is too small (dither speckles: many pixels far off) stay full colour.
# shortcut: needs python3-pil with libimagequant on the host; without it the PNGs stay full size.
python3 - "$ROOT"/docs/screenshots/*.png <<'PY' || echo "PNG shrink skipped (needs python3-pil with libimagequant)"
import os, sys
from PIL import Image, ImageChops, features
assert features.check("libimagequant")
for p in sys.argv[1:]:
    im = Image.open(p)
    if im.mode == "P":
        continue
    before = os.path.getsize(p)
    rgb = im.convert("RGB")
    if rgb.getcolors(64) is not None:
        print(f"WARNING: {os.path.basename(p)} has at most 64 colours; the capture looks empty")
    q = rgb.quantize(256, method=Image.Quantize.LIBIMAGEQUANT)
    far = sum(ImageChops.difference(rgb, q.convert("RGB")).convert("L").histogram()[48:])
    (rgb if far > 500 else q).save(p, optimize=True)
    print(f"{os.path.basename(p)}: {before // 1024} -> {os.path.getsize(p) // 1024} KiB ({far} px off by >= 48)")
PY
ls -la "$ROOT/docs/screenshots"
