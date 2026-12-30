#!/bin/bash
# May this tag be released: .github/scripts/check-tag.sh TAG
# It names the version in the sources, is annotated and stands on a commit of main. Needs the whole history.
set -euo pipefail
tag=$1; version=${tag#*-v}
bad() { echo "::error::$tag: $1"; exit 1; }
case $tag in
    station-v*)
        source=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' apps/station/Cargo.toml) ;;
    deck-v*)   # macOS wants three numbers, so the stage of a prerelease is only in the tag
        source=$(cat apps/deck/VERSION)$(sed -n 's/^[0-9.]*//p' <<<"$version") ;;
    *) bad "not a tag of a product" ;;
esac
grep -qE '^[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$' <<<"$version" || bad "not a version like 0.1.0 or 0.1.0-rc.1"
[ "$version" = "$source" ] || bad "the sources say $source"
git fetch -q --force origin "refs/tags/$tag:refs/tags/$tag"   # checkout leaves only the commit of a tag
[ "$(git cat-file -t "refs/tags/$tag")" = tag ] || bad "make it with git tag -a: its text begins the release notes"
git merge-base --is-ancestor "$tag^{commit}" origin/main || bad "its commit is not in main"
echo "$tag: $(git rev-parse --short "$tag^{commit}")"
