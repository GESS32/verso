#!/bin/bash
# Make the draft of a release, or refresh the files of the one that waits: .github/scripts/draft-release.sh TAG TITLE FILE...
# The notes begin with the text of the tag. PRERELEASE=1 marks it a prerelease whatever the tag is called.
set -euo pipefail
tag=$1 title=$2; shift 2
git fetch -q --force origin "refs/tags/$tag:refs/tags/$tag"
# from the list: "gh release view" fails alike when there is none and when GitHub does not answer
state=$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" --jq ".[] | select(.tag_name == \"$tag\") | .draft")
if [ -n "$state" ]; then
    [ "$state" = true ] || { echo "::error::$tag is published already, its files do not change"; exit 1; }
    gh release upload "$tag" --clobber -- "$@"   # the edited notes stay
    exit
fi
case ${PRERELEASE:-}$tag in 1* | *-v*-*) kind=--prerelease ;; *) kind=--prerelease=false ;; esac
git tag -l --format='%(contents:subject)%0a%0a%(contents:body)' "$tag" |
    gh release create "$tag" --draft --verify-tag "$kind" --latest=false --title "$title" --notes-file - -- "$@"
