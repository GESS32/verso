#!/bin/bash
# Try the repository and the installer before a release, with the packages of apps/station/deb and a key made for this run:
#   [DEBS=DIR] [INSTALLER=FILE] apps/station/packaging/apt/test.sh [IMAGE...]     default: ubuntu:24.04 ubuntu:26.04
# INSTALLER is the install.sh of another release: with a prerelease the site keeps the one of the last release.
set -euo pipefail
debs=$(cd "${DEBS:-$(dirname "$0")/../../deb}" && pwd)
installer=$(realpath "${INSTALLER:-$(dirname "$0")/install.sh}")
cd "$(dirname "$0")"
[ $# -gt 0 ] || set -- ubuntu:24.04 ubuntu:26.04
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
APT_SIGNING_KEY=$(docker run --rm ubuntu:24.04 bash -c '
    { apt-get update -qq && apt-get install -y -qq --no-install-recommends gnupg; } >/dev/null 2>&1
    export GNUPGHOME=$(mktemp -d)
    gpg --batch --quiet --passphrase "" --quick-generate-key "Verso test key" rsa3072 sign 1d 2>/dev/null
    gpg --batch --armor --export-secret-keys')
export APT_SIGNING_KEY
mkdir "$work/site"; cp "$installer" "$work/site/install.sh"
./repository.sh "$debs" "$work/site/apt"
pids=() failed=0
for image in "$@"; do ./check.sh "$work/site" "$image" >"$work/${image//[:\/]/-}.log" 2>&1 & pids+=($!); done
for image in "$@"; do
    wait "${pids[0]}" || failed=1; pids=("${pids[@]:1}")
    echo "$image:"; cat "$work/${image//[:\/]/-}.log"
done
exit $failed
