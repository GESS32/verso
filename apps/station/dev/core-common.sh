# The server and the helpers of core.sh and restart.sh; sourced by them.
# shellcheck shell=bash disable=SC2034  # who sources it uses the variables
set -euo pipefail
cd /src; cargo build --locked -q
export PATH="/src/target/debug:$PATH"

# On /work (dev/run.sh) when there is one: the disk reserve tests need free space that only this check changes.
T=$(mktemp -d -p /work 2>/dev/null || mktemp -d); cd "$T"; mkdir shared slow
export VERSO_TOOL_WRITE="$T/shared" VERSO_TOOL_READ="$T/slow"
export VERSO_CONFIG="$T/config.json" VERSO_DATA_DIR="$T/data"
SERVER=
trap '[ -z "$SERVER" ] || kill $SERVER 2>/dev/null || true' EXIT
ok() { echo "ok  $*"; }
bad() { echo "FAIL: $*"; cat server.log; exit 1; }
code() { local want=$1 got=0; shift; "$@" >out 2>err || got=$?; [ $got = "$want" ] || { cat err; bad "exit code $got instead of $want: $*"; }; }
start() {
    verso-station 2>>server.log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8790/health >/dev/null && return; sleep 0.1; done
    bad "the server did not start"
}
stop() { kill "-$1" $SERVER; wait $SERVER 2>/dev/null || true; SERVER=; }
API=http://127.0.0.1:8790/api/v1
TOOL=verso/extract-audio
