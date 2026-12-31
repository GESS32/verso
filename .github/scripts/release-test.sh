#!/bin/bash
# The scripts that decide what a release puts online, with a gh that answers from a file or fails.
#   .github/scripts/release-test.sh        needs jq
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
export GITHUB_REPOSITORY=owner/repo PATH="$tmp:$PATH" RELEASES="$tmp/releases" ASKED="$tmp/asked" RUNS="$tmp/runs" JOBS="$tmp/jobs"
cat >"$tmp/gh" <<'GH'
#!/bin/bash
# the releases are a file with a tag and "draft" or "published" in each line; whatever changes or downloads one is written down
case "$1 $2" in
    "api --paginate") [ -e "$RELEASES" ] || { echo "HTTP 502" >&2; exit 1; }
        jq -Rn '[inputs | split(" ") | {tag_name: .[0], draft: (.[1] == "draft")}]' "$RELEASES" | jq -r "${*: -1}" ;;
    "api repos/"*) case $2 in *"/ci.yml/runs?"*) file=$RUNS ;; *) file=$JOBS ;; esac
        [ -e "$file" ] || { echo "HTTP 502" >&2; exit 1; }
        jq -r "${*: -1}" "$file" ;;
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

# a release goes on only when the checks of its commit in main are green
checked() { WAIT=0 TRIES=2 ./checked.sh abc station texts >/dev/null 2>&1; }
jobs() { jq -n --arg station "$1" '{jobs: [{name: "station", conclusion: (if $station == "" then null else $station end)}, {name: "texts", conclusion: "success"}, {name: "deck", conclusion: "failure"}]}' >"$JOBS"; }
! checked || bad "without an answer a commit counts as checked"
echo '{"workflow_runs": []}' >"$RUNS"; jobs success; ! checked || bad "a commit without a run of CI counts as checked"
echo '{"workflow_runs": [{"id": 7}]}' >"$RUNS"; checked || bad "a green commit is refused, or the job of another product stops it"
GITHUB_OUTPUT=$tmp/output checked && [ "$(cat "$tmp/output")" = run=7 ] || bad "the run to take the packages from is not named"
for state in "" failure cancelled skipped; do jobs "$state"; ! checked || bad "a commit counts as checked with a job that is '$state'"; done

changes() { [ "$(printf '%s\n' $1 | ./changes.sh | xargs)" = "station=$2 deck=$3" ] || bad "the checks for $1"; }
changes "apps/station/Cargo.toml apps/station/Cargo.lock README.md" true false
changes "apps/deck/VERSION docs/deck.md" false true
changes "README.md docs/media/notch.gif skills/verso/SKILL.md" false false
changes "shared/api/openapi.json .github/workflows/release-station.yml .github/scripts/released-debs.sh" true false
changes ".github/scripts/check-texts.py .github/pages/index.html" false false; changes "shared/swift/VersoTrust.swift" true true
changes ".github/workflows/ci.yml" true true; changes "something/new" true true
echo "ok"
