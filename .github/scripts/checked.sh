#!/bin/bash
# Wait until these jobs of CI are green for a commit of main: .github/scripts/checked.sh COMMIT JOB...
# CI checks every commit of main in full, so a release waits for that instead of doing it again. Needs gh and jq.
# In a workflow it also names that run, for the packages to be taken from it: the output "run".
#   WAIT=15 seconds between the questions, TRIES=200 of them
set -euo pipefail
commit=$1; shift
ask() { gh api "repos/$GITHUB_REPOSITORY/actions/$1" --jq "$2"; }
for ((i = 1; i <= ${TRIES:-200}; i++)); do
    [ $i = 1 ] || sleep "${WAIT:-15}"
    # an answer that did not come is asked for again
    run=$(ask "workflows/ci.yml/runs?head_sha=$commit&event=push&branch=main" '.workflow_runs[0].id // empty') || continue
    [ -n "$run" ] || { echo "no run of CI for $commit yet"; continue; }
    jobs=$(ask "runs/$run/jobs?per_page=100" '.jobs[] | "\(.name) \(.conclusion // "waiting")"') || continue
    left=()
    for job in "$@"; do
        state=$(sed -n "s/^$job //p" <<<"$jobs")
        case $state in
            success) ;;
            waiting | '') left+=("$job") ;;
            *) echo "::error::$job of $commit: $state, see https://github.com/$GITHUB_REPOSITORY/actions/runs/$run"; exit 1 ;;
        esac
    done
    if [ ${#left[@]} = 0 ]; then
        echo "checked in main: $*"; [ -z "${GITHUB_OUTPUT:-}" ] || echo "run=$run" >>"$GITHUB_OUTPUT"
        exit
    fi
    echo "waiting for ${left[*]}"
done
echo "::error::CI did not finish for $commit"; exit 1
