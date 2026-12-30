#!/bin/bash
# The scripts that decide what a release puts online, with a gh that answers from a file or fails.
#   .github/scripts/release-test.sh        needs jq
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
export GITHUB_REPOSITORY=owner/repo PATH="$tmp:$PATH" RELEASES="$tmp/releases" ASKED="$tmp/asked"
cat >"$tmp/gh" <<'GH'
#!/bin/bash
# the releases are a file with a tag and "draft" or "published" in each line; whatever changes or downloads one is written down
case "$1 $2" in
    "api --paginate") [ -e "$RELEASES" ] || { echo "HTTP 502" >&2; exit 1; }
        jq -Rn '[inputs | split(" ") | {tag_name: .[0], draft: (.[1] == "draft")}]' "$RELEASES" | jq -r "${*: -1}" ;;
    "release download") echo "$3" >>"$ASKED" ;;
    *) echo "$1 $2" >>"$ASKED" ;;
esac
GH
printf '#!/bin/sh\n' >"$tmp/git"; chmod +x "$tmp/gh" "$tmp/git"
bad() { echo "FAIL: $1"; exit 1; }
newest() { [ "$(./newest-release.sh "$1")" = "$2" ] || bad "the newest beside $1 is not $2"; }

: >"$RELEASES"; newest station-v0.1.0-rc.1 station-v0.1.0-rc.1
released() { printf '%s published\n' "$@"; }
{ released station-v0.9.0 station-v0.10.0 station-v0.11.0-rc.1 deck-v9.0.0; echo "station-v0.13.0 draft"; } >"$RELEASES"
newest station-v0.9.1 station-v0.10.0; newest station-v0.11.0 station-v0.11.0; newest station-v0.12.0-rc.1 station-v0.10.0

built="station-v0.11.0-rc.1 station-v0.9.0 station-v0.10.0 "
./unchanged.sh station-v0.10.1 "$built" || bad "nothing has changed"
./unchanged.sh station-v0.10.0 "station-v0.9.0 station-v0.11.0-rc.1" || bad "the release itself does not count"
released station-v0.10.2 >>"$RELEASES"
! ./unchanged.sh station-v0.10.1 "$built" >/dev/null || bad "the site of before would drop station-v0.10.2"

released station-v0.{1,2,3,4,5}.0 station-v0.12.0-{rc.1,rc.2,rc.3} >>"$RELEASES"
rm -f "$ASKED"; ./released-debs.sh keep station-v0.10.1 "$tmp/debs" >/dev/null
[ "$(sort -V "$ASKED" | xargs)" = "station-v0.4.0 station-v0.5.0 station-v0.9.0 station-v0.10.0 station-v0.10.2 station-v0.12.0-rc.1 station-v0.12.0-rc.2 station-v0.12.0-rc.3" ] ||
    bad "the APT repository keeps other releases: $(xargs <"$ASKED")"

draft() { rm -f "$ASKED"; ./draft-release.sh station-v0.10.1 Title file 2>/dev/null; }
draft && grep -q "release create" "$ASKED" || bad "no new draft"
echo "station-v0.10.1 draft" >>"$RELEASES"; draft && [ "$(cat "$ASKED")" = "release upload" ] || bad "the draft that waits is not refreshed"
sed "s/^station-v0.10.1 draft/station-v0.10.1 published/" "$RELEASES" >"$tmp/list"; mv "$tmp/list" "$RELEASES"; ! draft >/dev/null && [ ! -e "$ASKED" ] || bad "the files of a published release changed"

rm "$RELEASES"   # GitHub does not answer
! ./newest-release.sh station-v0.9.1 >/dev/null 2>&1 || bad "without an answer an old version counts as the newest"
! ./unchanged.sh station-v0.10.1 "" >/dev/null 2>&1 || bad "without an answer the site counts as unchanged"
! ./released-debs.sh keep station-v0.10.1 "$tmp/debs" >/dev/null 2>&1 || bad "without an answer the repository loses its packages"
! draft >/dev/null 2>&1 && [ ! -e "$ASKED" ] || bad "without an answer a second draft is made"
echo "ok"
