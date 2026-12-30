#!/bin/bash
# Which checks a change needs: git diff --name-only … | .github/scripts/changes.sh
# Prints station=true|false and deck=true|false. A file it does not know needs both; the texts are always checked.
set -euo pipefail
station=false deck=false
while IFS= read -r file; do
    case $file in
        apps/station/*) station=true ;;
        apps/deck/* | .github/tap/* | .github/scripts/tap-*.sh | .github/scripts/formula.sh) deck=true ;;
        docs/* | skills/* | *.md | llms.txt | .github/ISSUE_TEMPLATE/* | .github/pages/*) ;;
        *) station=true deck=true ;;
    esac
done
echo "station=$station"
echo "deck=$deck"
