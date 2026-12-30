#!/bin/bash
# Install a formula from a checkout of the tap and test it: .github/scripts/tap-check.sh TAP_DIR NAME [FILE]
# FILE stands in for what the formula downloads, when it is not published yet. The formula must be committed in TAP_DIR.
# It installs into the Homebrew that PATH names; tap-test.sh takes a throwaway one.
set -euo pipefail
tap=$(cd "$1" && pwd) full=gess32/tap/$2
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ANALYTICS=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_INSTALL_CLEANUP=1
brew tap gess32/tap "$tap"
brew trust --formula "$full"
brew style "$full"
if [ -n "${3:-}" ]; then
    download=$(brew --cache --build-from-source "$full")
    mkdir -p "$(dirname "$download")"; cp "$3" "$download"
fi
brew audit --strict "$full"
brew install --formula "$full"
brew test "$full"
