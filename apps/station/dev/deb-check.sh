#!/bin/bash
# Install the package from apps/station/deb/ on a clean Ubuntu and follow the Quickstart: apps/station/dev/deb-check.sh [IMAGE] [OLD_DEB]
# With OLD_DEB, a package of the previous release, that one goes first and is then upgraded: its work must stay.
# Runs on the host with Docker; the server is started directly, as systemd does not run in the container.
set -euo pipefail
cd "$(dirname "$0")/.."
deb=$(ls -t deb/verso-station_*.deb | head -1)   # the latest build, not the highest version
# The same permissions as dev/run.sh: the tool sandbox needs namespaces.
old=/dev/null; [ -z "${2:-}" ] || old=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
exec docker run --rm -i --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
    --security-opt systempaths=unconfined -v "$PWD/$deb:/tmp/verso.deb:ro" -v "$old:/tmp/old.deb:ro" "${1:-ubuntu:26.04}" bash -s <<'CHECK'
set -euo pipefail
bad() { echo "FAIL: package: $1"; cat /tmp/server.log 2>/dev/null; exit 1; }
export DEBIAN_FRONTEND=noninteractive
first=/tmp/verso.deb; [ ! -s /tmp/old.deb ] || first=/tmp/old.deb
apt-get update -qq && apt-get install -y -qq $first ffmpeg >/tmp/apt.log 2>&1 || { tail -20 /tmp/apt.log; bad "apt install"; }
echo "ok  package: installed with $(dpkg-query -W -f '${Version}' verso-station), bubblewrap $(dpkg-query -W -f '${Version}' bubblewrap); apt took $SECONDS s"
useradd -m user
su - user -s /bin/bash <<'USER'
set -euo pipefail
bad() { echo "FAIL: package: $1"; cat /tmp/server.log; exit 1; }
# What the systemd unit starts.
/usr/bin/verso-station 2>/tmp/server.log &
for _ in $(seq 50); do verso status >/dev/null 2>&1 && break; sleep 0.1; done
verso status >/dev/null || bad "verso status without a profile"
ffmpeg -nostdin -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest clip.mp4
verso tools install /usr/share/verso/tools/extract-audio >install.log 2>&1 || bad "installing the official package"
[ -s /tmp/old.deb ] || ! grep warning install.log || bad "a warning about an official tool"
verso tools activate verso/extract-audio >/dev/null || bad "activating the official package"
RUN=$(verso runs create verso/extract-audio --file video=clip.mp4 2>/dev/null)
verso runs wait "$RUN" --timeout 1m --json >run.json || bad "the run"
verso artifacts download "$(grep -o '"art_[0-9a-f]*"' run.json | head -1 | tr -d '"')" --output clip.wav >/dev/null
[ -s clip.wav ] || bad "no result"
! grep -q "not isolated" /tmp/server.log || bad "tools are not isolated"
grep -q "on http://127.0.0.1:8790" /tmp/server.log && ! grep -q "network access" /tmp/server.log || bad "listens beyond this machine"
echo "ok  package: Quickstart — status without a profile, the official package installed, a sandboxed FFmpeg run, the result downloaded; only loopback"
echo "$RUN" >run.id
kill %1; wait %1 || true
USER
[ -s /tmp/old.deb ] || exit 0
was=$(dpkg-query -W -f '${Version}' verso-station)
apt-get install -y -qq /tmp/verso.deb >/tmp/apt.log 2>&1 || { tail -20 /tmp/apt.log; bad "apt upgrade from $was"; }
now=$(dpkg-query -W -f '${Version}' verso-station)
[ "$now" = "$(dpkg-deb -f /tmp/verso.deb Version)" ] && [ "$now" != "$was" ] || bad "the upgrade left $now"
su - user -s /bin/bash <<'USER'
set -euo pipefail
bad() { echo "FAIL: package: $1"; cat /tmp/server.log; exit 1; }
/usr/bin/verso-station 2>/tmp/server.log &
for _ in $(seq 50); do verso status >/dev/null 2>&1 && break; sleep 0.1; done
verso status >/dev/null || bad "the new version does not open the old data"
grep -q '"succeeded"' <<<"$(verso runs view "$(cat run.id)" --json)" || bad "the finished run is gone after the upgrade"
verso runs download "$(cat run.id)" --output-dir kept >/dev/null && [ -n "$(ls kept)" ] || bad "its file is gone after the upgrade"
verso run verso/extract-audio video=clip.mp4 -o again --timeout 1m >/dev/null 2>&1 || bad "the installed tool does not run after the upgrade"
kill %1; wait %1 || true
USER
echo "ok  package: upgraded from $was to $now, the run, its file and the installed tool stay"
CHECK
