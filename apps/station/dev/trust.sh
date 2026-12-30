#!/bin/bash
# Trusted tools run without isolation; a tool that says it is busy goes back to the queue and is tried again.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_TOOL_TRUST; T=$(mktemp -d); cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
export VERSO_CONFIG="$T/c.json"
bad() { echo "FAIL: trust: $1"; cat out log 2>/dev/null; exit 1; }
ok() { echo "ok  trust: $1"; }
view() { verso runs view "$1" --json >out; jq -r "$2" out; }

mkdir busy echo
# Busy on the first try: like the PC's ai tools, which exit with 3 while the GPU is held by another service.
cat >busy/verso.json <<JSON
{"schema_version": 1, "id": "test/busy", "version": "1.0.0", "title": "Busy", "summary": "s",
 "executor": {"type": "process", "command": "sh", "busy_exit_code": 3,
              "args": ["-c", "cat $T/secret >\"\$0/secret.txt\" || exit 1; [ -e $T/tried-\$1 ] && exit 0; touch $T/tried-\$1; echo 'the GPU is in use' >&2; exit 3", "{output}", "{input.n}"]},
 "input": [{"name": "n", "type": "string", "required": true}]}
JSON
cat >echo/verso.json <<'JSON'
{"schema_version": 1, "id": "test/echo", "version": "1.0.0", "title": "Echo", "summary": "s",
 "executor": {"type": "process", "command": "sh", "args": ["-c", "echo done >\"$0/done.txt\"", "{output}"]}}
JSON
echo outside >secret

verso-station --listen 127.0.0.1:8791 --data-dir data --tool-trust test/busy --busy-retry 6 2>log &
for _ in $(seq 50); do curl -fs 127.0.0.1:8791/health >/dev/null && break; sleep 0.1; done
grep -q "these tools run without isolation: test/busy" log || bad "no warning about trusted tools"
verso profile add l --url http://127.0.0.1:8791 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use l >/dev/null
for tool in busy echo; do verso tools install $tool >/dev/null 2>&1; verso tools activate test/$tool --version 1.0.0 >/dev/null; done

# An administrator device manages sandboxed tools, but not the trusted one: its code would run outside the sandbox.
verso devices add manager --role admin >manager.token 2>/dev/null
as_manager() { VERSO_TOKEN=$(cat manager.token) VERSO_ADMIN_TOKEN=$(cat manager.token) verso "$@" >/dev/null 2>out; }
as_manager tools install echo || bad "an administrator device installs a sandboxed tool"
! as_manager tools install busy && grep -q tools.trust out || bad "an administrator device replaced a trusted tool"
! as_manager tools deactivate test/busy && grep -q tools.trust out || bad "an administrator device switched a trusted tool"
! as_manager devices add x --allow tools.trust && grep -q tools.trust out || bad "a device gave tools.trust"
ok "without tools.trust a device cannot replace, switch or hand out trusted tools"

A=$(echo '{"n": "a"}' | verso runs create test/busy --input -)
for _ in $(seq 50); do [ -e tried-a ] && [ "$(view "$A" .status)" = queued ] && break; sleep 0.1; done
[ "$(view "$A" '.status + " " + .wait_reason + " " + (.started_at // "-")')" = "queued resource_busy -" ] || bad "a busy tool"
grep -q "the tool is busy, retrying in 6 s: the GPU is in use" log || bad "busy log"
E=$(verso runs create test/echo --input <(echo '{}'))
verso runs wait "$E" --timeout 3s >/dev/null 2>&1 || bad "a run behind a busy one did not go ahead"
[ "$(view "$A" .status)" = queued ] || bad "the busy run did not wait for its retry"
B=$(echo '{"n": "b"}' | verso runs create test/busy --input -)
for _ in $(seq 50); do [ -e tried-b ] && [ "$(view "$B" .status)" = queued ] && break; sleep 0.1; done
verso runs cancel "$B" >/dev/null; [ "$(view "$B" .status)" = cancelled ] || bad "cancelling a waiting run"
ok "a busy tool goes back to the queue and says so, the others go ahead, a waiting run can be cancelled"

verso runs wait "$A" --timeout 15s --json >out 2>/dev/null || bad "the busy run was not tried again"
verso artifacts download "$(jq -r '.artifacts[0].artifact_id' out)" --output secret.txt >/dev/null
[ "$(cat secret.txt)" = outside ] || bad "the trusted tool was isolated"
ok "the run is tried again after --busy-retry; a trusted tool reads outside the sandbox"
