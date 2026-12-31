#!/bin/bash
# Install the window from apps/station/deb/ on a clean Ubuntu, beside the server, and open it as its launcher does:
#   apps/station/desktop/dev/deb-check.sh [IMAGE]       default: ubuntu:26.04; on an older one the page of needs.py must open instead
# Runs on the host with Docker; the screen is a virtual one.
set -euo pipefail
cd "$(dirname "$0")/../.."
window=$(ls -t deb/verso-desktop_*.deb | head -1)
server=$(ls -t deb/verso-station_*.deb | head -1)
exec docker run --rm -i -v "$PWD/$window:/tmp/window.deb:ro" -v "$PWD/$server:/tmp/server.deb:ro" "${1:-ubuntu:26.04}" bash -s <<'CHECK'
set -euo pipefail
bad() { echo "FAIL: window: $1"; tail -25 /tmp/log 2>/dev/null; exit 1; }
export DEBIAN_FRONTEND=noninteractive
{ apt-get update -qq && apt-get install -y -qq /tmp/server.deb /tmp/window.deb; } >/tmp/log 2>&1 || bad "apt install"
apt-get install -y -qq --no-install-recommends xvfb xauth x11-utils dbus desktop-file-utils >/tmp/log 2>&1 || bad "preparing the check"
desktop-file-validate /usr/share/applications/org.verso.Station.desktop >/tmp/log 2>&1 || bad "the launcher"
[ -n "$(find /usr/share/verso/desktop -name '*.pyc')" ] || bad "the code is not compiled at the installation"
useradd -m user
cat >/tmp/open.sh <<'OPEN'
export GSK_RENDERER=cairo LANG=C.UTF-8
verso-station 2>/dev/null & 
for _ in $(seq 50); do verso status >/dev/null 2>&1 && break; sleep 0.1; done
verso-desktop 2>/tmp/window.log & window=$!
for _ in $(seq 100); do xwininfo -root -tree | grep -q '"Verso Station"' && break; sleep 0.1; done
sleep 3; xwininfo -root -tree | grep '"Verso Station"' >/tmp/window.txt
kill -0 $window || exit 1
OPEN
su - user -c "dbus-run-session -- xvfb-run -a -s '-screen 0 1200x900x24' bash /tmp/open.sh" >/tmp/log 2>&1 || { cat /tmp/window.log >>/tmp/log; bad "it does not stay open"; }
! grep -q Traceback /tmp/window.log || { cp /tmp/window.log /tmp/log; bad "a traceback"; }
version=$(dpkg-query -W -f '${Version}' verso-desktop) adw=$(dpkg-query -W -f '${Version}' gir1.2-adw-1)
if dpkg --compare-versions "$adw" ge 1.7; then
    ! grep -q 'needs Ubuntu' /tmp/window.log || bad "it says the system is too old"
    echo "ok  window: $version opens with libadwaita $adw"
else
    grep -q 'needs Ubuntu' /tmp/window.log || bad "no word about what it needs"
    echo "ok  window: $version explains itself with libadwaita $adw"
fi
apt-get remove -y -qq verso-desktop >/tmp/log 2>&1 || bad "apt remove"
[ ! -e /usr/share/verso/desktop ] && [ ! -e /usr/bin/verso-desktop ] && [ -d /usr/share/verso/tools ] || bad "something is left after the removal, or too much is gone"
echo "ok  window: removed without a trace, the station stays"
CHECK
