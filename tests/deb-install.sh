#!/usr/bin/env bash
# Install / run / remove / purge the .deb in a clean ubuntu:24.04 container.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
DEB="$ROOT/dist/spacelens_${VERSION}_amd64.deb"
docker run --rm -i -v "$DEB:/tmp/spacelens.deb:ro" ubuntu:24.04 bash -s <<'EOS'
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
echo "== install (dependencies resolved by apt)"
apt-get install -y -qq /tmp/spacelens.deb >/tmp/install.log 2>&1 || { tail -30 /tmp/install.log; exit 1; }
grep -E "^(Setting up|Unpacking) spacelens" /tmp/install.log
for f in /usr/bin/slens /usr/bin/spacelens-gui /usr/libexec/slens-helper /usr/share/polkit-1/actions/org.spacelens.helper.policy \
         /usr/lib/systemd/user/slens.service /usr/share/applications/org.spacelens.SpaceLens.desktop \
         /usr/share/bash-completion/completions/slens /etc/slens/protected.list; do
  [ -e "$f" ] && echo "ok  $f" || { echo "MISSING $f"; exit 1; }
done
# The ubuntu image's dpkg excludes docs/man pages at unpack time; check the package itself.
dpkg-deb -c /tmp/spacelens.deb > /tmp/contents.txt
for f in usr/share/doc/spacelens/AI_GUIDE.md usr/share/doc/spacelens/copyright usr/share/man/man1/slens.1.gz; do
  grep -q " ./$f$" /tmp/contents.txt && echo "ok  /$f (in package)" || { echo "MISSING in package /$f"; exit 1; }
done
stat -c '%U:%G %a %n' /usr/libexec/slens-helper
n=$(ldd /usr/bin/spacelens-gui | grep -c "not found" || true)
echo "unresolved libs in GUI: $n"
[ "$n" = 0 ] || exit 1
echo "== run as a normal user"
useradd -m tester
su tester -c 'slens --version && slens setup --no-service | tail -6 && slens doctor | head -20 && slens top --apps-only --limit 3'
echo "== helper refuses non-root and bad input"
su tester -c '/usr/libexec/slens-helper < /dev/null' || echo "(non-root refused, exit $?)"
r=$(echo '{"version":1,"ops":[{"op":"apt_purge","packages":["apt"]}]}' | /usr/libexec/slens-helper || true)
echo "$r" | head -c 200; echo
echo "$r" | grep -q '"refused"' || { echo "helper did not refuse apt"; exit 1; }
echo "== remove (user data kept)"
apt-get remove -y -qq spacelens >/dev/null 2>&1
[ ! -e /usr/bin/slens ] && echo "binaries removed"
[ -e /etc/slens/protected.list ] && echo "conffile kept until purge"
[ -d /home/tester/.local/share/slens ] && echo "user data kept"
echo "== purge"
apt-get purge -y -qq spacelens 2>&1 | grep SpaceLens || true
[ ! -e /etc/slens ] && echo "/etc/slens removed"
dpkg -l spacelens 2>/dev/null | grep -q '^ii' && echo "STILL INSTALLED" || echo "package gone"
echo "DEB INSTALL TEST PASSED"
EOS
