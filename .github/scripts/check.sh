#!/bin/bash
# The texts and the automation of the repository: links, language, secrets, workflows and shell scripts.
#   .github/scripts/check.sh        needs Docker, python3 and jq
set -euo pipefail
cd "$(dirname "$0")/../.."
logs=$(mktemp -d); trap 'rm -rf "$logs"' EXIT
names=() pids=()
check() { local name=$1; shift; "$@" >"$logs/$name" 2>&1 & names+=("$name"); pids+=($!); }
docker_run() { docker run --rm -v "$PWD:/repo:ro" -w /repo "$@"; }

check language python3 .github/scripts/check-texts.py
# only the links inside the repository: the web fails for reasons of its own
check links docker_run --network none lycheeverse/lychee:0.24.2 --offline --include-fragments --no-progress \
    --exclude-path '(^|/)target/' '**/*.md' llms.txt
# the same pages as the site has them, and its front page
site() {
    mkdir "$logs/pages"; python3 .github/scripts/site.py . "$logs/pages" main
    docker run --rm --network none -v "$logs/pages:/site:ro" -w /site lycheeverse/lychee:0.24.2 --offline --include-fragments \
        --no-progress '**/*.md' llms.txt index.html
}
check site site
check releases .github/scripts/release-test.sh
check secrets docker_run --network none zricethezav/gitleaks:v8.30.1 dir . --no-banner --redact --verbose
# actionlint does not know `queue` of a concurrency group yet
check workflows docker_run --network none rhysd/actionlint:1.7.12 -no-color -ignore 'unexpected key "queue" for "concurrency"' .github/workflows/*.yml
scripts=(); while IFS= read -r script; do scripts+=("$script"); done < <(find .github apps shared skills -name '*.sh' -not -path '*/target/*')
# but for cp -r, the same in GNU and BSD, and grep -q after a pipe, harmless while the output is short
check shell docker_run --network none koalaman/shellcheck:v0.12.0 --severity=warning --exclude=SC2336,SC2337 "${scripts[@]}"

failed=0
for i in "${!pids[@]}"; do
    if wait "${pids[$i]}"; then echo "ok    ${names[$i]}"; grep '^::warning' "$logs/${names[$i]}" || true
    else failed=1; echo "FAIL  ${names[$i]}"; cat "$logs/${names[$i]}"; fi
done
exit $failed
