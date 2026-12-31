#!/bin/sh
# Install Verso Station on Ubuntu: add its signed APT repository and install the package verso-station.
#   curl -fsSL https://gess32.github.io/verso/install.sh | sh
#   curl -fsSL https://gess32.github.io/verso/install.sh | VERSO_CHANNEL=beta sh     # prereleases too
# It asks for your password through sudo, starts nothing and opens nothing to the network. On a computer with a desktop it
# also says how to add the window of the station, a package of its own. The same by hand and how to
# undo it: https://github.com/GESS32/verso/blob/main/docs/quickstart.md
set -eu

SITE=${VERSO_SITE:-https://gess32.github.io/verso}
CHANNEL=${VERSO_CHANNEL:-stable}
KEY=/etc/apt/keyrings/verso.gpg
SOURCES=/etc/apt/sources.list.d/verso.sources

die() { echo "verso: $1" >&2; exit 1; }

# all in functions: a download that breaks off runs nothing
main() {
    case $CHANNEL in stable | beta) ;; *) die "VERSO_CHANNEL is stable or beta, not $CHANNEL" ;; esac
    [ "$(uname -s)" = Linux ] || die "the station runs on Ubuntu; for a Mac see https://github.com/GESS32/verso/blob/main/docs/deck.md"
    ID='' VERSION_ID=0
    # shellcheck source=/dev/null
    [ ! -r /etc/os-release ] || . /etc/os-release
    if [ "$ID" != ubuntu ] || [ "${VERSION_ID%%.*}" -lt 24 ]; then
        [ -n "${VERSO_ANY_SYSTEM:-}" ] || die "made for Ubuntu 24.04 and newer, this is ${PRETTY_NAME:-another system}. To try anyway, set VERSO_ANY_SYSTEM=1"
        command -v apt-get >/dev/null || die "this system has no apt-get"
    fi
    arch=$(dpkg --print-architecture)
    case $arch in amd64 | arm64) ;; *) die "there is no package for $arch" ;; esac
    kernel=$(uname -r)
    if ! dpkg --compare-versions "${kernel%%-*}" ge 6.2; then
        echo "verso: warning: Linux $kernel is too old for the tool sandbox, the station needs 6.2 or newer" >&2
    fi
    if [ "$(id -u)" = 0 ]; then sudo=''; else
        command -v sudo >/dev/null || die "sudo is needed, or run this as root"
        sudo=sudo
    fi

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    curl -fsSL "$SITE/apt/verso.gpg" -o "$tmp/verso.gpg" || die "cannot download the key from $SITE"
    cat >"$tmp/verso.sources" <<SOURCES_FILE
Types: deb
URIs: $SITE/apt
Suites: $CHANNEL
Components: main
Architectures: $arch
Signed-By: $KEY
SOURCES_FILE
    echo "Adding the repository $SITE/apt ($CHANNEL) and installing verso-station"
    $sudo install -d -m 0755 /etc/apt/keyrings
    $sudo install -m 0644 "$tmp/verso.gpg" "$KEY"
    $sudo install -m 0644 "$tmp/verso.sources" "$SOURCES"
    # stdin is this script when it comes through a pipe: apt must not read it
    $sudo apt-get update -q </dev/null
    $sudo env DEBIAN_FRONTEND=noninteractive apt-get install -y -q verso-station </dev/null

    cat <<NEXT

Verso Station $(dpkg-query -W -f '${Version}' verso-station) is installed. It is not running yet. Start it as your user:

  systemctl --user enable --now verso-station
  verso status

Then the first job: https://github.com/GESS32/verso/blob/main/docs/quickstart.md#first-job
NEXT
    window
}

# a word about the window, only where there is a desktop to open it on and the channel has it
window() {
    [ -n "$(ls /usr/share/wayland-sessions /usr/share/xsessions 2>/dev/null)" ] || return 0
    apt-cache show verso-desktop >/dev/null 2>&1 || return 0
    echo
    if [ "$ID" = ubuntu ] && [ "${VERSION_ID%%.*}" -lt 26 ]; then
        echo "The window of the station needs Ubuntu 26.04 or newer. Here the verso command does the same work."
    else
        echo "To see jobs, engines and files in a window:  sudo apt install verso-desktop"
    fi
}

main
