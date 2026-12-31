#!/bin/bash
# Every check of the package from apps/station/deb/ at once, on both Ubuntus: [IMAGES=ubuntu:24.04] apps/station/dev/package-check.sh [OLD_DEB...]
# Each OLD_DEB, a package of an earlier release, is also installed first and upgraded. Runs on the host with Docker.
set -euo pipefail
cd "$(dirname "$0")"
read -ra images <<<"${IMAGES:-ubuntu:24.04 ubuntu:26.04}"
logs=$(mktemp -d); trap 'rm -rf "$logs"' EXIT
names=() pids=() failed=0
# the seconds of each part: a slow one is most often apt downloading
timed() { local begun=$SECONDS status=0; "$@" || status=$?; echo "$((SECONDS - begun)) s"; return $status; }
start() { local name=$1; shift; timed "$@" >"$logs/$name" 2>&1 </dev/null & names+=("$name"); pids+=($!); }
finish() {
    local i
    for i in "${!pids[@]}"; do
        if wait "${pids[$i]}"; then echo "== ${names[$i]}"; else failed=1; echo "== ${names[$i]}: FAILED"; fi
        cat "$logs/${names[$i]}"
    done
    names=() pids=()
}
# The first installation is on a clean system. The rest get one with the programs of the checks in it: downloading FFmpeg and
# systemd for each of them took most of the time, and what the package itself needs still comes with it.
ready() { echo "verso-check:${1#*:}"; }
prepare() {
    docker build -q -t "$(ready "$1")" - >/dev/null <<DOCKERFILE
FROM $1
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq systemd systemd-sysv dbus-user-session ffmpeg curl jq >/dev/null
DOCKERFILE
}
service() { prepare "$1" && ./service-check.sh "$(ready "$1")"; }
upgrade() { prepare "$1" && ./deb-check.sh "$(ready "$1")" "$2"; }   # Docker does it once for all of them
for image in "${images[@]}"; do
    start "install-$image" ./deb-check.sh "$image"
    start "service-$image" service "$image"
done
# on both the upgrades go after them: with several old packages it would be too much for one machine
[ ${#images[@]} = 1 ] || finish
for image in "${images[@]}"; do
    n=0; for old in "$@"; do n=$((n + 1)); start "upgrade-$n-$image" upgrade "$image" "$old"; done
done
finish
exit $failed
