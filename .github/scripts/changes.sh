#!/bin/bash
# Which checks a change needs: git diff --name-only … | .github/scripts/changes.sh
# Prints station=true|false and deck=true|false. A file it does not know needs both; the texts are always checked.
set -euo pipefail
station=false deck=false
while IFS= read -r file; do
    case $file in
        # Deck does not read the contract, and the checks of the texts run for every change
        apps/station/* | shared/api/* | .github/workflows/release-station.yml) station=true ;;
        .github/scripts/released-debs.sh | .github/scripts/source-tag.sh | .github/scripts/rust-cache.sh) station=true ;;
        apps/deck/* | .github/tap/* | .github/scripts/tap-*.sh | .github/scripts/formula.sh | .github/workflows/release-deck.yml) deck=true ;;
        docs/* | skills/* | *.md | llms.txt | .github/ISSUE_TEMPLATE/* | .github/pages/*) ;;
        .github/scripts/check.sh | .github/scripts/check-texts.py | .github/scripts/site.* | .github/scripts/release-test.sh) ;;
        *) station=true deck=true ;;
    esac
done
echo "station=$station"
echo "deck=$deck"
