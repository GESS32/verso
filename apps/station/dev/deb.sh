#!/bin/bash
# Build the Ubuntu package into apps/station/deb/: apps/station/dev/run.sh dev/deb.sh
set -euo pipefail
cd /src
cargo build --release --locked -q -p verso-station -p verso -p verso-station-driver -p verso-web-read
version=$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "verso-station") | .version')
# For dpkg 0.0.1-rc.1 sorts after 0.0.1 and 0.0.1~rc.1 before it, as a prerelease should. A local build stamped by
# dev/update.sh is 0.0.1~dev+STAMP: newer than the one before it, older than the release and its candidates.
deb_version=$(sed 's/-/~/' <<<"$version")${VERSO_BUILD:+"~dev+$VERSO_BUILD"}
arch=$(dpkg --print-architecture)
P=$(mktemp -d)/verso-station
install -Dm755 target/release/verso-station "$P/usr/bin/verso-station"
install -Dm755 target/release/verso "$P/usr/bin/verso"
install -Dm755 target/release/verso-station-driver "$P/usr/bin/verso-station-driver"
install -Dm755 target/release/verso-web-read "$P/usr/bin/verso-web-read"
install -Dm644 packaging/systemd/verso-station.service "$P/usr/lib/systemd/user/verso-station.service"
# new versions without a password, for the user an administrator turns it on for
install -Dm644 -t "$P/usr/lib/systemd/system" packaging/systemd/verso-station-upgrade@.socket packaging/systemd/verso-station-upgrade@.service
install -Dm755 packaging/systemd/upgrade "$P/usr/lib/verso-station/upgrade"
install -Dm644 packaging/systemd/apparmor "$P/etc/apparmor.d/verso-station"
install -Dm644 README.md "$P/usr/share/doc/verso-station/README.md"
install -Dm644 /shared/api/openapi.json "$P/usr/share/doc/verso-station/openapi.json"
install -Dm644 /shared/api/manifest.schema.json "$P/usr/share/doc/verso-station/manifest.schema.json"
# Official tool packages: nothing is installed by default, the administrator picks them (verso tools install DIR).
mkdir -p "$P/usr/share/verso"; cp -r tools "$P/usr/share/verso/tools"; rm -f "$P/usr/share/verso/tools/README.md" "$P/usr/share/verso/tools/web-search/searxng/.env"
{
    echo "Verso Station (verso-station), Verso CLI, the station driver and the web page reader. Verso is under the Mozilla Public License 2.0: https://mozilla.org/MPL/2.0/. The source code of this version: https://github.com/GESS32/verso, tag station-v$version."
    echo
    echo "Rust crates built into the binaries, with their licenses:"
    # Normal dependencies only: test-only crates such as schemars are not in the binaries.
    cargo tree --locked -e normal -p verso-station -p verso -p verso-station-driver -p verso-web-read --target "$(rustc -vV | sed -n 's/^host: //p')" \
        --prefix none --format '  {p}: {l}' | grep -v ' (/' | sed 's/ (\*)//; s/: $/: see the crate/' | sort -u
} >"$P/usr/share/doc/verso-station/copyright"
# The notices those licenses ask to keep with the binaries, from the crates themselves; the same text is written once.
cargo tree --locked -e normal -p verso-station -p verso -p verso-station-driver -p verso-web-read --target "$(rustc -vV | sed -n 's/^host: //p')" \
    --prefix none --format '{p}' | python3 dev/licenses.py >"$P/usr/share/doc/verso-station/third-party-licenses.txt"
mkdir "$P/DEBIAN"
cat >"$P/DEBIAN/control" <<CONTROL
Package: verso-station
Version: $deb_version
Architecture: $arch
Maintainer: GESS32 <GESS32@users.noreply.github.com>
Homepage: https://github.com/GESS32/verso
Bugs: https://github.com/GESS32/verso/issues
Depends: libc6 (>= 2.36), bubblewrap
Recommends: ffmpeg, poppler-utils, slirp4netns
Section: net
Priority: optional
Installed-Size: $(du -sk "$P/usr" | cut -f1)
Description: queue for AI engines and tools that share one GPU
 Verso Station runs AI jobs on this computer: questions to a chat model,
 pictures in ComfyUI, and tools such as FFmpeg or your own scripts. Engines
 and models are not included. The package brings the verso command.
 .
 The station listens only on this computer until you turn network access on.
CONTROL
echo /etc/apparmor.d/verso-station >"$P/DEBIAN/conffiles"
cat >"$P/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if [ "$1" = configure ]; then
    profile=/etc/apparmor.d/verso-station
    if [ -f $profile ] && [ ! -e /etc/apparmor.d/disable/verso-station ] && aa-enabled --quiet 2>/dev/null; then
        apparmor_parser -r -T -W $profile || echo "verso: the AppArmor profile was not loaded, the tool sandbox may not start" >&2
    fi
    # the units of the update service may be new; a changed socket still needs a restart of its own
    if [ -d /run/systemd/system ]; then systemctl daemon-reload || true; fi
fi
POSTINST
cat >"$P/DEBIAN/prerm" <<'PRERM'
#!/bin/sh
set -e
if [ "$1" = remove ] && [ -d /run/systemd/system ]; then
    systemctl stop 'verso-station-upgrade@*.socket' || true
    systemctl disable verso-station-upgrade@.socket 2>/dev/null || true
fi
PRERM
chmod 755 "$P/DEBIAN/postinst" "$P/DEBIAN/prerm"
mkdir -p deb
dpkg-deb --root-owner-group -Zxz --build "$P" "deb/verso-station_${deb_version}_${arch}.deb" >/dev/null
chown -R --reference=. deb   # files from the container belong to the owner of the sources
echo "deb/verso-station_${deb_version}_${arch}.deb"
