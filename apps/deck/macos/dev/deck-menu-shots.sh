#!/bin/bash
# Pictures of the Verso Deck menu and its windows for a review: OUT_DIR/<what>-<lang>-<light|dark>.png at 2x.
#   apps/deck/macos/dev/deck-menu-shots.sh OUT_DIR          the real run: a Mac with Docker; about a minute the first time (the mock builds)
#   ONLY=all|outcomes|job apps/deck/macos/dev/deck-menu-shots.sh OUT_DIR     a part of them
#   apps/deck/macos/dev/deck-menu-shots.sh --build-only     build the picture program and exit, showing nothing
# The states are the app's own (apps/deck/macos/Sources/) against a mock station (apps/station/dev/mock-server.sh): a copy of the app
# with an identifier, a port and a config of its own, the binary replaced by dev/deck-menu-shots.swift. The installed
# Deck, its settings, ~/.config/verso, ~/.pi, ~/.config/opencode and the login items are not touched, and the real
# station is never asked. The menus open on the user's screen — the whole run takes under a minute there: every
# picture program below has its own hard limit (a seconds argument inside it, and a kill behind it from here).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
build_only=0; out=""
case ${1:-} in
    --build-only) build_only=1 ;;
    "") echo "usage: deck-menu-shots.sh OUT_DIR | --build-only" >&2; exit 2 ;;
    *) out=$1 ;;
esac

tmp=$(mktemp -d)
id=io.github.gess32.verso.menushots
app="$tmp/Verso Deck.app"

build() {
    cd "$root/mac"
    ./build-app.sh --out "$tmp" >"$tmp/build.log" 2>&1 || { cat "$tmp/build.log" >&2; exit 1; }   # for its texts and icon
    rm "$app/Contents/MacOS/Verso"
    # the copy has an identifier of its own, so its settings are apart from the installed Deck's
    plutil -replace CFBundleIdentifier -string $id "$app/Contents/Info.plist"
    # -D DECK_CHECK: the app's own @main stays out, deck-menu-shots.swift is the program here
    swiftc -swift-version 5 -parse-as-library -D DECK_CHECK -o "$app/Contents/MacOS/Verso" \
        dev/deck-menu-shots.swift Sources/*/*.swift ../../../shared/swift/VersoTrust.swift
}

if [ "$build_only" = 1 ]; then
    build
    rm -rf "$tmp"
    echo "built, nothing shown"
    exit 0
fi

port=8792
while curl -sf -m2 -o /dev/null "http://127.0.0.1:$port/health"; do
    echo "port $port has a station of its own: taking the next free one"
    port=$((port + 1))
    [ "$port" -le 8802 ] || { echo "no free port near 8792" >&2; exit 1; }
done
mkdir -p "$out"
finish() {
    # the mock of this run: the one that maps its own 8792 onto our host port (a filter on the port alone misses it)
    for c in $(docker ps --format '{{.ID}} {{.Ports}}' | awk -v p="127.0.0.1:$port->" 'index($0, p) { print $1 }'); do
        docker stop -t 2 "$c" >/dev/null
    done
    defaults delete $id 2>/dev/null || true; rm -f "$HOME/Library/Preferences/$id.plist"   # delete leaves an empty file
    rm -rf "$tmp"
}
trap finish EXIT
PORT=$port "$root/server/dev/mock-server.sh" --quiet --scenario default --update-available 9.9.9 >"$tmp/mock.log" 2>&1 &

build
echo mock-admin-token >"$tmp/token"   # the token of the mock, as a profile of Verso CLI keeps it
echo "{\"current\": \"Home station\", \"profiles\": {\"Home station\": {\"url\": \"http://127.0.0.1:$port\", \"token_file\": \"$tmp/token\"}}}" >"$tmp/config.json"
head -c 3000000 /dev/zero >"$tmp/interview.mp4"   # the file for the tool's form; the mock does not look inside

for _ in $(seq 120); do curl -sf -m2 -o /dev/null "http://127.0.0.1:$port/health" && break; sleep 1; done
curl -sf -m2 -o /dev/null "http://127.0.0.1:$port/health" || { echo "the mock station did not come up" >&2; cat "$tmp/mock.log" >&2; exit 1; }

# One launch per language and appearance: the language is read once at the start (I18n.swift). Each has a hard limit of
# its own; the kill behind it is for a hung program.
shot() {
    local limit=$1; shift
    "$@" &
    local pid=$!
    ( sleep "$limit"; kill -9 "$pid" 2>/dev/null ) &
    local guard=$!
    wait "$pid" || echo "the picture program stopped with an error or the time limit"
    kill "$guard" 2>/dev/null || true
    wait "$guard" 2>/dev/null || true
}
run_shots() {   # MODE LANG DARK SECONDS EXTRA-ARGS...
    local mode=$1 lang=$2 dark=$3 secs=$4; shift 4
    shot $((secs + 3)) env VERSO_CONFIG="$tmp/config.json" VERSO_CHAT_PROXY_PORT=8797 \
        "$app/Contents/MacOS/Verso" "$out" "$lang" "$mode" $dark $((secs - 3)) "$tmp/interview.mp4" "$@"
}
# the first launch takes all the pictures; the others the menu "a task runs", a form and the pairing in another appearance or language
want() { [ -z "${ONLY:-}" ] || [ "$ONLY" = "$1" ]; }
! want all || run_shots all en 0 33 -AppleLanguages '(en)' -AppleLocale en_US
if want job; then
    run_shots job en 1 14 -AppleLanguages '(en)' -AppleLocale en_US
    run_shots job ru 0 14 -AppleLanguages '(ru)' -AppleLocale ru_RU
    run_shots job zh-Hans 0 14 -AppleLanguages '(zh-Hans)' -AppleLocale zh_CN
fi
# last: it ends without a station, with the config of the copy deleted
! want outcomes || run_shots outcomes en 0 33 -AppleLanguages '(en)' -AppleLocale en_US

ls -l "$out"
