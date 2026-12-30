#!/bin/bash
# Put the documentation, llms.txt and the installer into the site: .github/scripts/site.sh TAG SITE_DIR
# They come from the newest published release of the station that is not a prerelease: nobody should read about what they
# cannot install. Before the first one they come from TAG.
set -euo pipefail
tag=$1; site=$(cd "$2" && pwd)
git fetch -q --force origin 'refs/tags/station-v*:refs/tags/station-v*'
tag=$("$(dirname "$0")/newest-release.sh" "$tag")
source=$(mktemp -d); trap 'rm -rf "$source"' EXIT
git archive "$tag" | tar -x -C "$source"
echo "the documentation of $tag"
python3 "$(dirname "$0")/site.py" "$source" "$site" "$tag"
