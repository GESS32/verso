#!/bin/bash
# Put Deck, for both kinds of Mac, into a disk image: apps/deck/macos/dev/dmg.sh DIR
# Nothing is installed. The app has no Developer ID signature yet: docs/deck.md says how to open it the first time.
set -euo pipefail
mkdir -p "${1:?where to put the image}"; out=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
ARCHS="arm64 x86_64" ./build-app.sh --out "$work/image"
app="$work/image/Verso Deck.app"
plist() { /usr/libexec/PlistBuddy -c "Print $1" "$app/Contents/Info.plist"; }
codesign --verify --strict "$app"
[ "$(lipo -archs "$app/Contents/MacOS/Verso")" = "x86_64 arm64" ] || { echo "not for both kinds of Mac" >&2; exit 1; }
for minimum in $(vtool -show-build "$app/Contents/MacOS/Verso" | sed -n 's/^ *minos //p'); do
    [ "$minimum" = "$(plist LSMinimumSystemVersion)" ] || { echo "the program asks for macOS $minimum" >&2; exit 1; }
done
ln -s /Applications "$work/image/Applications"
dmg="$out/Verso-Deck-${NAME_VERSION:-$(plist CFBundleShortVersionString)}.dmg"
hdiutil create -quiet -ov -volname "Verso Deck" -srcfolder "$work/image" -format UDZO "$dmg"
hdiutil verify -quiet "$dmg"
echo "$dmg"
