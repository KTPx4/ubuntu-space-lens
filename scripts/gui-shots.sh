#!/usr/bin/env bash
# Screenshots of the main GUI screens, rendered in Xvfb inside the build
# container from a COPY of the real cache (the package databases are mounted
# read-only so freshness checks match the host). Output: docs/screenshots/*.png
# Usage: scripts/gui-shots.sh <data-dir-with-slens.db>
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SRC="${1:?data dir with slens.db}"
DATA="$ROOT/target/shots-data"
mkdir -p "$DATA" "$ROOT/docs/screenshots"
rm -f "$DATA"/slens.db*
sqlite3 "$SRC/slens.db" ".backup $DATA/slens.db"
cp "$SRC"/snapshot.* "$DATA/"
WALL="$(gsettings get org.gnome.desktop.background picture-uri-dark 2>/dev/null | tr -d "'" | sed 's|^file://||' | python3 -c 'import sys,urllib.parse;print(urllib.parse.unquote(sys.stdin.read().strip()))')"
WALLDIR="$(dirname "$WALL")"
H="$HOME"
ro=()
for p in /var/lib/dpkg /var/lib/apt /var/lib/flatpak /var/lib/snapd/snaps /var/lib/snapd/desktop /snap /usr/share/applications \
         "$H/.local/share/applications" "$H/.local/share/flatpak" "$WALLDIR"; do
  [ -e "$p" ] && ro+=(-v "$p:$p:ro")
done
docker run --rm -i --user "$(id -u):$(id -g)" -e HOME=/tmp/home -e SLENS_HOME="$H" -e XDG_CACHE_HOME=/work/target/shots-cache -e SLENS_DATA_DIR=/work/target/shots-data -e SLENS_DISK_PATH=/var/lib/dpkg -e ONLY="${ONLY:-}" \
  -e SPACELENS_WALLPAPER="$WALL" -v "$ROOT:/work" "${ro[@]}" -w /work spacelens-build:2 bash -s <<'EOS'
set -euo pipefail
export XDG_RUNTIME_DIR=/tmp/xdg DISPLAY=:99 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
mkdir -p $XDG_RUNTIME_DIR /tmp/home /work/target/shots-cache /work/target/shots-data/config
Xvfb :99 -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &
sleep 1
GUI=/work/target/release/spacelens-gui
shot() { # name route theme appearance [extra env]
  local name=$1 route=$2 theme=$3 mode=$4 extra=${5:-}
  if [ -n "${ONLY:-}" ] && [[ " $ONLY " != *" $name "* ]]; then return 0; fi
  printf 'theme = "%s"\nappearance = "%s"\nwallpaper_background = %s\nlanguage = "%s"\n' "$theme" "$mode" "${WALLBG:-true}" "${LANGX:-en}" > /work/target/shots-data/config/config.toml
  rm -f /tmp/ready.json
  env SPACELENS_ROUTE="$route" SPACELENS_READY_FILE=/tmp/ready.json $extra timeout 14 dbus-run-session -- "$GUI" >/tmp/gui-$name.log 2>&1 &
  local gpid=$!
  local want=all-data
  [ "${WALLBG:-true}" = true ] && want=wallpaper
  for i in $(seq 1 100); do grep -q "$want" /tmp/ready.json 2>/dev/null && break; sleep 0.2; done
  sleep 2
  python3 /work/scripts/screenshot.py /tmp/ready.json "/work/docs/screenshots/$name.png" || cat /tmp/gui-$name.log
  grep -i wallpaper /tmp/gui-$name.log || true
  echo "$name: $(grep -o 'ready stage=[^ ]* ms=[0-9]*' /tmp/gui-$name.log | tr '\n' ' ')"
  wait "$gpid" || true
}
shot overview-aurora-dark overview aurora dark
shot apps apps aurora dark
shot app-drawer drawer:apt:google-chrome-stable aurora dark
shot cleanup-plans cleanup aurora dark
shot settings settings aurora dark
shot theme-import-valid settings aurora dark "SPACELENS_IMPORT_THEME=/work/docs/themes/example.json"
shot theme-import-invalid settings aurora dark "SPACELENS_IMPORT_THEME=/work/docs/themes/invalid-example.json"
WALLBG=false shot overview-sunset-light overview sunset light
WALLBG=false shot overview-graphite-dark overview graphite dark
WALLBG=false shot overview-mint-light overview mint light
WALLBG=false shot apps-mono-light apps mono-light light
WALLBG=false shot overview-midnight overview midnight dark
LANGX=vi shot overview-vi overview aurora dark
EOS
ls -la "$ROOT/docs/screenshots"
