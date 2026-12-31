#!/bin/bash
# The tests of the window on a clean Ubuntu 26.04, each in a process and on a screen of its own, that nobody sees:
#   apps/station/desktop/dev/check.sh [NAME...]       default: all of them, as `test_station.py --list` names them
# Runs on the host with Docker. JOBS=5 of them at once.
set -euo pipefail
cd "$(dirname "$0")/.."
docker build -q -t verso-desktop-dev dev >/dev/null
# the folder above: the tests also read a few files of the station
exec docker run --rm -v "$(cd .. && pwd):/w:ro" -e JOBS="${JOBS:-5}" verso-desktop-dev bash -c '
set -uo pipefail
export GSK_RENDERER=cairo PYTHONDONTWRITEBYTECODE=1 LANG=C.UTF-8 XDG_RUNTIME_DIR=/run/user/0
mkdir -p -m 700 "$XDG_RUNTIME_DIR" /tmp/failed
test=/w/desktop/test_station.py
one() {
    timeout 90 dbus-run-session -- mutter --headless --wayland --no-x11 --wayland-display="w-$1" --virtual-monitor 1920x1200 -- \
        env GDK_BACKEND=wayland WAYLAND_DISPLAY="w-$1" python3 "$test" --only "$1" >"/tmp/$1.log" 2>&1
    # not by the exit code: that one is the compositor'"'"'s
    grep -qx done "/tmp/$1.log" || { echo "FAIL  $1"; grep -A40 Traceback "/tmp/$1.log" || tail -15 "/tmp/$1.log"; touch "/tmp/failed/$1"; }
}
export -f one; export test
names=("$@"); [ $# -gt 0 ] || mapfile -t names < <(python3 "$test" --list)
[ ${#names[@]} -gt 0 ] || exit 1
printf "%s\n" "${names[@]}" | xargs -P "$JOBS" -I{} bash -c "one {}"
failed=$(ls /tmp/failed | wc -l)
[ "$failed" = 0 ] || { echo "$failed of ${#names[@]} failed"; exit 1; }
echo "ok  window: ${#names[@]} tests with libadwaita $(dpkg-query -W -f "\${Version}" gir1.2-adw-1)"
' check "$@"
