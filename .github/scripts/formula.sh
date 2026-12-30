#!/bin/bash
# Fill in a formula of .github/tap for a release: .github/scripts/formula.sh NAME VERSION FILE TAP_DIR
# FILE is what the formula downloads: the source of a deck-v* tag for verso-deck, the archive of a station-v* release for verso.
set -euo pipefail
name=$1 version=$2 file=$3 tap=$4
case $version in *-*) echo "$version: a prerelease does not go into the tap" >&2; exit 1 ;; esac
# a fix of an old version must not take the newer one from those who have it
has=$(sed -n 's/^ *url ".*[-v]\([0-9][0-9.]*[0-9]\)[-.].*/\1/p' "$tap/Formula/$name.rb" 2>/dev/null | head -1 || true)
if [ -n "$has" ] && [ "$has" != "$version" ] && [ "$(printf '%s\n' "$has" "$version" | sort -V | tail -1)" = "$has" ]; then
    echo "the tap has $name $has, newer than $version: it stays"; exit
fi
sum=$(shasum -a 256 "$file" | cut -d' ' -f1)
mkdir -p "$tap/Formula"
cp "$(dirname "$0")/../tap/README.md" "$tap/"
sed "s/@VERSION@/$version/g; s/@SHA256@/$sum/" "$(dirname "$0")/../tap/Formula/$name.rb" >"$tap/Formula/$name.rb"
echo "$name $version $sum"
