#!/usr/bin/env bash
# Build dist/spacelens_<version>_amd64.deb from the release binaries.
# Runs inside the build container (make deb). Needs: cargo, pnpm, dpkg-dev, lintian.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
ARCH=amd64
PKG=spacelens
REL="${CARGO_TARGET_DIR:-$ROOT/target}/release"
STAGE="$ROOT/target/deb/${PKG}_${VERSION}_${ARCH}"
OUT="$ROOT/dist"

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  cargo build --release -p slens-cli -p slens-helper
  (cd gui && pnpm install --frozen-lockfile && pnpm tauri build --no-bundle)
fi
for b in slens slens-helper spacelens-gui; do
  [ -x "$REL/$b" ] || { echo "missing $REL/$b"; exit 1; }
done

rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" "$OUT"
D="$STAGE"
install -Dm755 "$REL/slens" "$D/usr/bin/slens"
install -Dm755 "$REL/spacelens-gui" "$D/usr/bin/spacelens-gui"
install -Dm755 "$REL/slens-helper" "$D/usr/libexec/slens-helper"
install -Dm644 packaging/org.spacelens.helper.policy "$D/usr/share/polkit-1/actions/org.spacelens.helper.policy"
install -Dm644 packaging/slens.service "$D/usr/lib/systemd/user/slens.service"
install -Dm644 packaging/org.spacelens.SpaceLens.desktop "$D/usr/share/applications/org.spacelens.SpaceLens.desktop"
install -Dm644 packaging/org.spacelens.SpaceLens.metainfo.xml "$D/usr/share/metainfo/org.spacelens.SpaceLens.metainfo.xml"
install -Dm644 packaging/protected.list "$D/etc/slens/protected.list"
install -Dm644 packaging/icons/spacelens.svg "$D/usr/share/icons/hicolor/scalable/apps/spacelens.svg"
for s in 16 24 32 48 64 128 256 512; do
  install -Dm644 "packaging/icons/spacelens-$s.png" "$D/usr/share/icons/hicolor/${s}x${s}/apps/spacelens.png"
done

# Shell completions and man pages generated from the CLI definition.
mkdir -p "$D/usr/share/bash-completion/completions" "$D/usr/share/zsh/vendor-completions" "$D/usr/share/man/man1" "$D/usr/share/man/man8"
"$REL/slens" completions bash > "$D/usr/share/bash-completion/completions/slens"
"$REL/slens" completions zsh > "$D/usr/share/zsh/vendor-completions/_slens"
"$REL/slens" manpage | gzip -9n > "$D/usr/share/man/man1/slens.1.gz"
gzip -9nc packaging/man/spacelens-gui.1 > "$D/usr/share/man/man1/spacelens-gui.1.gz"
gzip -9nc packaging/man/slens-helper.8 > "$D/usr/share/man/man8/slens-helper.8.gz"
chmod 644 "$D"/usr/share/bash-completion/completions/slens "$D"/usr/share/zsh/vendor-completions/_slens "$D"/usr/share/man/man*/*.gz

# Documentation (AI guide included).
DOC="$D/usr/share/doc/$PKG"
mkdir -p "$DOC/themes"
install -m644 packaging/copyright "$DOC/copyright"
for f in README.md AGENTS.md llms.txt; do [ -f "$f" ] && install -m644 "$f" "$DOC/$f"; done
for f in AI_GUIDE.md ARCHITECTURE.md SAFETY.md API.md THEMES.md BENCHMARKS.md DECISIONS.md openapi.json theme.schema.json; do
  [ -f "docs/$f" ] && install -m644 "docs/$f" "$DOC/$f"
done
install -m644 docs/themes/example.json "$DOC/themes/example.json"
cat > "$ROOT/target/deb/changelog" <<EOF
$PKG ($VERSION) noble; urgency=medium

  * Dev tab: dependency and build folders of dev projects, removed via plans.
  * RAM tab: live memory view, stop plans for apps, processes and services.
  * Open folder runs in the caller's session and walks the XDG handlers.
  * Apps table: click headers to sort, stacked in click order.

 -- SpaceLens contributors <spacelens@example.invalid>  $(date -R -d @"${SOURCE_DATE_EPOCH:-$(date +%s)}")

$PKG (0.1.0) noble; urgency=medium

  * Initial release: CLI, daemon, REST/OpenAPI, MCP server, root helper, GUI.

 -- SpaceLens contributors <spacelens@example.invalid>  Sat, 19 Dec 2026 15:44:00 +0700
EOF
gzip -9nc "$ROOT/target/deb/changelog" > "$DOC/changelog.gz"
chmod 644 "$DOC/changelog.gz"
# SpaceLens parses /var/lib/dpkg/status read-only for speed (see docs/DECISIONS.md D-03);
# every change goes through apt-get in the helper.
install -Dm644 /dev/stdin "$D/usr/share/lintian/overrides/$PKG" <<EOF
$PKG: uses-dpkg-database-directly [usr/bin/slens]
$PKG: uses-dpkg-database-directly [usr/bin/spacelens-gui]
$PKG: uses-dpkg-database-directly [usr/libexec/slens-helper]
EOF

# Dependencies from the ELF files (dpkg-shlibdeps) + runtime tools.
WORK="$ROOT/target/deb/shlibs"
rm -rf "$WORK" && mkdir -p "$WORK/debian"
printf 'Source: %s\n\nPackage: %s\nArchitecture: any\n' "$PKG" "$PKG" > "$WORK/debian/control"
SHLIBS=$(cd "$WORK" && dpkg-shlibdeps -O -e"$D/usr/bin/slens" -e"$D/usr/bin/spacelens-gui" -e"$D/usr/libexec/slens-helper" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
SIZE=$(du -sk --exclude=DEBIAN "$D" | cut -f1)

cat > "$D/DEBIAN/control" <<EOF
Package: $PKG
Version: $VERSION
Architecture: $ARCH
Maintainer: SpaceLens contributors <spacelens@example.invalid>
Installed-Size: $SIZE
Depends: $SHLIBS, pkexec, polkitd
Recommends: xdg-utils, libglib2.0-bin
Suggests: flatpak, snapd
Section: admin
Priority: optional
Homepage: https://example.invalid/spacelens
Description: disk usage and app manager with a cache-first API for AI agents
 SpaceLens lists apt, Flatpak, Snap, AppImage and manually installed apps
 with their real disk usage, user data, install date and last use, finds
 reclaimable space and removes apps completely through reviewed plans.
 .
 A user daemon keeps a SQLite cache fresh (inotify, incremental scans) and
 writes a compact snapshot.md, so AI agents (Claude Code, Claude Desktop,
 Cursor) can answer questions instantly through the MCP server (slens mcp)
 or the REST API on a Unix socket, without scanning the disk.
 .
 Privileged changes go through a small polkit helper that accepts only
 whitelisted operations and refuses to touch protected packages.
EOF
printf '/etc/slens/protected.list\n' > "$D/DEBIAN/conffiles"
install -m755 packaging/postrm "$D/DEBIAN/postrm"
(cd "$D" && find . -type f ! -path './DEBIAN/*' -printf '%P\0' | sort -z | xargs -0 md5sum) > "$D/DEBIAN/md5sums"
chmod 644 "$D/DEBIAN/control" "$D/DEBIAN/conffiles" "$D/DEBIAN/md5sums"

DEB="$OUT/${PKG}_${VERSION}_${ARCH}.deb"
rm -f "$DEB"
dpkg-deb --root-owner-group -Zxz --build "$D" "$DEB" >/dev/null
echo "built $DEB ($(du -h "$DEB" | cut -f1))"
dpkg-deb -I "$DEB"
lintian --no-tag-display-limit --info "$DEB" > "$OUT/lintian.txt" 2>&1 || true
echo "lintian: $(grep -c '^E:' "$OUT/lintian.txt" || true) errors, $(grep -c '^W:' "$OUT/lintian.txt" || true) warnings (see dist/lintian.txt)"
grep -E '^(E|W):' "$OUT/lintian.txt" | head -40 || true
