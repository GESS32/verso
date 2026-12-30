#!/bin/bash
# Install from a built site on a clean Ubuntu, the way a user does:
#   apps/station/packaging/apt/check.sh SITE_DIR [IMAGE]
# SITE_DIR has install.sh and apt/. Checks install.sh, both channels, and that apt refuses a changed index.
set -euo pipefail
site=$(cd "$1" && pwd)
exec docker run --rm -i -v "$site:/site:ro" "${2:-ubuntu:24.04}" bash -s <<'CHECK'
set -euo pipefail
bad() { echo "FAIL: apt: $1"; tail -20 /tmp/log 2>/dev/null; exit 1; }
export DEBIAN_FRONTEND=noninteractive
{ apt-get update -qq && apt-get install -y -qq curl python3 sudo; } >/tmp/log 2>&1 || bad "preparing the container"
useradd -m user; echo "user ALL=(ALL) NOPASSWD: ALL" >/etc/sudoers.d/user
cp -r /site /srv/site; cd /srv/site
python3 -m http.server --bind 127.0.0.1 8000 >/dev/null 2>&1 &
for _ in $(seq 50); do curl -fs http://127.0.0.1:8000/install.sh -o /dev/null && break; sleep 0.1; done
arch=$(dpkg --print-architecture)
newest() { sed -n 's/^Version: //p' "apt/dists/$1/main/binary-$arch/Packages" | while read -r v; do
    [ -n "${n:-}" ] && dpkg --compare-versions "$v" lt "$n" || n=$v; echo "$n"; done | tail -1; }
setup() { su user -c "curl -fsSL http://127.0.0.1:8000/install.sh | VERSO_SITE=http://127.0.0.1:8000 VERSO_CHANNEL=$1 sh" >/tmp/log 2>&1; }

for channel in stable beta; do
    want=$(newest $channel)
    if [ -z "$want" ]; then
        # the very first prerelease: stable is there, signed and empty
        ! setup $channel || bad "$channel has no package, but the script reports success"
        grep -q "Unable to locate package verso-station" /tmp/log || bad "$channel is empty, but apt says something else"
        echo "ok  apt: $channel is empty for now"; continue
    fi
    setup $channel || bad "install.sh, $channel"
    got=$(dpkg-query -W -f '${Version}' verso-station)
    [ "$got" = "$want" ] || bad "$channel: installed $got instead of $want"
    [ "$(verso --version)" = "verso $(tr '~' - <<<"$want")" ] || bad "$channel: verso says $(verso --version)"
    su user -c 'verso-station --help' >/dev/null || bad "$channel: verso-station does not start"
    echo "ok  apt: install.sh, $channel: $got ($arch)"
done

# someone changes the index on the way: apt must notice
rm -rf /var/lib/apt/lists/*; sed -i 's/^Origin: Verso/Origin: Other/' apt/dists/*/InRelease; rm -f apt/dists/*/Release.gpg
if apt-get update -o Dir::Etc::sourceparts=/dev/null -o Dir::Etc::sourcelist=/etc/apt/sources.list.d/verso.sources >/tmp/log 2>&1 \
    && ! grep -qE 'BADSIG|not signed|invalid' /tmp/log; then bad "apt accepted a changed index"; fi
echo "ok  apt: a changed index is refused"
CHECK
