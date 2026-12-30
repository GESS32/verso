#!/bin/bash
# Screenshots and checks of the Atoll tab on the mock, in WebKit (Playwright in Docker — nothing is installed on the Mac).
# The parts (each language, the behaviour) do not depend on each other: each runs in its own container, side by side.
#   apps/deck/macos/dev/panel-shots.sh [out-dir]      default /tmp/verso-panel-shots
cd "$(dirname "$0")/.." || exit 1
OUT=${1:-/tmp/verso-panel-shots}
mkdir -p "$OUT" || exit 1
PARTS=(ru en behaviour)
pids=()
for part in "${PARTS[@]}"; do
  docker run --rm -v "$PWD:/mac:ro" -v "$OUT:/out" -v verso-pip:/root/.cache/pip -w /mac mcr.microsoft.com/playwright/python:v1.49.0-noble \
    sh -c "pip install -q --root-user-action=ignore playwright==1.49.0 >/dev/null 2>&1; python3 dev/panel-shots.py /out $part" \
    >"$OUT/$part.log" 2>&1 &
  pids+=($!)
done
rc=0
for i in "${!PARTS[@]}"; do
  wait "${pids[$i]}" || rc=1
  echo "== ${PARTS[$i]}"; cat "$OUT/${PARTS[$i]}.log"
done
exit $rc
