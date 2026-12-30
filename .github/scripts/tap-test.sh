#!/bin/bash
# Try a formula of .github/tap before the release, on a Mac: .github/scripts/tap-test.sh verso-deck
#   .github/scripts/tap-test.sh verso ARCHIVE     ARCHIVE is made by apps/station/packaging/macos/verso-cli.sh --archive
# Homebrew is downloaded for this run into a temporary folder: the one of this Mac is not touched.
set -euo pipefail
name=$1 file=${2:-}
[ -z "$file" ] || file=$(cd "$(dirname "$file")" && pwd)/$(basename "$file")
cd "$(dirname "$0")/../.."
# not in $TMPDIR: Homebrew does not like its prefix among the temporary files
mkdir -p "$HOME/.cache"; work=$(mktemp -d "$HOME/.cache/verso-tap.XXXXXX"); trap 'rm -rf "$work"' EXIT
case $name in
    verso-deck) version=$(cat apps/deck/VERSION)
        file=$work/source.tar.gz; git archive --prefix="verso-deck-v$version/" -o "$file" HEAD ;;
    verso) version=$(basename "${file:?the archive}" | sed 's/^verso-//; s/-macos.*//') ;;
    *) echo "verso-deck or verso" >&2; exit 2 ;;
esac
.github/scripts/formula.sh "$name" "$version" "$file" "$work/tap"
git -C "$work/tap" init -q
git -C "$work/tap" add -A
git -C "$work/tap" -c user.name=test -c user.email=test@example.invalid commit -q -m test
git clone -q --depth 1 https://github.com/Homebrew/brew "$work/brew"
mkdir "$work/tmp"
export HOMEBREW_CACHE=$work/cache HOMEBREW_LOGS=$work/logs HOMEBREW_TEMP=$work/tmp XDG_CONFIG_HOME=$work/config
export PATH="$work/brew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
if ! .github/scripts/tap-check.sh "$work/tap" "$name" "$file" >"$work/log" 2>&1; then
    tail -60 "$work/log"; for log in "$work/logs/$name"/*.log; do [ ! -e "$log" ] || tail -30 "$log"; done
    exit 1
fi
echo "ok  $name $version: installed by Homebrew and tested"
