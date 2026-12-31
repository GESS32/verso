#!/bin/bash
# Packages of Verso Station from the published releases. Needs gh and dpkg.
#   .github/scripts/released-debs.sh before TAG ARCH DIR   the release and the prerelease right before TAG: to upgrade from
#   .github/scripts/released-debs.sh keep TAG DIR          those that stay in the APT repository beside TAG
set -euo pipefail
what=$1 tag=$2; shift 2
# with the window (verso-desktop) where the release has one
if [ "$what" = before ]; then patterns=(--pattern "verso-station_*_$1.deb"); shift; else patterns=(--pattern "verso-station_*.deb" --pattern "verso-desktop_*.deb"); fi
dir=$1; mkdir -p "$dir"
case $what in before) releases=1 prereleases=1 ;; keep) releases=5 prereleases=3 ;; *) echo "before or keep" >&2; exit 2 ;; esac

deb_version() { sed 's/^station-v//; s/-/~/' <<<"$1"; }
# newest first, by version and not by date: a fix of an old version may come later
tags=$("$(dirname "$0")/published.sh" | while read -r t; do echo "$(deb_version "$t") $t"; done | sort -rV | cut -d' ' -f2)
for t in $tags; do
    [ "$t" != "$tag" ] || continue
    if [ "$what" = before ] && dpkg --compare-versions "$(deb_version "$t")" gt "$(deb_version "$tag")"; then continue; fi
    case $t in
        *-v*-*) [ $prereleases -gt 0 ] || continue; prereleases=$((prereleases - 1)) ;;
        *) [ $releases -gt 0 ] || continue; releases=$((releases - 1)) ;;
    esac
    echo "$t"
    gh release download "$t" --repo "$GITHUB_REPOSITORY" "${patterns[@]}" --dir "$dir"
done
