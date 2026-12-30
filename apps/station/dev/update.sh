#!/bin/bash
# Update Verso on this machine from the checkout: build the package, install it, wait until the service runs the new
# build, and restart the tray. Queued runs, results, tokens and tools are kept: the server notices the new package,
# starts no new runs and restarts by itself after the running ones (crates/verso-station/src/restart.rs).
#   apps/station/dev/update.sh          wait for that; a server that does not restart by itself is restarted when idle
#   apps/station/dev/update.sh --now    restart at once: a run in progress fails with execution_interrupted, a pipeline step starts again
set -euo pipefail
cd "$(dirname "$0")/.."
now=
case "${1:-}" in
    --now) now=1 ;;
    "") ;;
    *) echo "usage: apps/station/dev/update.sh [--now]" >&2; exit 2 ;;
esac

# Each build gets its own stamp: apt installs it over the one before, and the server reports the stamp it was built with.
VERSO_BUILD="$(date -u +%Y%m%d%H%M%S).g$(git rev-parse --short HEAD)"
[ -z "$(git status --porcelain -- . ../../shared)" ] || VERSO_BUILD+=".dirty"
export VERSO_BUILD
echo "building $VERSO_BUILD"
deb=$(dev/run.sh dev/deb.sh | tail -1)
echo "installing $deb (installed: $(dpkg-query -W -f '${Version}' verso-station 2>/dev/null || echo none))"
# In a terminal — sudo; without one (the tray) — a password dialog.
if [ -t 0 ]; then asroot=sudo; else asroot=pkexec; fi
# this checkout is what must run, even when its version is lower than the installed one
$asroot apt-get install -y -q --allow-downgrades "$PWD/$deb" >/dev/null

if ! systemctl --user is-enabled -q verso-station 2>/dev/null; then
    echo "installed; the verso-station user service is not enabled, start it yourself"
    exit 0
fi
# The service takes its settings from server.env, not from this shell.
env_file=${XDG_CONFIG_HOME:-$HOME/.config}/verso/server.env
data=$(sed -n 's/^VERSO_DATA_DIR=//p' "$env_file" 2>/dev/null | tail -1)
data=${data:-${XDG_DATA_HOME:-$HOME/.local/share}/verso}
# The server writes the address it listens on.
status() { curl -fs -H "Authorization: Bearer $(cat "$data/token")" "$(cat "$data/address" 2>/dev/null || echo http://127.0.0.1:8790)/api/v1/status"; }
want=$(dpkg-query -W -f '${Version}' verso-station | sed 's/~/-/g')
systemctl --user daemon-reload   # the package rewrites the unit file; without it systemd warns and may keep an old copy
idle=0
while [ -z "$now" ] && systemctl --user is-active -q verso-station; do
    read -r version running < <(status | jq -r '"\(.server_version) \(.runs.running)"' || echo "none 0")
    [ "$version" != "$want" ] || break
    # 40 s: the server has restarted by itself long before, unless answers or an engine inside the service hold it
    if [ "$running" = 0 ]; then idle=$((idle + 1)); else idle=0; echo "waiting for $running running run(s) to finish; --now restarts at once"; fi
    [ $idle -lt 5 ] || break
    sleep 10
done
[ "${version:-}" = "$want" ] || systemctl --user restart verso-station
for _ in $(seq 50); do
    got=$(status | jq -r .server_version) && [ "$got" = "$want" ] && break
    sleep 0.2
done
[ "${got:-}" = "$want" ] || { echo "the service answers with ${got:-nothing} instead of $want: journalctl --user -u verso-station" >&2; exit 1; }
echo "Verso $got is running"
# The tray runs from this checkout and takes the new code too; without a tray there is nobody to ask.
if gdbus call --session --dest org.verso.Tray --object-path /org/verso/Tray \
    --method org.gtk.Actions.Activate restart '[]' '{}' >/dev/null 2>&1; then echo "the tray restarts"; fi
