#!/bin/sh
# Run a command in the Verso development container; with no arguments (or bare dev/check.sh), the full check.
# Examples: apps/station/dev/run.sh cargo test, apps/station/dev/run.sh dev/check.sh quick station
# Commands share one build directory (the verso-target volume), so they take turns: a second one waits and says for
# what. Otherwise two agents' builds split the CPU and wait for Cargo's lock, and one replaces the binaries the other's
# scenario is running. VERSO_NO_LOCK=1 skips the turn (the long-running mock server).
# The full check runs quick and the build first, then every end-to-end scenario at once, each in its own container:
# the scenarios share ports and look for leftover processes machine-wide, and a container gives each its own.
set -e
cd "$(dirname "$0")/.."
image=verso-dev stage=
[ "$*" != dev/deb.sh ] || { image=verso-package stage=package; }
docker build -q -t $image ${stage:+--target $stage} dev >/dev/null
# bash needs a terminal, and without one -t does not work.
tty=
if [ -t 0 ] && [ -t 1 ]; then tty=-t; fi

# /work: the end-to-end check's own disk. Its free space changes only with the check, while the container's disk is
# shared with the host (on a Mac, with the whole Mac) and its free space drifts under the disk reserve tests.
# exec: tools run scripts from their packages there.
# Tools run in bubblewrap namespaces: Docker's own seccomp and AppArmor forbid them, and its masked /proc prevents
# mounting a new one. slirp4netns gives a tool's namespace its network through /dev/net/tun.
# /shared: the contract files (shared/api), next to /src as in the repository.
container() {
    docker run --rm --init -i $tty ${name:+--name "$name"} --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
        --security-opt systempaths=unconfined --device /dev/net/tun --tmpfs /work:size=4g,exec \
        ${VERSO_PUBLISH:+-p "$VERSO_PUBLISH"} ${VERSO_BUILD:+-e VERSO_BUILD} -e VERSO_CHECKOUT="$PWD" -v "$PWD:/src" -v "$PWD/../../shared:/shared" \
        -v verso-cargo:/usr/local/cargo/registry -v verso-target:/src/target $image "$@"
}
# The turn: flock on a file in the shared volume, so it holds across containers and machines' agents alike.
TURN='exec 9>/src/target/.run.lock
if ! flock -n 9; then echo "waiting for another apps/station/dev/run.sh: $(cat /src/target/.run.who 2>/dev/null)" >&2; flock 9; fi
echo "$1 (since $(date +%T))" >/src/target/.run.who'
# Cargo's fingerprints say only "built", not "built from which checkout": every checkout mounts at /src and shares the
# verso-target volume, so another checkout's build looks fresh and the checks would run that code. When the host path
# differs, drop the build directories of the workspace's own crates only, so those rebuild and the dependencies stay
# built: target/<profile>/build/<package>/<hash>/fingerprint, one profile deeper for a cross build.
# VERSO_NO_LOCK=1 skips the turn and with it this: then another build may be running.
FRESH='if [ -n "$VERSO_CHECKOUT" ] && [ "$VERSO_CHECKOUT" != "$(cat /src/target/.run.from 2>/dev/null)" ]; then
rm -rf /src/target/*/build/verso* /src/target/*/*/build/verso*
echo "$VERSO_CHECKOUT" >/src/target/.run.from
fi'

if [ $# -gt 0 ] && [ "$*" != dev/check.sh ]; then
    [ -n "${VERSO_NO_LOCK:-}" ] || set -- sh -c "$TURN
$FRESH"'
shift; exec "$@"' sh "$*" "$@"
    container "$@"
    exit
fi

# The full check. A holder container keeps the turn for all the containers below. It goes away with this script: on
# exit by the trap, and when the script is killed outright, once the lease this script renews is 30 s old.
holder=verso-turn-$$
LEASE=$(mktemp -d); touch "$LEASE/alive"
(while kill -0 $$ 2>/dev/null; do touch "$LEASE/alive"; sleep 5; done) &
# Killing a docker run client does not always stop its container: the scenarios go by name.
name=
trap 'rm -rf "$LEASE" ${OUT:+"$OUT"}; docker rm -f $holder $(docker ps -aq --filter name=verso-check-$$-) >/dev/null 2>&1 || true' EXIT
trap 'exit 130' INT TERM
docker run -d --rm --name $holder -v verso-target:/src/target -v "$LEASE:/lease" verso-dev sh -c "$TURN"'
echo holding
# The lease is renewed when its mtime changes; the 30 s are measured by the clock of this container alone.
last=; seen=$(date +%s)
while m=$(stat -c %Y /lease/alive 2>/dev/null); do
    [ "$m" = "$last" ] || { last=$m; seen=$(date +%s); }
    [ $(($(date +%s) - seen)) -lt 30 ] || break
    sleep 5
done' sh "full check" >/dev/null
said=
until docker logs $holder 2>/dev/null | grep -q '^holding$'; do
    docker inspect $holder >/dev/null 2>&1 || { echo "the turn holder stopped" >&2; exit 1; }
    if [ -z "$said" ]; then docker logs $holder 2>&1 | grep waiting >&2 && said=1 || true; fi
    sleep 0.5
done
START=$(date +%s)
container sh -c "$FRESH"'
exec dev/check.sh quick build'
OUT=$(mktemp -d); tty=; pids=
SCENARIOS="core restart mock lan chat comfyui pipelines station queue queue-bench trust isolation tools"
for s in $SCENARIOS; do
    name=verso-check-$$-$s; container env VERSO_CHECK_BUILT=1 dev/check.sh "$s" </dev/null >"$OUT/$s" 2>&1 &
    pids="$pids $!"
done
name=
set -- $pids; failed=
for s in $SCENARIOS; do
    wait "$1" || failed="$failed $s"; shift
    grep -av '^All checks passed' "$OUT/$s" || true   # -a: a log cut while the server writes it has zero bytes
done
rm -rf "$OUT"
if [ -n "$failed" ]; then echo "FAILED:$failed" >&2; exit 1; fi
echo "All checks passed in $(($(date +%s) - START))s"
