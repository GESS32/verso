#!/bin/bash
# The tags of the published releases of the station, one in a line: .github/scripts/published.sh
# Without the drafts: a tag alone may still wait for its approval or have been given up. No answer from GitHub is an
# error, never an empty list: the site and the APT repository are built from it.
set -euo pipefail
gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" \
    --jq '.[] | select(.draft | not) | .tag_name | select(startswith("station-v"))'
