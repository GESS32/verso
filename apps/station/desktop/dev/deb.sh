#!/bin/bash
# Build the package of the station's window, one for every architecture: apps/station/desktop/dev/deb.sh
# It goes beside the package of the server, with the version of the server. Runs in Docker where there is no dpkg-deb.
#
# The needed version of libadwaita is not in Depends on purpose: on an older Ubuntu apt would answer with unmet
# dependencies, while the window itself says in plain words what it needs (needs.py), and opens after an upgrade of
# the system without being installed again.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v dpkg-deb >/dev/null || exec docker run --rm -v "$(cd .. && pwd):/w" ${VERSO_BUILD:+-e VERSO_BUILD} ubuntu:26.04 /w/desktop/dev/deb.sh
station=..
version=$(sed -n 's/^version = "\(.*\)"/\1/p' $station/Cargo.toml | head -1)
# as in the package of the server: a prerelease sorts before its release, a local build is 0.0.1~dev+STAMP
deb_version=$(sed 's/-/~/' <<<"$version")${VERSO_BUILD:+"~dev+$VERSO_BUILD"}
P=$(mktemp -d)/verso-desktop
share=$P/usr/share/verso
for file in *.py; do
    case $file in test_*) ;; *) install -Dm644 "$file" "$share/desktop/$file" ;; esac
done
chmod 755 "$share/desktop/station.py"
install -Dm644 -t "$share/desktop/i18n" i18n/*.json
install -Dm644 -t "$share/icons" ../icons/verso.svg ../icons/verso-monitoring-symbolic.svg
install -Dm644 ../icons/verso.svg "$P/usr/share/icons/hicolor/scalable/apps/org.verso.Station.svg"
install -Dm644 -t "$P/usr/share/applications" org.verso.Station.desktop
mkdir -p "$P/usr/share/doc/verso-desktop"
cat >"$P/usr/share/doc/verso-desktop/copyright" <<COPYRIGHT
Verso is under the Mozilla Public License 2.0: https://mozilla.org/MPL/2.0/. The source code of this version:
https://github.com/GESS32/verso, tag station-v$version.
COPYRIGHT
mkdir -p "$P/usr/bin" "$P/DEBIAN"; ln -s ../share/verso/desktop/station.py "$P/usr/bin/verso-desktop"
# a window needs a station of its own version or newer; a local build goes with whatever is installed
needs="verso-station (>= $deb_version)"; [ -z "${VERSO_BUILD:-}" ] || needs=verso-station
cat >"$P/DEBIAN/control" <<CONTROL
Package: verso-desktop
Version: $deb_version
Architecture: all
Maintainer: GESS32 <GESS32@users.noreply.github.com>
Homepage: https://github.com/GESS32/verso
Bugs: https://github.com/GESS32/verso/issues
Depends: $needs, python3, python3-gi, gir1.2-gtk-4.0, gir1.2-adw-1, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good
Recommends: gstreamer1.0-libav, ffmpeg
Section: utils
Priority: optional
Installed-Size: $(du -sk "$P/usr" | cut -f1)
Description: window of Verso Station
 Tasks and their results, engines, tools, paired devices and the load of the
 machine in one window, for the computer the station runs on.
 .
 The window needs Ubuntu 26.04 or newer. The station itself does not need it.
CONTROL
cat >"$P/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
[ "$1" != configure ] || py3compile -p verso-desktop /usr/share/verso/desktop || true
POSTINST
cat >"$P/DEBIAN/prerm" <<'PRERM'
#!/bin/sh
set -e
py3clean -p verso-desktop || true
PRERM
chmod 755 "$P/DEBIAN/postinst" "$P/DEBIAN/prerm"
mkdir -p $station/deb
deb=$station/deb/verso-desktop_${deb_version}_all.deb
dpkg-deb --root-owner-group -Zxz --build "$P" "$deb" >/dev/null
chown --reference=$station $station/deb "$deb"
echo "${deb#"$station/"}"
