#!/bin/bash
# Build "Verso Deck.app" (the Verso client in the Mac's menu bar) from Sources/ and Resources/ and install it.
# Only swiftc from the Command Line Tools is needed (xcode-select --install), no third-party programs.
# Station key pinning is the file shared with iOS, shared/swift/VersoTrust.swift.
#   apps/deck/macos/build-app.sh            build, install into ~/Applications and launch
#   apps/deck/macos/build-app.sh --check    check the menus without installing (dev/deck-check.swift) and the agent commands (dev/agent-check.py, dev/agent-config-check.py, dev/openidea-acp-*check.py) and the language of apps/deck/macos/ and shared/
#   apps/deck/macos/build-app.sh --out DIR  build only: put "Verso Deck.app" into DIR, install and launch nothing
#   ARCHS="arm64 x86_64" …           for both kinds of Mac; by default only for this one. --check takes one: x86_64 needs Rosetta
#   APP_DIR=/Applications apps/deck/macos/build-app.sh
set -e
if [[ ${1:-} == --out ]]; then mkdir -p "${2:?--out needs a directory}"; set -- --out "$(cd "$2" && pwd)"; fi
cd "$(dirname "$0")"
VERSION=$(cat ../VERSION)   # of the next release, tag deck-v$VERSION (CONTRIBUTING.md)
FULL=${NAME_VERSION:-$VERSION}   # with the stage of a prerelease, 0.1.0-rc.1: macOS allows three numbers only
MACOS=13.0     # the oldest one Deck runs on
APP_DIR=${APP_DIR:-$HOME/Applications}
APP="$APP_DIR/Verso Deck.app"
BUILD=$(mktemp -d)
trap 'rm -rf "$BUILD"' EXIT

# Atoll rejects a page over 20,000 bytes. The app serves it minified (like minify in AtollPanel.swift) — measured the same way;
# the page reads the panel.* texts separately, from /i18n
PANEL=$(perl -0pe 's/<!--.*?-->//gs; s{/\*.*?\*/}{}gs; s{^[ \t]*//[^\n]*\n}{}gm; s/^[ \t]+//gm' Resources/atoll-panel.html | wc -c)
[ "$PANEL" -le 20000 ] || { echo "atoll-panel.html: ~$PANEL bytes > 20,000 — Atoll will reject it" >&2; exit 1; }
mkdir -p "$BUILD/Verso Deck.app/Contents/MacOS" "$BUILD/Verso Deck.app/Contents/Resources"
sources=(Sources/*/*.swift ../../../shared/swift/VersoTrust.swift)
if [[ ${1:-} == --check ]]; then
  python3 lang-check.py
  python3 dev/agent-check.py
  python3 dev/agent-config-check.py
  python3 dev/openidea-acp-check.py
  python3 dev/openidea-acp-opencode-check.py
  # -target as below: an API newer than MACOS must fail here, not only in the real build
  swiftc -swift-version 5 -parse-as-library -target "${ARCHS:-$(uname -m)}-apple-macos$MACOS" -D DECK_CHECK -o "$BUILD/deck-check" dev/deck-check.swift "${sources[@]}"
  VERSO_CONFIG="$BUILD/config.json" "$BUILD/deck-check"
  exit 0
fi
# -target: without it the program asks for the macOS it was built on, not for the MACOS promised in Info.plist
pids=() parts=()
for arch in ${ARCHS:-$(uname -m)}; do
  swiftc -O -swift-version 5 -parse-as-library -target "$arch-apple-macos$MACOS" -o "$BUILD/Verso-$arch" "${sources[@]}" & pids+=($!)
  parts+=("$BUILD/Verso-$arch")
done
for pid in "${pids[@]}"; do wait "$pid"; done
lipo -create "${parts[@]}" -output "$BUILD/Verso Deck.app/Contents/MacOS/Verso"
cp Resources/*.{html,css,js,py} "$BUILD/Verso Deck.app/Contents/Resources/"
cp Resources/icons/*.svg "$BUILD/Verso Deck.app/Contents/Resources/"
# app icon (dialogs, Finder, login items): the iOS icon on the macOS grid — 824 px of 1024, the rest transparent
ICONSET="$BUILD/Verso.iconset"; mkdir -p "$ICONSET"
sips -s format png -z 824 824 ../../../shared/design/app-icon/verification/AppIcon_1024.png --out "$BUILD/icon.png" >/dev/null
sips --padToHeightWidth 1024 1024 "$BUILD/icon.png" >/dev/null
for n in 16 32 128 256 512; do
  sips -z $n $n "$BUILD/icon.png" --out "$ICONSET/icon_${n}x${n}.png" >/dev/null
  sips -z $((n * 2)) $((n * 2)) "$BUILD/icon.png" --out "$ICONSET/icon_${n}x${n}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$BUILD/Verso Deck.app/Contents/Resources/AppIcon.icns"
cp -R Resources/i18n/*.lproj "$BUILD/Verso Deck.app/Contents/Resources/"
cat > "$BUILD/Verso Deck.app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Verso Deck</string>
  <key>CFBundleDisplayName</key><string>Verso Deck</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array>$(for d in Resources/i18n/*.lproj; do n=${d##*/}; printf '<string>%s</string>' "${n%.lproj}"; done)</array>
  <!-- for good: settings, the Atoll permission, the login item and updates are tied to it -->
  <key>CFBundleIdentifier</key><string>io.github.gess32.verso.deck</string>
  <key>CFBundleExecutable</key><string>Verso</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>VersoVersion</key><string>$FULL</string>
  <key>CFBundleVersion</key><string>$(git log -1 --format=%ct 2>/dev/null || date +%s)</string>
  <key>LSMinimumSystemVersion</key><string>$MACOS</string>
  <key>LSUIElement</key><true/>
  <!-- tailnet addresses are not local to ATS, and it refuses the station's self-signed certificate there before the app's own check; the key stays pinned (VersoTrust.swift) -->
  <key>NSAppTransportSecurity</key><dict>
    <key>NSAllowsLocalNetworking</key><true/>
    <key>NSExceptionDomains</key><dict>
      <key>100.64.0.0/10</key><dict><key>NSExceptionAllowsInsecureHTTPLoads</key><true/></dict>
      <key>ts.net</key><dict><key>NSIncludesSubdomains</key><true/><key>NSExceptionAllowsInsecureHTTPLoads</key><true/></dict>
    </dict>
  </dict>
</dict></plist>
PLIST
codesign --force -s - "$BUILD/Verso Deck.app"
if [[ ${1:-} == --out ]]; then
  rm -rf "$2/Verso Deck.app" && mv "$BUILD/Verso Deck.app" "$2/" && echo "Built: $2/Verso Deck.app"
  exit 0
fi

# coding agents on the station's model: three names of one script inside the app
mkdir -p "$HOME/bin"
for a in claude pi opencode; do ln -sfn "$APP/Contents/Resources/verso-agent.py" "$HOME/bin/verso-$a"; done

# A relaunch cuts every request that goes through Deck's proxy, also those of other agents: wait until it is idle
busy() { lsof -nP -iTCP:8077 -sTCP:ESTABLISHED >/dev/null 2>&1; }
busy && echo "Waiting: someone is using the station's model through Verso Deck (127.0.0.1:8077)"
for _ in $(seq 600); do busy || break; sleep 1; done
if busy; then
  echo "Still in use after 10 minutes, Verso Deck was not relaunched: run apps/deck/macos/build-app.sh later" >&2; exit 1
fi

# install and relaunch
pkill -x Verso 2>/dev/null || true
# pkill only sends SIGTERM: while the old instance is still exiting, `open` hands it a reopen event
# (-600 procNotFound) instead of launching the new one, and the app silently stays closed.
for _ in $(seq 50); do
  pgrep -x Verso >/dev/null || break
  sleep 0.1
done
pkill -9 -x Verso 2>/dev/null || true
mkdir -p "$APP_DIR"
rm -rf "$APP"
cp -R "$BUILD/Verso Deck.app" "$APP"
open "$APP"
echo "Done: $APP, and in $HOME/bin: verso-claude, verso-pi, verso-opencode"
case ":$PATH:" in *":$HOME/bin:"*) ;; *) echo "Add ~/bin to PATH: echo 'export PATH=\"\$HOME/bin:\$PATH\"' >> ~/.zshrc" ;; esac
