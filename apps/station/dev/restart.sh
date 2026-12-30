#!/bin/bash
# What the server does at its edges: stopped, replaced by a new version, updated, out of disk, without write permission.
# Part of dev/check.sh; alone: apps/station/dev/run.sh dev/check.sh restart
. "$(dirname "$0")/core-common.sh"

ffmpeg -nostdin -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest clip.mp4
start
verso profile add local --url http://127.0.0.1:8790 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use local >/dev/null
verso tools install /src/tools/extract-audio >/dev/null 2>&1; verso tools activate $TOOL >/dev/null 2>&1
TOKEN=$(cat data/token); H="Authorization: Bearer $TOKEN"
INPUT=$(verso runs view "$(verso runs create $TOOL --file video=clip.mp4 --json 2>/dev/null | jq -r .run_id)" --json | jq -c .input)
printf '#!/bin/sh\nexec sleep 60\n' >slow/ffmpeg; chmod +x slow/ffmpeg

# A data folder made beforehand is closed to others; a stranger's folder in it does not keep the server from starting; a
# package that lost a file in a power cut is repaired by installing it again.
stop TERM; chmod 755 data; mkdir data/uploads/theirs; PACKAGE=$(ls -d data/tools/$TOOL/*/ | head -1); : >"$PACKAGE/verso.json"
start
[ "$(stat -c %a data)" = 700 ] && [ -d data/uploads/theirs ] || bad "the data folder: $(stat -c %a data)"; rmdir data/uploads/theirs
verso tools install /src/tools/extract-audio >/dev/null 2>&1; cmp "$PACKAGE/verso.json" /src/tools/extract-audio/verso.json || bad "the package was not repaired"
ok "the data folder is closed to others, a folder in it is left alone, a damaged package is repaired"

stop TERM
PATH="$T/slow:$PATH" start
echo "$INPUT" | verso runs create $TOOL --input - >/dev/null; sleep 1
pgrep -x sleep >/dev/null || bad "the stub did not start"
stop TERM; sleep 0.5
! pgrep -x sleep >/dev/null || bad "the tool process outlived the server"
start
stop TERM
PATH="$T/slow:$PATH" start
echo "$INPUT" | verso runs create $TOOL --input - >/dev/null; sleep 1
stop HUP; sleep 0.5
! pgrep -x sleep >/dev/null || bad "the tool process survived closing the terminal"
nohup verso-station >/dev/null 2>>server.log & SERVER=$!
for _ in $(seq 50); do curl -fs 127.0.0.1:8790/health >/dev/null && break; sleep 0.1; done
kill -HUP $SERVER; sleep 0.5
curl -fs 127.0.0.1:8790/health >/dev/null || bad "nohup does not protect the server"
stop TERM
start
ok "stopping the server and closing the terminal end the tool, nohup works"
[ "$(cat data/address)" = http://127.0.0.1:8790 ] || bad "the server did not write its address"

# A package update replaces the binary under a running server: it starts no new runs, the new server does.
stop TERM
cp "$(command -v verso-station)" "$T/replaced"
# a unit that does not promise to start it again counts as nobody
sh -c 'SYSTEMD_EXEC_PID=$$ exec "$0"' "$T/replaced" 2>>server.log & SERVER=$!
for _ in $(seq 50); do curl -fs 127.0.0.1:8790/health >/dev/null && break; sleep 0.1; done
rm "$T/replaced"
R=$(echo "$INPUT" | verso runs create $TOOL --input -); sleep 2
verso runs view "$R" --json | jq -e '.status == "queued"' >/dev/null || bad "a replaced server took a run"
verso status | grep -q "does not restart by itself" || bad "status does not say that somebody has to restart it"
verso status --json | jq -e '.restart_pending and .restart_by_hand' >/dev/null || bad "restart_by_hand of a server nobody starts again"
sleep 6; kill -0 $SERVER || bad "a server nobody starts again left"
stop TERM; start
verso runs wait "$R" --timeout 1m >/dev/null 2>&1 || bad "the run did not wait for the new server"
ok "a replaced binary starts no new runs: they wait for the new server"

# Started by systemd, it finishes the run in progress and exits for the new version.
stop TERM
cp "$(command -v verso-station)" "$T/replaced"
PATH="$T/slow:$PATH" sh -c 'VERSO_RESTARTS=1 SYSTEMD_EXEC_PID=$$ exec "$0"' "$T/replaced" 2>>server.log & SERVER=$!
for _ in $(seq 50); do curl -fs 127.0.0.1:8790/health >/dev/null && break; sleep 0.1; done
printf '#!/bin/sh\nsleep 9\nexec /usr/bin/ffmpeg "$@"\n' >slow/ffmpeg
R=$(echo "$INPUT" | verso runs create $TOOL --input -); sleep 1
cp "$(command -v verso-station)" "$T/next"; mv "$T/next" "$T/replaced"
Q=$(echo "$INPUT" | verso runs create $TOOL --input -)
verso status --json | jq -e '.restart_pending and (.restart_by_hand | not)' >/dev/null || bad "systemd restarts it, not the user"
sleep 7
kill -0 $SERVER 2>/dev/null || bad "the server left in the middle of a run"
got=0; wait $SERVER || got=$?; SERVER=
[ $got = 75 ] || bad "exit code $got instead of 75"
start
verso runs view "$R" --json | jq -e '.status == "succeeded"' >/dev/null || bad "the run in progress was not finished"
verso runs wait "$Q" --timeout 1m >/dev/null 2>&1 || bad "the queued run did not go on"
ok "a new version on the disk: the run in progress ends, the server exits for systemd, the queued run goes on"

# A newer release: found once at the start, told in /status; a list that is not there breaks nothing.
verso status --json | jq -e '.update_available == null' >/dev/null || bad "a new version with the check turned off"
stop TERM; mkdir releases; echo '[{"tag_name": "deck-v99.0.0", "html_url": "https://example.com/deck"},
    {"tag_name": "station-v99.1.0", "html_url": "https://example.com/station"}]' >releases/list
python3 -m http.server 8812 --bind 127.0.0.1 --directory releases >/dev/null 2>&1 & SITE=$!
for _ in $(seq 50); do curl -fs 127.0.0.1:8812/list >/dev/null && break; sleep 0.1; done
export VERSO_UPDATE_CHECK=on VERSO_UPDATE_URL=http://127.0.0.1:8812/list; start
for _ in $(seq 30); do verso status | grep -q "Verso Station 99.1.0 is out: https://example.com/station" && found=1 && break; sleep 0.1; done
[ -n "${found:-}" ] || bad "the new version is not in status"
stop TERM; export VERSO_UPDATE_URL=http://127.0.0.1:8812/none; start; sleep 0.5
verso status --json | jq -e '.update_available == null' >/dev/null || bad "a new version from nowhere"
grep -q "cannot check for a new version" server.log || bad "the failed check is not in the log"
stop TERM; kill $SITE; export VERSO_UPDATE_CHECK=off; unset VERSO_UPDATE_URL; start
ok "a newer release is told in status, and the check can be turned off"

# The station installs its new version through the socket of the update service; here a stand-in says how it went.
code 1 verso station update; grep -q update_unavailable err || bad "an update that nobody turned on"
stop TERM; mkdir sockets; cat >service.py <<'PY'
import socket, time
listener = socket.socket(socket.AF_UNIX); listener.bind("sockets/upgrade-me.sock"); listener.listen()
for answer in b"E: no route\n", b"", b"ok 99.1.0\n", b"ok 99.1.0\n":
    peer, _ = listener.accept(); time.sleep(1.5)
    try: peer.sendall(answer)
    except OSError: pass   # the station that asked is gone
    peer.close()
    print("asked", flush=True)
PY
python3 service.py >asked & SITE=$!
VERSO_UPGRADE_SOCKETS=$PWD/sockets start
code 4 env VERSO_ADMIN_TOKEN="$TOKEN" verso station update; grep -q permission_denied err || bad "a client updated the station"
verso station update >out 2>err & sleep 0.7
verso status --json | jq -e '.update.running' >/dev/null || bad "the update is not in status"
curl -fs -X POST -H "Authorization: Bearer $(cat data/admin-token)" 127.0.0.1:8790/api/v1/station/update | jq -e '.update.running' >/dev/null || bad "asked again during the update"
wait $! && bad "a failed update is a success"; grep -q "not updated: E: no route" err || bad "no reason of the failure"
[ "$(grep -c asked asked)" = 1 ] || bad "a second update started beside the first"
verso status --json | jq -e '.update == {"running": false, "error": "E: no route"}' >/dev/null || bad "the failure is not in status"
code 1 verso station update; grep -q "said nothing" err || bad "a service that broke off"
code 0 verso station update; verso status --json | jq -e '.update == {"running": false, "error": null}' >/dev/null || bad "the update did not end"
verso station update >out 2>err & ASKED=$!; sleep 0.7; stop KILL; VERSO_UPGRADE_SOCKETS=$PWD/sockets start
wait $ASKED && bad "an update whose end nobody saw is a success"; grep -q "still runs" err || bad "no word that the outcome is not known: $(cat err)"
wait $SITE; stop TERM; start
ok "the station updates itself through the service, once at a time, and tells why it could not"

head -c 300M /dev/zero >big.bin
BIG=$(verso runs create $TOOL --file video=big.bin 2>/dev/null); code 1 verso runs wait "$BIG"
code 4 env VERSO_TOKEN=wrong verso runs create $TOOL --file video=big.bin
truncate -s 9G huge.bin; code 2 verso runs create $TOOL --file video=huge.bin; grep -q "larger than the station's limit" err || bad "size limit"
PEAK=$(awk '/VmHWM/ {print int($2 / 1024)}' /proc/$SERVER/status)
[ "$PEAK" -lt 100 ] || bad "server memory $PEAK MB"
ok "a 300 MB file is streamed, peak server memory $PEAK MB"
stop TERM

# A tool that fills the disk is stopped while the reserve is still free. Its sync: btrfs shows the space taken only
# after a commit, up to 30 s later.
mkdir fill; echo '{"schema_version": 1, "id": "test/fill", "version": "1.0.0", "title": "t", "summary": "s",
    "executor": {"type": "process", "command": "sh", "args": ["-c", "head -c 300000000 /dev/zero >\"$0/big\"; sync; sleep 30", "{output}"]}}' >fill/verso.json
# sync: df lags behind the 300 MB just written, and the reserve would end up above the free space.
sync; VERSO_DISK_RESERVE=$(($(df -m --output=avail data | tail -1) - 150)) start
verso tools install fill >/dev/null 2>&1; verso tools activate test/fill --version 1.0.0 >/dev/null
R=$(verso runs create test/fill); code 1 verso runs wait "$R" --timeout 30s --json
jq -e '.error.code == "disk_full"' out >/dev/null || bad "a tool filling the disk was not stopped"
ok "a tool filling the disk is stopped before the reserve is used up"
code 1 verso runs create $TOOL --file video=big.bin; grep -q storage_full err || bad "an upload past the reserve was accepted: $(cat err)"
S=$(curl -s -o out -w '%{http_code}' -H "$H" -H 'Transfer-Encoding: chunked' --data-binary @big.bin "$API/uploads?filename=b")
[ "$S" = 507 ] && grep -q storage_full out || bad "a streamed upload past the reserve was accepted: $S"
[ -z "$(ls data/tmp)" ] || bad "a refused upload left a file"
stop TERM
ok "uploads stop before the disk reserve, with or without a declared size"

# The server runs as an ordinary user: root would bypass file permissions.
unset VERSO_TOOL_WRITE VERSO_TOOL_READ; U=$(mktemp -d); mkdir "$U/data"; chown -R nobody "$U"; chmod 755 "$U"
start_user() {
    setpriv --reuid=nobody --clear-groups verso-station --data-dir "$U/data" 2>>server.log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8790/health >/dev/null && return; sleep 0.1; done
    bad "the server did not start"
}
start_user
verso profile add user --url http://127.0.0.1:8790 --token-file "$U/data/token" --admin-token-file "$U/data/admin-token" >/dev/null
export VERSO_PROFILE=user
mkdir -p dirs/templates/plugins
cat >dirs/verso.json <<'JSON'
{"schema_version": 1, "id": "test/dirs", "version": "1.0.0", "title": "t", "summary": "s",
 "input": [{"name": "scale", "type": "number", "required": true}],
 "executor": {"type": "process", "command": "{package}/run.sh",
  "args": ["{package}/templates", {"if": "scale", "equals": 1, "args": ["--no-resize"]}]}}
JSON
cat >dirs/run.sh <<'SH'
#!/bin/sh
echo '{"verso": "progress", "value": 0, "message": "loading"}'
sleep 0.2
echo '{"verso": "progress", "value": 0.1, "message": "rendering"}'
mkdir -p cache/inner; touch cache/inner/f; chmod 555 cache/inner cache
sleep 2
[ -d "$1/plugins" ] || { echo "no plugins"; exit 1; } >&2
[ "$2" ] || { echo "cannot open $PWD/cache.db" >&2; exit 1; }
echo "{\"verso\": \"result\", \"value\": \"$2\"}"
SH
code 2 verso tools validate dirs; grep -q 'chmod +x' err || bad "a non-executable file passed validation"
chmod +x dirs/run.sh; verso tools validate dirs >/dev/null
verso tools install dirs >/dev/null 2>&1; verso tools activate test/dirs --version 1.0.0 >/dev/null
ok "a non-executable command is refused, a directory in the arguments is accepted"
B=$(verso batches create)
echo '{"scale": 1.0}' | verso batches add "$B" test/dirs --input - >/dev/null
echo '{"scale": 2}' | verso batches add "$B" test/dirs --input - >/dev/null
R=$(verso batches start "$B" --json | jq -r '.items[0].run.run_id'); sleep 1.6
[ "$(verso runs view "$R" --json | jq -r .progress.message)" = rendering ] || bad "the last progress was lost"
ok "the last progress message is not lost"
code 1 verso batches wait "$B" --timeout 20s --json
jq -e '.items[0].run | .status == "succeeded" and (has("result") | not)' out >/dev/null || bad "result in a batch"
[ "$(jq -r '.items[1].run.error.message' out)" = "cannot open work/cache.db" ] || bad "server path in an error"
[ "$(verso runs view "$R" --json | jq -r .result)" = --no-resize ] || bad "number equality or an empty directory"
curl -fs -H "Authorization: Bearer $(cat "$U/data/token")" "$API/batches/$B?items=false" | jq -e '.progress.total == 2 and (has("items") | not)' >/dev/null || bad "batch summary"
ok "empty package directory, 1 = 1.0, errors without paths, result only in a run"
[ -z "$(ls "$U/data/tmp")" ] || bad "the run's temporary files remain"

mkdir draft
cat >draft/verso.json <<'JSON'
{"schema_version": 1, "id": "test/draft", "version": "1.0.0", "title": "t", "summary": "s",
 "input": [{"name": "old", "type": "integer", "default": 1}],
 "executor": {"type": "process", "command": "sh",
  "args": ["-c", "cd \"$0\"; echo a >a; echo b >b; chmod 000 b; chmod 555 .", "{output}"]}}
JSON
verso tools install draft >/dev/null 2>&1; verso tools activate test/draft --version 1.0.0 >/dev/null
B=$(verso batches create); verso batches add "$B" test/draft >/dev/null
jq '.version = "2.0.0" | .input = [{"name": "new", "type": "integer", "default": 2}]' draft/verso.json >m; mv m draft/verso.json
verso tools install draft >/dev/null 2>&1; verso tools activate test/draft --version 2.0.0 >/dev/null
verso batches start "$B" >/dev/null || bad "the draft did not survive a tool update"
verso batches wait "$B" --timeout 10s --json >draft.json 2>/dev/null || bad "files without permissions were not taken"
jq -e '.items[0].run | .input == {"new": 2} and (.artifacts | length) == 2' draft.json >/dev/null || bad "draft input or files"
verso artifacts download "$(jq -r '.items[0].run.artifacts[1].artifact_id' draft.json)" --output b.txt >/dev/null; grep -q b b.txt || bad "file without permissions"
ok "a draft survives a tool update; unreadable files are still taken"
stop TERM
setpriv --reuid=nobody --clear-groups sh -c "mkdir -p $U/data/tmp/old/x; touch $U/data/tmp/old/x/f; chmod 555 $U/data/tmp/old/x $U/data/tmp/old"
start_user; [ -z "$(ls "$U/data/tmp")" ] || bad "old temporary files remain"
stop TERM
ok "directories without write permission block neither cleanup nor startup"
