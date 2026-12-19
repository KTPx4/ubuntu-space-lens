#!/usr/bin/env bash
# Compare SpaceLens measured sizes with `du` for sample apps.
# apt packages: du over the non-directory paths in /var/lib/dpkg/info/<pkg>.list
# (exactly what SpaceLens counts). Flatpak/manual apps: `du -sx` of the app dir.
# Usage: scripts/verify-sizes.sh [slens-binary] [pkg ...]
set -euo pipefail
SLENS="${1:-./target/release/slens}"
shift || true
PKGS=("$@")
if [ ${#PKGS[@]} -eq 0 ]; then
  PKGS=(google-chrome-stable code libc6 coreutils python3.12-minimal gcc-13 git vim-runtime libgtk-3-0t64 docker-ce)
fi
printf '%-28s %14s %14s %8s\n' "APP" "SLENS(bytes)" "DU(bytes)" "DIFF%"
fail=0
for p in "${PKGS[@]}"; do
  list=""
  for c in "/var/lib/dpkg/info/$p.list" "/var/lib/dpkg/info/$p:amd64.list"; do
    [ -f "$c" ] && list="$c" && break
  done
  if [ -z "$list" ]; then echo "skip $p (not installed)"; continue; fi
  ours=$("$SLENS" get "apt:$p" --json --fields size_on_disk | jq -r '.data.size_on_disk')
  theirs=$(while IFS= read -r f; do [ -e "$f" ] || [ -L "$f" ] || continue; [ -d "$f" ] && [ ! -L "$f" ] && continue; printf '%s\0' "$f"; done < "$list" \
    | du -c --block-size=1 --files0-from=- 2>/dev/null | tail -1 | cut -f1)
  diff=$(python3 -c "o,t=$ours,$theirs; print(f'{(abs(o-t)/t*100 if t else 0):.2f}')")
  printf '%-28s %14s %14s %8s\n' "apt:$p" "$ours" "$theirs" "$diff"
  python3 -c "import sys; sys.exit(0 if $diff < 2 else 1)" || fail=1
done
for id in $("$SLENS" list --source flatpak,manual --json --limit 3 --fields id,location | jq -r '.data[].id'); do
  loc=$("$SLENS" get "$id" --json --fields location | jq -r '.data.location')
  [ -e "$loc" ] || continue
  ours=$("$SLENS" get "$id" --json --fields size_on_disk | jq -r '.data.size_on_disk')
  theirs=$(du -sx --block-size=1 "$loc" 2>/dev/null | cut -f1)
  diff=$(python3 -c "o,t=$ours,$theirs; print(f'{(abs(o-t)/t*100 if t else 0):.2f}')")
  printf '%-28s %14s %14s %8s\n' "$id" "$ours" "$theirs" "$diff"
done
exit $fail
