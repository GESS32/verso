#!/bin/bash
# Build the `verso` command for this Mac and put it into ~/bin. Rust and the linker stay in Docker: nothing is
# installed into the system. The first build takes about two minutes, later ones seconds.
#   apps/station/packaging/macos/verso-cli.sh                 build and install; BIN_DIR=/some/dir — elsewhere
#   apps/station/packaging/macos/verso-cli.sh --archive DIR   for a release: verso-VERSION-macos.tar.gz for both kinds of Mac; works on Linux too
# It shares the profile and the token with Verso Deck (~/.config/verso).
set -euo pipefail
archive=
if [[ ${1:-} == --archive ]]; then mkdir -p "${2:?--archive needs a directory}"; archive=$(cd "$2" && pwd); fi
cd "$(dirname "$0")"
STATION=$(cd ../.. && pwd)
BIN_DIR=${BIN_DIR:-$HOME/bin}
MACOS=13.0   # the oldest one it runs on, as for Deck
case "$(uname -m)" in arm64) target=aarch64-apple-darwin ;; *) target=x86_64-apple-darwin ;; esac
[ -z "$archive" ] || target=universal2-apple-darwin
rust=$(sed -n 's/^FROM \(rust:[^ ]*\).*/\1/p' "$STATION/dev/Dockerfile")   # the same Rust as the server
docker build -q -t verso-mac-build - >/dev/null <<DOCKERFILE
FROM $rust
RUN apt-get update && apt-get install -y --no-install-recommends python3-pip cmake && rm -rf /var/lib/apt/lists/* \
 && pip install --break-system-packages -q ziglang==0.17.1 cargo-zigbuild==0.25.1 && rustup target add aarch64-apple-darwin x86_64-apple-darwin
WORKDIR /src
DOCKERFILE
OUT=$(mktemp -d); trap 'rm -rf "$OUT"' EXIT
# Its own build directory, not verso-target: the server's checks take turns there. The warning about xcrun is expected.
docker run --rm -v "$STATION:/src:ro" -v "$OUT:/out" -v verso-cargo:/usr/local/cargo/registry \
    -v verso-mac-target:/target -e CARGO_TARGET_DIR=/target -e MACOSX_DEPLOYMENT_TARGET=$MACOS verso-mac-build sh -ec "
        cargo zigbuild --locked --release -q -p verso --target $target
        cp /target/$target/release/verso /out/
        cargo tree --locked -e normal -p verso --target aarch64-apple-darwin --prefix none --format '{p}' >/out/crates
        python3 dev/licenses.py </out/crates >/out/third-party-licenses.txt
        chown $(id -u):$(id -g) /out/*" 2>"$OUT/log" ||
    { cat "$OUT/log" >&2; exit 1; }
if [ "$(uname)" = Darwin ]; then
    codesign --force -s - "$OUT/verso" 2>/dev/null
    "$OUT/verso" --version >/dev/null
fi
if [ -n "$archive" ]; then
    version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$STATION/Cargo.toml")
    tar -czf "$archive/verso-$version-macos.tar.gz" -C "$OUT" verso third-party-licenses.txt
    echo "$archive/verso-$version-macos.tar.gz"
    exit
fi
mkdir -p "$BIN_DIR"
install -m 755 "$OUT/verso" "$BIN_DIR/verso"
echo "Done: $BIN_DIR/verso ($("$BIN_DIR/verso" --version))"
