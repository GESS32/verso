#!/bin/bash
# The app's Verso client (Verso.swift) against verso-mock: pairing and the profile, several addresses, the station,
# consent, permissions, a run, the chat proxy with /mcp. Starts the mock if it is down; the CLI profile goes to a
# temporary folder. PORT — the mock on another port, when 8792 is taken by another one.
#   apps/deck/macos/dev/verso-check.sh
set -e
cd "$(dirname "$0")/.."
export PORT=${PORT:-8792}
export VERSO_MOCK=http://127.0.0.1:$PORT
curl -sf -m2 $VERSO_MOCK/health >/dev/null || {
  ../../station/dev/mock-server.sh --quiet >/tmp/verso-mock.log 2>&1 &
  for _ in $(seq 90); do curl -sf -m2 $VERSO_MOCK/health >/dev/null && break; sleep 2; done
}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
swiftc -swift-version 5 -parse-as-library -o "$TMP/verso-check" \
  dev/verso-check.swift Sources/Station/{Verso,ChatProxy}.swift Sources/App/I18n.swift ../../../shared/swift/VersoTrust.swift
VERSO_CONFIG="$TMP/verso/config.json" "$TMP/verso-check"
