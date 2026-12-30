#!/bin/bash
# Every check of the package from apps/station/deb/ at once, on both Ubuntus: apps/station/dev/package-check.sh [OLD_DEB...]
# Each OLD_DEB, a package of an earlier release, is also installed first and upgraded. Runs on the host with Docker.
set -euo pipefail
cd "$(dirname "$0")"
logs=$(mktemp -d); trap 'rm -rf "$logs"' EXIT
names=() pids=() failed=0
start() { local name=$1; shift; "$@" >"$logs/$name" 2>&1 </dev/null & names+=("$name"); pids+=($!); }
finish() {
    local i
    for i in "${!pids[@]}"; do
        if wait "${pids[$i]}"; then echo "== ${names[$i]}"; else failed=1; echo "== ${names[$i]}: FAILED"; fi
        cat "$logs/${names[$i]}"
    done
    names=() pids=()
}
for image in ubuntu:24.04 ubuntu:26.04; do
    start "install-$image" ./deb-check.sh "$image"
    start "service-$image" ./service-check.sh "$image"
done
finish   # the upgrades after them: with several old packages it would be too much for one machine
for image in ubuntu:24.04 ubuntu:26.04; do
    n=0; for old in "$@"; do n=$((n + 1)); start "upgrade-$n-$image" ./deb-check.sh "$image" "$old"; done
done
finish
exit $failed
