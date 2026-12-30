#!/bin/bash
# The newest release of the station that is not a prerelease: .github/scripts/newest-release.sh TAG
# Only published ones count, and TAG, which is about to be. By version and not by date, as a fix of an old version may
# come later. Before the first one — TAG.
set -euo pipefail
tag=$1
published=$("$(dirname "$0")/published.sh")   # on its own: inside the line below a failure would go unnoticed
newest=$(printf '%s\n' "$published" "$tag" | { grep -E '^station-v[0-9.]+$' || true; } | sort -V | tail -1)
echo "${newest:-$tag}"
