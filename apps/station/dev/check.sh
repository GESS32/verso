#!/bin/bash
# Checks inside the container: apps/station/dev/run.sh dev/check.sh [what...]
#   (nothing)    everything in turn; apps/station/dev/run.sh without arguments runs the scenarios at once instead
#   quick        English-only code, fmt, clippy, unit tests: the loop after an edit
#   build        the binaries the scenarios run (done anyway before the first scenario, unless VERSO_CHECK_BUILT)
#   <scenario>   only these end-to-end scenarios with the real binaries: core restart mock lan chat comfyui pipelines
#                station queue queue-bench trust isolation tools (several may be given, also after quick)
# Each stage prints one line with its time; its output goes to target/check/<stage>.log and is shown only on failure.
set -euo pipefail
cd /src
LOGS=/src/target/check; mkdir -p "$LOGS"
export VERSO_UPDATE_CHECK=off   # no scenario asks GitHub; core turns it on against its own list
SCENARIOS=(core restart mock lan chat comfyui pipelines station queue queue-bench trust isolation tools)
START=$SECONDS

stage() {
    local name=$1 t=$SECONDS rc=0; shift
    "$@" >"$LOGS/$name.log" 2>&1 </dev/null || rc=$?
    if [ $rc = 0 ]; then printf 'ok    %-10s %4ds\n' "$name" $((SECONDS - t)); return; fi
    printf 'FAIL  %-10s %4ds  exit %d; the full log: apps/station/dev/run.sh cat target/check/%s.log\n' "$name" $((SECONDS - t)) $rc "$name"
    # The reason comes before the logs a scenario prints after it.
    grep -a '^FAIL' "$LOGS/$name.log" | head -n 5 || true
    tail -n 40 "$LOGS/$name.log"
    exit 1
}
english() {
    # lines marked cyrillic-ok hold test data in other languages; the translation maps of a manifest are cut
    # out before the second look
    if LC_ALL=C.UTF-8 grep -rnP "[\p{Cyrillic}\p{Han}\p{Hiragana}\p{Katakana}]" crates examples tools dev --exclude="*.md" | grep -v cyrillic-ok |
        sed -E '/\.json:/s/("(titles|summaries|group_titles|confirms|descriptions)": \{|\{ "en": )[^{}]*\}//g' |
        LC_ALL=C.UTF-8 grep -P "[\p{Cyrillic}\p{Han}\p{Hiragana}\p{Katakana}]"; then
        echo "code, comments and output must be in English"; return 1
    fi
}
quick() {
    stage english english
    stage fmt cargo fmt --check
    stage clippy cargo clippy --all-targets --locked -q -- -D warnings
    stage test cargo test --locked -q
}

[ $# -gt 0 ] || set -- quick "${SCENARIOS[@]}"
for what in "$@"; do
    [ "$what" = quick ] || [ "$what" = build ] || [[ " ${SCENARIOS[*]} " == *" $what "* ]] ||
        { echo "unknown check: $what (quick, build or one of: ${SCENARIOS[*]})" >&2; exit 2; }
done
for what in "$@"; do
    if [ "$what" = quick ]; then quick; continue; fi
    [ -n "${VERSO_CHECK_BUILT:-}" ] || { stage build cargo build --locked -q; VERSO_CHECK_BUILT=1; }
    [ "$what" != build ] || continue
    stage "$what" bash "dev/$what.sh"
done
echo "All checks passed in $((SECONDS - START))s: $*"
