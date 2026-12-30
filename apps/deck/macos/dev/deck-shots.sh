#!/bin/bash
# Pictures of the Deck settings window for a design review: OUT_DIR/settings-<pane>-<light|dark>.png, in English,
# the whole window at 2x.   apps/deck/macos/dev/deck-shots.sh OUT_DIR
# What the pictures show is decided by the app itself (apps/deck/macos/Sources/Deck/DeckSettings.swift) and by the mock station it
# is asked about: this builds a copy of the app with an identifier and a config of its own, replaces its binary by
# dev/deck-shots.swift and runs that. The installed Deck (io.github.gess32.verso.deck) and ~/.config/verso are not
# touched; the copy never starts as the app — no login item, no menu bar icon — and its window is drawn far outside
# the screen. About a minute, on a Mac with Docker.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
out=${1:?usage: deck-shots.sh OUT_DIR}
# the usual port of the mock; where another one already answers, the next free port
port=8792
while curl -sf -m2 -o /dev/null "http://127.0.0.1:$port/health"; do
    echo "port $port has a station of its own: taking the next free one"
    port=$((port + 1))
    [ "$port" -le 8802 ] || { echo "no free port near 8792" >&2; exit 1; }
done
mkdir -p "$out"
tmp=$(mktemp -d); id=io.github.gess32.verso.media
finish() {
    # the mock of this run: the one that maps its own 8792 onto our host port (a filter on the port alone misses it)
    for c in $(docker ps --format '{{.ID}} {{.Ports}}' | awk -v p="127.0.0.1:$port->" 'index($0, p) { print $1 }'); do
        docker stop -t 2 "$c" >/dev/null
    done
    defaults delete $id 2>/dev/null || true; rm -f "$HOME/Library/Preferences/$id.plist"   # delete leaves an empty file
    rm -rf "$tmp"
}
trap finish EXIT
PORT=$port "$root/server/dev/mock-server.sh" --quiet --scenario empty >"$tmp/mock.log" 2>&1 &

app="$tmp/Verso Deck.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp -R "$root/mac/Resources/i18n/"*.lproj "$app/Contents/Resources/"   # the texts of the window
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Verso Deck</string>
  <key>CFBundleDisplayName</key><string>Verso Deck</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <!-- the copy has an identifier of its own, so its settings are apart from the installed Deck's -->
  <key>CFBundleIdentifier</key><string>$id</string>
  <key>CFBundleExecutable</key><string>Verso</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0</string>
  <key>LSUIElement</key><true/>
</dict></plist>
PLIST
echo mock-admin-token >"$tmp/token"   # the token of the mock, as a profile of Verso CLI keeps it
echo "{\"current\": \"shots\", \"profiles\": {\"shots\": {\"url\": \"http://127.0.0.1:$port\", \"token_file\": \"$tmp/token\"}}}" >"$tmp/config.json"

cd "$root/mac"
# -D DECK_CHECK: the app's own @main stays out, deck-shots.swift is the program here
swiftc -swift-version 5 -parse-as-library -D DECK_CHECK -o "$app/Contents/MacOS/Verso" \
    dev/deck-shots.swift Sources/*/*.swift ../../../shared/swift/VersoTrust.swift
for _ in $(seq 120); do curl -sf -m2 -o /dev/null "http://127.0.0.1:$port/health" && break; sleep 1; done
curl -sf -m2 -o /dev/null "http://127.0.0.1:$port/health" || { echo "the mock station did not come up" >&2; cat "$tmp/mock.log" >&2; exit 1; }

# VERSO_CONFIG: the profile of the copy points at the mock, and the window gets its tools from it
VERSO_CONFIG="$tmp/config.json" VERSO_CHAT_PROXY_PORT=8799 "$app/Contents/MacOS/Verso" "$out" \
    -AppleLanguages '(en)' -AppleLocale en_US
ls -l "$out"
