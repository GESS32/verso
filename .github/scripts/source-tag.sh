#!/bin/bash
# The tag that a release of these sources of the station has or would have: .github/scripts/source-tag.sh
set -euo pipefail
cd "$(dirname "$0")/../.."
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' apps/station/Cargo.toml)
echo "station-v${version:?no version in apps/station/Cargo.toml}"
