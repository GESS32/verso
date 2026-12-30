#!/bin/bash
# The built dependencies of the station, kept between the runs of CI. Never for a release: its packages are built anew.
#   .github/scripts/rust-cache.sh mount DIR   the volumes of apps/station/dev/run.sh become folders in DIR
#   .github/scripts/rust-cache.sh trim DIR    leave only the dependencies: the code of Verso is built every time
set -euo pipefail
what=$1; dir=$2
case $what in
    mount)
        for volume in cargo target; do
            mkdir -p "$dir/$volume"
            docker volume create --opt type=none --opt o=bind --opt device="$(cd "$dir/$volume" && pwd)" "verso-$volume" >/dev/null
        done ;;
    trim)   # the files belong to root, as the container made them
        sudo rm -rf "$dir"/target/check "$dir"/target/.run.* "$dir"/target/*/incremental "$dir"/target/*/build/verso* "$dir"/cargo/src
        sudo find "$dir/target" -maxdepth 2 -type f -name '*verso*' -delete
        sudo chown -R "$(id -u):$(id -g)" "$dir"
        du -sh "$dir"/* ;;
    *) echo "mount or trim" >&2; exit 2 ;;
esac
