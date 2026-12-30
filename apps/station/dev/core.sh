#!/bin/bash
# The main end-to-end scenario with the real binaries: runs, tools, batches, cancels, the owner's journals and files.
# Part of dev/check.sh; alone: apps/station/dev/run.sh dev/check.sh core
. "$(dirname "$0")/core-common.sh"

ffmpeg -nostdin -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest "κλιπ 1.mp4"
# An NVIDIA GPU, with more memory than the real one of this machine may have.
mkdir bin; export PATH="$T/bin:$PATH"
cat >bin/nvidia-smi <<'SMI'
#!/bin/sh
[ "$*" = "--query-gpu=memory.total,memory.used,utilization.gpu,temperature.gpu,power.draw --format=csv,noheader,nounits" ] || exit 2
echo "8192, 1, 0, 30, 9.50"
echo "97887, 1474, 7, 41.50, 84.24"
SMI
chmod +x bin/nvidia-smi
start
code 2 env VERSO_DATA_DIR="$T/none" verso status; grep -q "no profile selected.*enable --now verso-station.*verso devices pair" err || bad "no hint"
verso status --json | jq -e '.runs.queued == 0' >/dev/null || bad "no profile: the server on this machine"
verso auth status --json | jq -e '.device == null and (.permissions | index("tools.trust") == null)' >/dev/null ||
    bad "no profile: auth status"
verso profile list | grep -q "(this machine)" || bad "no profile: profile list"
code 0 verso devices list; grep -q "verso devices pair NAME" err || bad "no paired devices, and no word on how to connect one"
code 0 verso station add; [ ! -s out ] && grep -q "VERSO_STATION_DRIVER=" err || bad "nothing to add, and no word on how to turn on the driver"
code 0 verso station add --json; jq -e '.templates == []' out >/dev/null && [ ! -s err ] || bad "an empty list of forms as JSON"
code 1 verso station add comfyui; grep -q "set VERSO_STATION_DRIVER" err || bad "no driver, and no word on how to turn it on"
ok "without a profile: the server on this machine, or exit code 2 and a hint"
profiles() { env VERSO_CONFIG="$T/$1.json" VERSO_DATA_DIR="$2" verso "${@:3}"; }
profiles beside data profile add agent --url http://127.0.0.1:9 --token-file data/token | grep -q "profile use agent" || bad "no word on how to choose a profile"
code 0 profiles beside data status; profiles beside data profile list | grep -q "^\* (this machine)" || bad "a profile took the place of the server on this machine"
profiles first "$T/none" profile add home --url http://127.0.0.1:8790 --token-file data/token >/dev/null
profiles first "$T/none" profile add other --url http://127.0.0.1:9 --token-file data/token >/dev/null
code 0 profiles first "$T/none" status; profiles first "$T/none" profile list --json | jq -e '[.profiles[] | select(.current) | .name] == ["home"]' >/dev/null || bad "the first profile is not the default"
ok "the first profile is the default one, unless this machine has a server of its own"
code 2 verso profile add lan --url http://192.168.1.2:8790; ok "plain http beyond loopback is refused"
verso profile add local --url http://127.0.0.1:8790 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use local >/dev/null
[ "$(verso tools list --json | jq '.tools | length')" = 0 ] || bad "a new server has tools"
code 0 verso tools list; [ ! -s out ] && grep -q "no tools are active yet" err || bad "no word about an empty list"
code 2 verso tools activate $TOOL; grep -q "is not installed" err || bad "activating what is not installed"
verso tools install /src/tools/extract-audio >/dev/null 2>&1; verso tools activate $TOOL 2>/dev/null >out
grep -qx "activated $TOOL 1.0.4" out || bad "activating without a version: $(cat out)"
verso status --json | jq -e '.runs.queued == 0' >/dev/null
verso tools list --json | jq -e --arg t $TOOL '.tools[] | select(.tool_id == $t) | .available' >/dev/null; ok "status and tools"
verso tools list --json | jq -e '[.tools[] | has("input_schema") or has("output_schema")] | any | not' >/dev/null ||
    bad "tools list keeps the schemas"
verso tools list --json --full | jq -e '[.tools[] | has("input_schema") and has("output_schema")] | all' >/dev/null ||
    bad "tools list --full drops the schemas"
ok "tools list JSON drops the schemas, --full keeps them"
code 4 env VERSO_TOKEN=wrong verso status; [ ! -s out ] || bad "stdout is not empty"; ok "wrong token: exit code 4"
verso api 'runs?limit=1' | jq -e '.runs | type == "array"' >/dev/null || bad "api: the body is not the server's"
code 2 verso api /api/v1/runs/run_nope
code 2 verso api https://x/y
code 0 verso api /health
ok "api: a raw request under /api/v1 with its body as is; an unknown ID or a URL is exit code 2"
verso stats --json | jq -e 'type == "object"' >/dev/null || bad "stats: not a JSON object"
code 0 verso stats
ok "stats: the load as text and JSON"
verso doctor >doc.txt || bad "doctor"
grep -q '^ok   token:' doc.txt || bad "doctor: the token is not checked"
code 4 env VERSO_TOKEN=wrong verso doctor
grep -q '^FAIL token' out || bad "doctor: a refused token is not told apart"
verso doctor --json | jq -e '.ok and (.checks | length) >= 4' >/dev/null || bad "doctor: JSON"
ok "doctor: addresses, token, API; a refused token is exit code 4"
code 2 verso --json bogus
tail -1 err | jq -e '.error.exit_code == 2 and .error.code == "usage"' >/dev/null || bad "a usage error in JSON"
grep -q '^ok   address http://127.0.0.1:8790: answers 200 OK$' doc.txt || bad "doctor: a plain http address does not claim a pinned key"
code 4 env VERSO_TOKEN=wrong verso mcp </dev/null
verso profile add dead --url http://127.0.0.1:9 --token-file data/token >/dev/null
code 5 verso --profile dead runs wait run_x --timeout 2s
ok "argument errors in JSON, doctor on http, mcp with a refused token, wait on a dead address: exit code 5"
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
    'not json' | verso mcp >mcp.out || bad "mcp"
[ "$(wc -l <mcp.out)" = 3 ] || bad "mcp: expected 3 lines: $(cat mcp.out)"
jq -s -e 'map(.id) | sort_by(tostring) == ([1, 2, null] | sort_by(tostring))' mcp.out >/dev/null ||
    bad "mcp: the ids are $(jq -c . mcp.out)"
jq -s -e '[.[] | select(.id == 2) | .result.tools | type] == ["array"]' mcp.out >/dev/null ||
    bad "mcp: tools/list over stdio"
jq -s -e '[.[] | select(.id == null) | .error.code] == [-32700]' mcp.out >/dev/null || bad "mcp: a bad line"
ok "mcp: the stdio bridge answers initialize and tools/list, a bad line is a parse error"
[ "$(stat -c %a data/token)" = 600 ] || bad "token permissions"
code 1 verso-station; ok "a second server on the same data does not start"

verso tools view $TOOL >view.txt
grep -qx "  video (file, required): Video; pass video=PATH" view.txt &&
    grep -qx "start: verso run $TOOL video=PATH -o DIR" view.txt || bad "tools view: $(cat view.txt)"
code 2 verso runs create $TOOL --file "image=κλιπ 1.mp4"; grep -q "file fields: video" err && ! grep -q uploading err ||
    bad "a wrong --file field is found before the upload"
ok "tools view: fields and a command to start; a wrong --file field is refused before the upload"
mkdir adir
code 2 verso runs create $TOOL --file video=adir
grep -q "not a file" err && ! grep -q uploading err || bad "a directory as --file"
RUN=$(verso runs create $TOOL --file "video=κλιπ 1.mp4" --json | jq -r .run_id)
verso runs wait "$RUN" --timeout 1m --json >run.json
ART=$(jq -r '.artifacts[0].artifact_id' run.json)
[ "$(jq -r '.artifacts[0].name' run.json)" = "κλιπ 1.wav" ] || bad "result name"
verso artifacts download "$ART" --output a.wav >/dev/null
[ "$(ffprobe -v error -show_entries stream=codec_name -of csv=p=0 a.wav)" = pcm_s16le ] || bad "the result is not WAV"
ok "upload → run → result"
code 2 verso artifacts download "$ART" --output a.wav; ok "the file is not overwritten without --force"
verso artifacts download "$ART" --output - | cmp - a.wav || bad "--output - is not the file"
mkdir got; [ "$(verso artifacts download "$ART" --output got)" = "got/κλιπ 1.wav" ] && cmp got/*.wav a.wav || bad "into a directory"
[ "$(verso runs download "$RUN" --output-dir all)" = "all/κλιπ 1.wav" ] && cmp all/*.wav a.wav || bad "runs download"
code 2 verso runs download "$RUN" --output-dir all
code 0 verso runs download "$RUN" --output-dir all --skip-existing --json
jq -e '.files[0].skipped' out >/dev/null || bad "--skip-existing"
[ "$(verso artifacts download "$ART" --output made/dir/)" = "made/dir/κλιπ 1.wav" ] && cmp made/dir/*.wav a.wav || bad "--output into a missing directory"
ok "runs download --skip-existing repeats safely; --output DIR/ creates the directory"
[ "$(verso run $TOOL "video=κλιπ 1.mp4" -o one/go)" = "one/go/κλιπ 1.wav" ] && cmp one/go/*.wav a.wav || bad "run"
verso run $TOOL "video=κλιπ 1.mp4" -o one/go --json >out 2>/dev/null
jq -e '.run.status == "succeeded" and .files[0].output == "one/go/κλιπ 1-2.wav"' out >/dev/null || bad "run: a taken name"
[ "$(verso run $TOOL "video=κλιπ 1.mp4" -o one/named/my.wav 2>/dev/null)" = one/named/my.wav ] && cmp one/named/my.wav a.wav || bad "run: -o FILE"
code 2 verso run $TOOL "video=κλιπ 1.mp4" -o one/named/my.wav; grep -q "already exists" err && ! grep -q uploading err ||
    bad "run: a taken file name is refused before the upload"
[ "$(verso run $TOOL "video=κλιπ 1.mp4" -o one/named/my.mp3 2>/dev/null)" = one/named/my-2.wav ] || bad "run: a WAV was named MP3"
code 2 verso run $TOOL "clip=κλιπ 1.mp4" -o never; grep -q "its fields: video" err && [ ! -e never ] || bad "run: a wrong field"
code 124 verso run $TOOL "video=κλιπ 1.mp4" -o one --timeout 0s; grep -q "verso runs download run_" err || bad "run: how to go on"
ok "run starts, waits and downloads in one command"
[ "$(verso artifacts view "$ART" --json | jq -r .run_id)" = "$RUN" ] || bad "artifacts view"
[ "$(verso runs view "$RUN" --json | wc -l)" = 1 ] || bad "JSON for a program is not one line"
ok "downloads to stdout, into a directory, every file of a run; compact JSON without a terminal"
verso runs list --json | jq -e '(.runs | length) > 0 and ([.runs[] | has("input")] | any | not)' >/dev/null ||
    bad "runs list keeps the input"
ok "runs list JSON drops the input"

TOKEN=$(cat data/token); H="Authorization: Bearer $TOKEN"
[ "$(curl -s -o part -w '%{http_code}' -H "$H" -H 'Range: bytes=0-3' $API/artifacts/$ART/content)" = 206 ] && [ "$(cat part)" = RIFF ] || bad "Range"
ok "resuming with Range"
curl -fs -H "$H" $API/stats | jq -e '.ram_total > 0 and .ram <= .ram_total and (.cpu | . >= 0 and . <= 100)' >/dev/null || bad "stats"
EVENTS=$(curl -s -N -m 3 -H "$H" $API/stats/stream || true)
[ "$(grep -c '^event: stats' <<<"$EVENTS")" -ge 1 ] && grep '^data: ' <<<"$EVENTS" | head -1 | cut -c7- | jq -e '.ram_total > 0' >/dev/null || bad "stats stream"
ok "machine load: a reading from /proc, and a stream of them"
curl -fs -H "$H" $API/stats | jq -e '.vram_total == 97887 * 1048576 and .vram == 1474 * 1048576 and .gpu_busy == 7 and .gpu_temp == 41.5
    and .gpu_w == 84.24 and .gpu_hot == null and (.watts == null or .watts > 84)' >/dev/null || bad "the sensors of an NVIDIA GPU"
ok "machine load: an NVIDIA GPU through nvidia-smi, the larger of two"

INPUT=$(jq -c .input run.json)
for i in 1 2 3 4; do echo "$INPUT" | verso runs create $TOOL --input - --idempotency-key k1 >id$i & P[i]=$!; done
for i in 1 2 3 4; do wait "${P[i]}"; done
[ "$(cat id? | sort -u | wc -l)" = 1 ] || bad "one key created different runs"
code 1 verso runs create $TOOL --file "video=κλιπ 1.mp4" --idempotency-key k1; grep -q idempotency_conflict err || bad "no conflict"
ok "idempotency: 4 parallel requests make one run"
K1=$(verso runs create $TOOL --file "video=κλιπ 1.mp4" --idempotency-key k5 2>/dev/null)
code 0 verso runs create $TOOL --file "video=κλιπ 1.mp4" --idempotency-key k5
[ "$(cat out)" = "$K1" ] && grep -q "already sent with this key" err && ! grep -q uploading err || bad "a repeat with --file"
# The server has forgotten the upload before the run was created: the file is sent again.
jq '[.[] | select(.key == "k5") | .key = "k6" | .upload_id = "upl_gone"] + .' uploads.json >u && mv u uploads.json
code 0 verso runs create $TOOL --file "video=κλιπ 1.mp4" --idempotency-key k6; grep -q uploading err || bad "a forgotten upload"
ok "idempotency: a repeat with the same key and --file returns the run without sending the file again"

# Such a name is possible on a Mac but not on Linux, so the file is sent directly through the API.
LONG=$(python3 -c "import urllib.parse; print(urllib.parse.quote('λ' * 150 + '.mp4'))")
UP=$(curl -fs -H "$H" -H 'content-type: application/octet-stream' --data-binary "@κλιπ 1.mp4" "$API/uploads?filename=$LONG" | jq -r .upload_id)
R=$(echo "{\"video\": {\"upload_id\": \"$UP\"}}" | verso runs create $TOOL --input -)
verso runs wait "$R" --timeout 1m >/dev/null 2>&1 || bad "long non-ASCII name"
ok "a name of 150 two-byte letters"

for _ in 1 2 3 4 5; do
    python3 - $TOOL <<'PY' || bad "Ctrl+C while waiting for stdin"
import signal, subprocess, sys, time
p = subprocess.Popen(["verso", "runs", "create", sys.argv[1], "--input", "-"], stdin=subprocess.PIPE, stderr=subprocess.DEVNULL)
time.sleep(0.4)
p.send_signal(signal.SIGINT)
sys.exit(p.wait(3) != 130)
PY
done
ok "Ctrl+C interrupts waiting for stdin"
# A terminal stdin never closes; the CLI must refuse it instead of hanging (also unit-tested as stdin_refusal).
if command -v script >/dev/null; then
    code 2 script -qec "verso runs create $TOOL --input -" /dev/null
    grep -q "which is a terminal" out || bad "terminal stdin: $(cat out)"
    ok "JSON from a terminal stdin is refused at once"
fi

printf '#EXTM3U\n#EXTINF:1,\nfile:///etc/passwd\n#EXT-X-ENDLIST\n' >evil.mp4
for f in evil.mp4 "$(command -v jq)"; do
    BAD=$(verso runs create $TOOL --file "video=$f" 2>/dev/null)
    code 1 verso runs wait "$BAD" --json
    jq -e '.error | .code == "tool_failed" and (.summary | length) > 0' out >/dev/null || bad "tool error"
    ! grep -q "$T" out || bad "server path in the response"
done
ok "a playlist and a non-video fail the run with a clear error"

# Third-party tools: installation, permissions, catalog, process and HTTP.
EX=/src/examples; STATS=example/text-stats; HTTP=example/http-demo
verso tools validate $EX/text-stats >/dev/null; verso tools validate $EX/http-demo >/dev/null
code 4 env VERSO_ADMIN_TOKEN="$TOKEN" verso tools install $EX/text-stats; grep -q permission_denied err || bad "permissions"
ok "a client token cannot install a tool"
verso tools install $EX/text-stats >/dev/null 2>&1; verso tools install $EX/text-stats >/dev/null 2>&1
code 2 verso tools view $STATS
verso tools activate $STATS --version 1.0.0 >/dev/null
named() { curl -sf -H "Authorization: Bearer $TOKEN" -H "Accept-Language: $1" "$2" | jq -r "$3"; }
[ "$(named 'ru-RU,en;q=0.5' "$API/tools" '.tools[] | select(.tool_id == "example/text-stats").title')" = "Статистика текста" ] || bad "a tool title in the client's language" # cyrillic-ok
[ "$(named 'en, ru' "$API/tools/$STATS" .title)" = "Text statistics" ] || bad "the English tool title"
[ "$(named ru "$API/tools/$STATS" .summary)" = "$(jq -r .summaries.ru $EX/text-stats/verso.json)" ] || bad "a tool summary in the client's language"
[ "$(named ru "$API/tools/$STATS" .input_schema.properties.text.title)" = "$(jq -r .input[0].titles.ru $EX/text-stats/verso.json)" ] || bad "a form label in the client's language"
[ "$(named en "$API/tools/$STATS" .input_schema.properties.text.title)" = "Text file" ] || bad "the English form label"
# what the server says itself: the detail stays English, the sentence follows the client, and so does a refusal of a token
said() { curl -s -H "Accept-Language: ru" -H "Authorization: Bearer $1" "$API/$2" | jq -r .summary; }
tr_ru() { jq -er --arg t "$1" '.[$t]' /src/i18n/ru.json; }
[ "$(said "$TOKEN" runs/none)" = "$(tr_ru "Not found on the station")" ] || bad "an error in the client's language"
[ "$(said wrong runs/none)" = null ] || bad "a code without a sentence"
printf 'Ένα δυο δυο\nτρια ΤΡΙΑ τρια\n' >βιβλιο.txt
R=$(verso runs create $STATS --file text=βιβλιο.txt 2>/dev/null)
verso runs wait "$R" --timeout 1m --json >stats.json 2>/dev/null
jq -e '.result == {"words": 6, "unique": 3} and .artifacts[0].name == "βιβλιο-words.csv"' stats.json >/dev/null || bad "script result"
verso artifacts download "$(jq -r '.artifacts[0].artifact_id' stats.json)" --output words.csv >/dev/null
grep -q '^τρια,3' words.csv || bad "script file"
echo '{"top": 0}' >top.json
code 2 verso runs create $STATS --file text=βιβλιο.txt --input top.json; grep -q invalid_input err || bad "field validation"
ok "packaged script: validate → install → activate → run → result"

cp -r $EX/text-stats new; edit() { jq "$1" new/verso.json >m && mv m new/verso.json; }
edit '.summary = "other"'; code 1 verso tools install new; grep -q version_exists err || bad "the version was overwritten"
edit '.version = "1.1.0" | .executor.requires = ["no-such-program"]'
verso tools install new >/dev/null 2>&1
code 1 verso tools activate $STATS --version 1.1.0; grep -q 'no-such-program was not found' err || bad "refusal reason"
[ "$(verso tools view $STATS --json | jq -r .version)" = 1.0.0 ] || bad "the working version was lost"
mkdir big; cp new/verso.json new/main.py big; truncate -s 65M big/model; code 2 verso tools validate big; grep -q '64 MiB' err || bad "package size"
rm big/model; (cd big && touch $(seq 2000)); code 2 verso tools validate big; grep -q 'more than 2000' err || bad "number of files"
edit '.sumary = "typo"'; code 2 verso tools validate new; grep -q sumary err || bad "unclear manifest error"
code 2 verso tools validate nope-dir
ok "a failed update keeps the working version"

# Signed packages: the first signed version pins the author's key for the whole namespace.
verso tools keygen --output k1 >/dev/null; verso tools keygen --output k2 >/dev/null
code 1 verso tools keygen --output k1; [ "$(stat -c %a k1)" = 600 ] || bad "key permissions"
cp -r $EX/text-stats signed; sign() { jq "$1" signed/verso.json >m && mv m signed/verso.json; }
sign '.id = "signer/stats"'; verso tools install signed >out 2>&1; grep -q "not signed" out || bad "no warning about an unsigned package"
# The same contents signed afterwards: the archive does not change, the key must still be pinned.
verso tools sign signed --key k1 >/dev/null; verso tools install signed >/dev/null 2>&1 || bad "a re-signed package was refused"
sign '.version = "1.0.1"'; rm signed/verso.sig; code 2 verso tools install signed; grep -q "is signed" err || bad "re-signing did not pin"
verso tools sign signed --key k1 >/dev/null
verso tools validate signed >out; grep -q "signed with key" out || bad "validate does not show the signature"
verso tools install signed >/dev/null 2>&1 || bad "a signed package was refused"
sign '.version = "1.0.2"'; code 2 verso tools validate signed; grep -q "sign it again" err || bad "a stale signature passed"
verso tools sign signed --key k2 >/dev/null; code 2 verso tools install signed; grep -q signature_refused err || bad "another key"
rm signed/verso.sig; code 2 verso tools install signed; grep -q "is signed, this package is not" err || bad "unsigned after signed"
verso tools sign signed --key k1 >/dev/null; verso tools install signed >/dev/null 2>&1 || bad "the pinned key was refused"
sign '.version = "1.0.3"'; tar -cf forged.tar -C signed --exclude verso.sig .
HEADER="verso-signature: $(jq -r '"\(.key).\(.signature)"' signed/verso.sig)"
curl -s -o out -H "Authorization: Bearer $(cat data/admin-token)" -H "$HEADER" --data-binary @forged.tar "$API/admin/tools/import"
grep -q signature_refused out || bad "the server accepted a signature of other contents"
ok "signatures: the first signed version pins the key; another key, no signature or other contents are refused"

verso tools install $EX/http-demo >/dev/null 2>&1
code 1 verso tools activate $HTTP --version 1.0.0; grep -q 'does not respond at 127.0.0.1:8791' err || bad "the service is down"
# An HTTP tool posts to an address from its manifest, outside the sandbox: installing and activating it needs tools.trust.
verso devices add manager --allow tools.manage >manager.token 2>/dev/null
MANAGER="$(cat manager.token)"
code 4 env VERSO_TOKEN=$MANAGER VERSO_ADMIN_TOKEN=$MANAGER verso tools install $EX/http-demo; grep -q 'tools.trust' err || bad "an HTTP tool was installed without tools.trust"
code 4 env VERSO_TOKEN=$MANAGER VERSO_ADMIN_TOKEN=$MANAGER verso tools activate $HTTP --version 1.0.0; grep -q 'tools.trust' err || bad "an HTTP tool was activated without tools.trust"
ok "a device with tools.manage but without tools.trust cannot install or activate an HTTP tool; the administrator can"
python3 $EX/http-demo/service.py 2>/dev/null & DEMO=$!
for _ in $(seq 50); do verso tools activate $HTTP --version 1.0.0 >/dev/null 2>&1 && break; sleep 0.1; done
R=$(echo '{"name": "Κοσμε"}' | verso runs create $HTTP --input -)
verso runs wait "$R" --timeout 10s --json 2>/dev/null | jq -e '.result.greeting == "Hello, Κοσμε!" and .result.via == "json"' >/dev/null || bad "service JSON"
for E in form query; do
    mkdir http-$E; jq --arg e $E '.id = "example/http-\($e)" | .executor.encoding = $e' $EX/http-demo/verso.json >http-$E/verso.json
    verso tools install http-$E >/dev/null 2>&1; verso tools activate example/http-$E --version 1.0.0 >/dev/null
    R=$(echo '{"name": "Κοσμε & co=1"}' | verso runs create example/http-$E --input -)
    verso runs wait "$R" --timeout 10s --json 2>/dev/null |
        jq -e --arg e $E '.result.greeting == "Hello, Κοσμε & co=1!" and .result.via == $e' >/dev/null || bad "service $E"
done
B=$(verso batches create)
echo '{"name": "A&B", "format": "svg"}' | verso batches add "$B" $HTTP --input - >/dev/null
verso batches add "$B" $STATS --file text=βιβλιο.txt >/dev/null 2>&1
echo "$INPUT" | verso batches add "$B" $TOOL --input - >/dev/null
verso batches start "$B" >/dev/null; verso batches wait "$B" --timeout 1m --json >mixed.json 2>/dev/null
[ "$(jq -r '[.items[].run.artifacts[0].media_type] | join(" ")' mixed.json)" = "image/svg+xml text/csv audio/wav" ] || bad "mixed batch"
kill $DEMO; wait $DEMO 2>/dev/null || true
verso tools view $HTTP --json | jq -e '.available == false and (.unavailable_reason | test("8791"))' >/dev/null || bad "unavailability in the catalog"
[ "$(named ru "$API/tools/$HTTP" .unavailable_summary)" = "$(tr_ru "The tool's service does not answer")" ] || bad "why a tool is unavailable, in the client's language"
ok "HTTP service as JSON, form and query, a batch of three different tools; the catalog shows that the service stopped"

# A descendant takes longer than the main process to clean up after SIGTERM.
mkdir stop; echo '{"schema_version": 1, "id": "test/stop", "version": "1.0.0-rc1", "title": "t", "summary": "s",
    "executor": {"type": "process", "command": "{package}/run.sh"}}' >stop/verso.json
cat >stop/run.sh <<PY
#!/bin/sh
trap 'exit 0' TERM
sh -c 'trap "head -c 200000 /dev/zero; touch $T/shared/clean; exit" TERM; echo ready >$T/shared/ready; while :; do sleep 0.1; done' &
while :; do wait; done
PY
chmod +x stop/run.sh
verso tools install stop >/dev/null 2>&1; verso tools activate test/stop --version 1.0.0-rc1 >/dev/null
R=$(verso runs create test/stop); for _ in $(seq 50); do [ -e shared/ready ] && break; sleep 0.1; done
verso runs cancel "$R" >/dev/null; code 1 verso runs wait "$R" --timeout 10s
[ -e shared/clean ] || bad "the descendant was killed with no time to finish"
ok "descendants get time to finish on cancel"
sed -i 's/rc1/RC1/' stop/verso.json; code 1 verso tools install stop; grep -q 'letter case' err || bad "versions differ by case"
sed -i 's/RC1/rc2/; s/run.sh/{os}.sh/' stop/verso.json; code 2 verso tools validate stop
ok "a version differing by case and a placeholder in command are refused"

# Light tools run beside the queue: a long run does not hold them, cancelling one of several running runs stops it alone.
mkdir long light
echo '{"schema_version": 1, "id": "test/long", "version": "1.0.0", "title": "t", "summary": "s",
    "input": [{"name": "key", "type": "string", "required": true}],
    "executor": {"type": "process", "command": "{package}/run.sh", "args": ["{input.key}"]}}' >long/verso.json
jq '.id = "test/light" | .light = true | .timeout_seconds = 30' long/verso.json >light/verso.json
printf '#!/bin/sh\nwhile [ ! -e %s/shared/go-$1 ]; do sleep 0.1; done\necho {\\"verso\\": \\"result\\", \\"value\\": 1}\n' "$T" |
    tee long/run.sh >light/run.sh
chmod +x long/run.sh light/run.sh
for t in long light; do verso tools install $t >/dev/null 2>&1; verso tools activate test/$t --version 1.0.0 >/dev/null; done
L=$(echo '{"key": "long"}' | verso runs create test/long --input -)
A=$(echo '{"key": "a"}' | verso runs create test/light --input -)
B=$(echo '{"key": "b"}' | verso runs create test/light --input -)
for _ in $(seq 50); do [ "$(verso runs view "$B" --json | jq -r .status)" = running ] && break; sleep 0.1; done
[ "$(verso runs view "$L" --json | jq -r .status)$(verso runs view "$A" --json | jq -r .status)" = runningrunning ] ||
    bad "a light run waited behind a long one"
touch shared/go-a; verso runs wait "$A" --timeout 10s >/dev/null || bad "the light run did not finish"
verso runs cancel "$B" >/dev/null; code 1 verso runs wait "$B" --timeout 10s
[ "$(verso runs view "$B" --json | jq -r .status)$(verso runs view "$L" --json | jq -r .status)" = cancelledrunning ] ||
    bad "cancelling one running run touched another"
verso runs cancel "$L" >/dev/null; code 1 verso runs wait "$L" --timeout 10s
jq '.timeout_seconds = 301' light/verso.json >x && mv x light/verso.json; code 2 verso tools validate light
grep -q 'at most 300' err || bad "a light tool without a short time limit"
ok "light tools: they run beside a long run, a cancel stops only its own run, the time limit is required"

# Whether models see a tool: the `llm` section of the manifest, and the owner's choice over it.
mkdir llmt; jq '.id = "test/llm" | .timeout_seconds = 30 | .llm = {"name": "test_llm", "group": "test"}' \
    light/verso.json >llmt/verso.json
cp light/run.sh llmt/run.sh; chmod +x llmt/run.sh
verso tools validate llmt >/dev/null || bad "an llm section in a light tool"
verso tools install llmt >/dev/null 2>&1; verso tools activate test/llm --version 1.0.0 >/dev/null
code 0 verso tools llm test/llm
grep -qx 'test_llm (group test): visible, the default' out || bad "llm: $(cat out)"
# Over stdio, as an agent gets them: what tools/list offers, and what a call of a hidden tool answers.
stdio() {
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}' \
        '{"jsonrpc":"2.0","method":"notifications/initialized"}' "$1" | verso mcp >stdio.out
}
stdio '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
jq -s -e 'map(select(.id == 2))[0].result.tools | map(.name) | index("test_llm") != null' stdio.out >/dev/null ||
    bad "a visible tool is not offered to models"
code 0 verso tools llm test/llm --hide
grep -qx 'test_llm (group test): hidden, the default is visible' out || bad "hiding: $(cat out)"
stdio '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
jq -s -e 'map(select(.id == 2))[0].result.tools | map(.name) | index("test_llm") == null' stdio.out >/dev/null ||
    bad "a hidden tool is still in tools/list"
stdio '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"test_llm","arguments":{}}}'
jq -s -e 'map(select(.id == 2))[0].result | .isError and (.content[0].text | contains("no tool test_llm"))' \
    stdio.out >/dev/null || bad "calling a hidden tool: $(cat stdio.out)"
code 0 verso tools llm test/llm --reset
grep -qx 'test_llm (group test): visible, the default' out || bad "reset: $(cat out)"
[ "$(verso tools llm test/llm --json | jq .visible)" = true ] || bad "reset did not bring the tool back"
code 4 env VERSO_ADMIN_TOKEN="$TOKEN" verso tools llm test/llm --hide
grep -q permission_denied err || bad "a client changed what models see"
code 2 verso tools llm test/light; grep -q 'no llm section' err || bad "a tool without an llm section: $(cat err)"
# A manifest that hides the tool by itself: no choice was made yet, and models are offered nothing.
mkdir llmo; jq '.id = "test/llm-off" | .llm.name = "test_llm_off" | .llm.default = false' llmt/verso.json >llmo/verso.json
cp light/run.sh llmo/run.sh; chmod +x llmo/run.sh
verso tools install llmo >/dev/null 2>&1; verso tools activate test/llm-off --version 1.0.0 >/dev/null
code 0 verso tools llm test/llm-off
grep -qx 'test_llm_off (group test): hidden, the default' out || bad "a hidden manifest default: $(cat out)"
stdio '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
jq -s -e 'map(select(.id == 2))[0].result.tools | map(.name) | index("test_llm_off") == null' stdio.out >/dev/null ||
    bad "a tool hidden by its manifest is in tools/list"
verso tools deactivate test/llm-off >/dev/null
jq '.llm.group = "station"' llmt/verso.json >m && mv m llmt/verso.json
code 2 verso tools validate llmt; grep -q reserved err || bad "the group station is reserved"
verso tools deactivate test/llm >/dev/null
ok "llm: a tool's visibility for models is the owner's choice over the manifest default"

# Many runs in one call of a heavy tool: a started batch, answered at once by one short line.
mkdir llmb; jq '.id = "test/llm-many" | del(.light) | .llm = {"name": "test_many", "group": "test"}' \
    light/verso.json >llmb/verso.json
printf '#!/bin/sh\necho "$1" >"$2/$1.txt"\n' >llmb/run.sh; chmod +x llmb/run.sh
jq '.executor.args = ["{input.key}", "{output}"] | .timeout_seconds = 30' llmb/verso.json >m && mv m llmb/verso.json
verso tools validate llmb >/dev/null || bad "a heavy llm tool: $(cat err)"
verso tools install llmb >/dev/null 2>&1; verso tools activate test/llm-many --version 1.0.0 >/dev/null
stdio '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
jq -s -e 'map(select(.id == 2))[0].result.tools | map(select(.name == "test_many"))[0].inputSchema.properties |
    (.count.type == "integer") and (.items.type == "array")' stdio.out >/dev/null || bad "count and items are not offered"
many() {
    stdio "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"
    jq -s -r 'map(select(.id == 2))[0].result.content[0].text' stdio.out
}
many test_many '{"key": "same", "count": 100}' >many.json
jq -e '.runs == 100 and (.batch_id | startswith("bat_")) and (.status == "running" or .status == "queued")' many.json \
    >/dev/null || bad "100 runs in one call: $(cat many.json)"
[ "$(wc -c <many.json)" -lt 500 ] || bad "the answer about 100 runs is long: $(cat many.json)"
MANY=$(jq -r .batch_id many.json)
verso batches wait "$MANY" --timeout 60s >/dev/null || bad "the 100 runs did not succeed"
many run_status "{\"run_id\": \"$MANY\"}" >many.json
jq -e '.status == "finished" and .progress.succeeded == 100 and (.artifacts | length) == 20 and .more_artifacts == 80' \
    many.json >/dev/null || bad "run_status of a batch: $(cat many.json)"
many test_many '{"key": "x", "items": [{"key": "one"}, {"key": "two"}]}' >many.json
MANY=$(jq -r .batch_id many.json); verso batches wait "$MANY" --timeout 30s >/dev/null || bad "items did not succeed"
[ "$(verso batches view "$MANY" --json | jq -r '[.items[].run.artifacts[0].name] | join(" ")')" = "one.txt two.txt" ] ||
    bad "items: each run takes its own inputs: $(verso batches view "$MANY" --json)"
many test_many '{"key": "x", "items": [{"key": "one"}, {"key": 5}]}' >many.json
grep -q 'Invalid arguments of run 2' many.json || bad "a wrong item is not named: $(cat many.json)"
verso tools deactivate test/llm-many >/dev/null
ok "llm: count and items make a batch in one call, run_status tells its progress, a wrong item makes no runs"

# Settings: values of this machine that the administrator sets and clients do not see.
mkdir conf; cat >conf/verso.json <<'JSON'
{"schema_version": 1, "id": "test/settings", "version": "1.0.0", "title": "t", "summary": "s",
 "settings": [{"name": "model", "type": "path", "required": true},
              {"name": "level", "type": "integer", "minimum": 1, "default": 2}],
 "executor": {"type": "process", "command": "{package}/run.sh", "args": ["{setting.model}", "{setting.level}"]}}
JSON
cat >conf/run.sh <<'SH'
#!/bin/sh
echo "{\"verso\": \"result\", \"value\": {\"model\": \"$1\", \"level\": $2}}"
SH
chmod +x conf/run.sh; verso tools install conf >/dev/null 2>&1
code 1 verso tools activate test/settings --version 1.0.0; grep -q 'model is not set' err || bad "a required setting"
# The list alone tells what an inactive tool is, what keeps it from running and whether models may see it.
installed() { verso tools installed --json | jq -e --arg id "$1" ".tools[] | select(.tool_id == \$id) | $2" >/dev/null; }
installed test/settings '.title == "t" and .summary == "s" and .has_settings and .active_version == null
    and (.unavailable_reason | contains("model is not set")) and has("llm") == false' || bad "an inactive tool in the list"
installed test/llm-off '.has_settings == false and .llm.visible == false and .llm.name == "test_llm_off"
    and has("unavailable_reason") == false' || bad "the choice for models in the list"
code 4 env VERSO_ADMIN_TOKEN="$TOKEN" verso tools settings test/settings; grep -q permission_denied err || bad "settings for clients"
code 2 verso tools settings test/settings model=relative; grep -q 'absolute path' err || bad "a relative path"
code 2 verso tools settings test/settings level=0; grep -q 'from 1' err || bad "a setting out of range"
code 2 verso tools settings test/settings other=1; grep -q 'unknown setting' err || bad "an unknown setting"
echo model >model.bin
verso tools settings test/settings model="$T/model.bin" --json | jq -e '.error | test("outside the directories")' >/dev/null ||
    bad "a path the sandbox cannot read"
verso tools settings test/settings model=/etc/hostname level=5 >out
grep -q '^level = 5$' out && ! grep -q error out || bad "settings: $(cat out)"
verso tools activate test/settings --version 1.0.0 >/dev/null
verso tools view test/settings --json | jq -e '.input_schema.properties == {}' >/dev/null || bad "clients see settings"
R=$(verso runs create test/settings)
verso runs wait "$R" --timeout 10s --json 2>/dev/null | jq -e '.result == {"model": "/etc/hostname", "level": 5}' >/dev/null ||
    bad "the run did not get the settings"
verso tools settings test/settings --reset level >out; grep -q '^level = 2 (default)$' out || bad "reset: $(cat out)"
code 4 env VERSO_ADMIN_TOKEN="$TOKEN" verso tools remove test/settings --yes; grep -q permission_denied err || bad "a client removed a tool"
code 3 verso tools remove test/settings; grep -q -- "--yes" err && verso tools installed | grep -q test/settings || bad "a tool was removed without a question"
verso tools remove test/settings --yes >out; grep -qx 'removed test/settings' out || bad "removing a tool: $(cat out)"
code 2 verso tools remove test/settings --yes
verso tools installed | grep -q test/settings && bad "a removed tool is still installed"
[ ! -e data/tools/test/settings ] || bad "a removed tool left its files"
[ "$(verso runs view "$R" --json | jq -r .status)" = succeeded ] || bad "a finished run went with its tool"
verso tools install conf >/dev/null 2>&1
verso tools settings test/settings --json | jq -e '.values == {}' >/dev/null || bad "a removed tool left its settings"
ok "settings: required, checked, readable by the sandbox, given to the run, hidden from clients"

# Official tools: valid packages; transcribe with a whisper-cli stub that writes its arguments.
for d in /src/tools/*/; do verso tools validate "$d" >/dev/null || bad "official tool $d"; done
cat >/usr/local/bin/whisper-cli <<'SH'
#!/bin/sh
for a; do [ "$prev" = -of ] && base=$a; prev=$a; done
echo "$*" >"$base.txt"
SH
chmod +x /usr/local/bin/whisper-cli
verso tools install /src/tools/transcribe >/dev/null 2>&1
verso tools settings verso/transcribe model=/etc/hostname gpu=false >/dev/null
verso tools activate verso/transcribe --version "$(jq -r .version /src/tools/transcribe/verso.json)" >/dev/null
curl -s -H "Authorization: Bearer $(cat data/admin-token)" -H 'Accept-Language: ru' "$API/admin/tools" |
    jq -e --slurpfile m /src/tools/transcribe/verso.json \
        '.tools[] | select(.tool_id == "verso/transcribe") | .title == $m[0].titles.ru' >/dev/null ||
    bad "the list of installed tools does not follow the language"
ffmpeg -nostdin -loglevel error -f lavfi -i sine=d=1 talk.ogg
R=$(verso runs create verso/transcribe --file media=talk.ogg 2>/dev/null)
verso runs wait "$R" --timeout 30s --json >out 2>/dev/null; jq -e '.artifacts[0].name == "talk.txt"' out >/dev/null || bad "transcribe"
verso artifacts download "$(jq -r '.artifacts[0].artifact_id' out)" --output talk.txt >/dev/null
grep -q -- '-m /etc/hostname .* -l auto -t 4 -np -otxt .*--no-gpu' talk.txt || bad "whisper arguments: $(cat talk.txt)"
rm /usr/local/bin/whisper-cli
ok "official tools are valid; transcribe converts the audio and passes the settings to whisper-cli"

# web-search with a fake SearXNG that answers with the parameters it got and seven long results; the query "slow"
# takes 20 s.
cat >searxng.py <<'PY'
import http.server, json, time, urllib.parse
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        args = dict(urllib.parse.parse_qsl(url.query))
        if args.get("q") == "slow": time.sleep(20)
        results = [{"title": f"t{i}", "url": f"https://example.com/{i}", "content": "x" * 700, "score": 1} for i in range(7)]
        body = json.dumps({"path": url.path, "args": args, "results": results, "infoboxes": []}).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.end_headers(); self.wfile.write(body)
http.server.ThreadingHTTPServer(("127.0.0.1", 8888), Handler).serve_forever()
PY
python3 searxng.py 2>/dev/null & FAKE=$!
verso tools install /src/tools/web-search >/dev/null 2>&1
for _ in $(seq 50); do verso tools activate verso/web-search >/dev/null 2>&1 && break; sleep 0.1; done
R=$(echo '{"q": "Κοσμε & co", "time_range": "week"}' | verso runs create verso/web-search --input -)
verso runs wait "$R" --timeout 10s --json 2>/dev/null | jq -e '.result.path == "/search" and .result.args ==
    {"format": "json", "q": "Κοσμε & co", "language": "auto", "time_range": "week", "pageno": "1"}' >/dev/null ||
    bad "web-search parameters"
ok "web-search: a light HTTP tool sends SearXNG its query string"

# web-read against a local site: an article with a table its text lacks, a page in windows-1251, one that needs
# JavaScript, a refusal. The binary goes into test copies of the package (the server's PATH starts with target/debug,
# which the sandbox does not read); the open copy may read the home network, the closed one is the official manifest.
mkdir site; python3 - <<'PY'
para = "<p>" + "Words of a long article that goes on and on about many things. " * 12 + "</p>"
table = "<table><tr><th>Version</th><th>Date</th></tr><tr><td>3.15.3</td><td>2026-12-08</td></tr><tr><td>3.14.9</td><td>2026-10-01</td></tr></table>"
open("site/article.html", "w").write(f"<html><head><title>Releases</title></head><body><article>{para * 3}</article><aside>{table}</aside></body></html>")
open("site/cp1251.html", "wb").write(("<html><head><meta charset=windows-1251><title>R</title></head><body><article>"
    + "<p>" + "\u041f\u0440\u0438\u0432\u0435\u0442, \u043c\u0438\u0440. " * 40 + "</p></article></body></html>").encode("cp1251"))
open("site/js.html", "w").write('<html><body><div id="root"></div><noscript>Enable JavaScript</noscript><script src="a.js"></script></body></html>')
PY
python3 -m http.server 8811 --bind 0.0.0.0 --directory site >/dev/null 2>&1 & SITE=$!
IP=$(hostname -I | awk '{print $1}')
for v in open closed; do
    mkdir wr-$v; strip -o wr-$v/verso-web-read /src/target/debug/verso-web-read
    jq --arg v $v '.id = "test/web-read-\($v)" | .executor.command = "{package}/verso-web-read"
        | if $v == "open" then .executor.args = ["--allow-private-addresses"] + .executor.args else . end' \
        /src/tools/web-read/verso.json >wr-$v/verso.json
    verso tools install wr-$v >/dev/null 2>&1; verso tools activate test/web-read-$v --version "$(jq -r .version /src/tools/web-read/verso.json)" >/dev/null
done
for _ in $(seq 50); do curl -fs "http://$IP:8811/js.html" >/dev/null && break; sleep 0.1; done
R=$(jq -n --arg u "http://$IP:8811/article.html http://$IP:8811/cp1251.html http://$IP:8811/js.html" '{urls: $u}' |
    verso runs create test/web-read-open --input -)
verso runs wait "$R" --timeout 30s --json >out.json 2>/dev/null || bad "web-read failed: $(cat out.json)"
jq -e '[.result.pages[].status] == ["ok", "ok", "javascript_required"] and .result.pages[0].title == "Releases"
    and (.result.pages[0].text | contains("3.15.3 | 2026-12-08")) and (.result.pages[1].text | contains("\u041f\u0440\u0438\u0432\u0435\u0442"))' \
    out.json >/dev/null || bad "web-read pages: $(jq -c '.result.pages[] | {status, title, text: .text[:80]}' out.json)"
# a model may write the addresses as a JSON list inside the string
R=$(jq -n --arg u "http://$IP:8811/missing.html" '{urls: ([$u] | tojson)}' | verso runs create test/web-read-open --input -)
verso runs wait "$R" --timeout 30s --json 2>/dev/null | jq -e '.result.pages[0].status == "not_found"' >/dev/null || bad "web-read 404"
R=$(jq -n --arg u "http://$IP:8811/article.html http://localhost:8790/health" '{urls: $u}' | verso runs create test/web-read-closed --input -)
verso runs wait "$R" --timeout 30s --json 2>/dev/null | jq -e '[.result.pages[].status] == ["private_address", "private_address"]' \
    >/dev/null || bad "web-read read the home network"
ok "web-read: article text with a dropped table, windows-1251, a JavaScript page, 404; the home network is refused"

# The same tools for AI agents over MCP: the built-in tools of the station and the agent tools the device may run; a
# call of a package tool is a run, answered with a short result, and the instructions tell the model what to do.
MCP=http://127.0.0.1:8790/mcp
mcp() { curl -s -H "Authorization: Bearer ${2:-$TOKEN}" -H 'Content-Type: application/json' -d "$1" "$MCP${3:+?groups=$3}"; }
call() { mcp "{\"jsonrpc\": \"2.0\", \"id\": 3, \"method\": \"tools/call\", \"params\": {\"name\": \"$1\", \"arguments\": $2}}" "${3:-$TOKEN}" "${4:-}"; }
mcp '{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}' |
    jq -e '.result.protocolVersion == "2025-03-26" and .result.serverInfo.name == "verso"' >/dev/null || bad "mcp initialize"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$H" -d '{"jsonrpc": "2.0", "method": "notifications/initialized"}' $MCP)" = 202 ] ||
    bad "mcp notification"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$H" $MCP)" = 405 ] || bad "mcp GET"
[ "$(curl -s -o /dev/null -w '%{http_code}' -d '{}' $MCP)" = 401 ] || bad "mcp without a token"
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' >out.json
jq -e '[.result.tools[].name] | sort == ["draft_pipeline", "extract_audio", "list_tools", "my_runs", "read_file",
    "run_status", "station_load", "station_status", "web_read", "web_search"]' out.json >/dev/null || bad "mcp tools: $(cat out.json)"
jq -e '.result.tools[] | select(.name == "web_search") | .inputSchema.required == ["q"] and
    (.inputSchema | has("x-verso-order") | not) and (.description | startswith("Search the internet"))' out.json >/dev/null ||
    bad "mcp tool declaration"
verso devices add searcher --allow tools.run:verso/web-search >searcher.token 2>/dev/null
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$(cat searcher.token)" |
    jq -e '[.result.tools[].name] | sort == ["draft_pipeline", "list_tools", "my_runs", "read_file", "run_status",
        "station_status", "web_search"]' >/dev/null ||
    bad "mcp tools of a narrow device"
call station_load '{}' "$(cat searcher.token)" |
    jq -e '.result.isError and (.result.content[0].text | contains("no tool station_load"))' >/dev/null ||
    bad "mcp station_load of a device without the stats right"
mcp '{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}' >init.json
jq -e '.result.instructions | startswith("Tools of a Verso station") and
    contains("Group web: web_read, web_search") and contains("Group audio: extract_audio") and
    contains("Today is ")' init.json >/dev/null ||
    bad "mcp instructions: $(cat init.json)"
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$TOKEN" web >group.json
jq -e '[.result.tools[].name] | sort == ["run_status", "web_read", "web_search"]' group.json >/dev/null ||
    bad "mcp ?groups=web: $(cat group.json)"
mcp '{"jsonrpc": "2.0", "id": 9}' | jq -e '.id == 9 and .error.code == -32600' >/dev/null || bad "mcp: a request without a method"
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$TOKEN" station >group.json
jq -e '[.result.tools[].name] | sort == ["my_runs", "read_file", "run_status", "station_load",
    "station_status"]' group.json >/dev/null || bad "mcp ?groups=station: $(cat group.json)"
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$TOKEN" nothing >group.json
jq -e '.result.tools == []' group.json >/dev/null || bad "mcp ?groups=nothing: $(cat group.json)"
call web_search '{"q": "rust"}' "$TOKEN" station | jq -e '.result.isError and
    (.result.content[0].text | contains("no tool web_search"))' >/dev/null || bad "mcp ?groups=station: web_search"
# One tool left out of a list by its name, and a device forbidden a tool on top of every other one.
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$TOKEN" 'web,-web_read' >group.json
jq -e '[.result.tools[].name] == ["run_status", "web_search"]' group.json >/dev/null ||
    bad "mcp ?groups=web,-web_read: $(cat group.json)"
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$TOKEN" '-my_runs' >group.json
jq -e '[.result.tools[].name] | sort == ["draft_pipeline", "extract_audio", "list_tools", "read_file", "run_status",
    "station_load", "station_status", "web_read", "web_search"]' group.json >/dev/null ||
    bad "mcp ?groups=-my_runs: $(cat group.json)"
call my_runs '{}' "$TOKEN" '-my_runs' | jq -e '.result.isError and
    (.result.content[0].text | contains("no tool my_runs"))' >/dev/null || bad "mcp ?groups=-my_runs: my_runs"
mcp '{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}' \
    "$TOKEN" '-my_runs' | jq -e '.result.instructions | contains("my_runs") | not' >/dev/null ||
    bad "mcp ?groups=-my_runs names my_runs in the instructions"
verso devices add denied --allow 'tools.run:*' --allow tools.deny:verso/web-search \
    --allow tools.deny:station/read_file >denied.token 2>/dev/null
DENY=$(cat denied.token)
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$DENY" |
    jq -e '[.result.tools[].name] | sort == ["draft_pipeline", "extract_audio", "list_tools", "my_runs", "run_status",
        "station_status", "web_read"]' >/dev/null || bad "mcp tools of a device that denied two of them"
for N in web_search read_file; do
    call "$N" '{}' "$DENY" | jq -e '.result.isError and (.result.content[0].text | contains("no tool"))' >/dev/null ||
        bad "mcp $N of a device that denied it"
done
env VERSO_TOKEN=$DENY verso tools list --json |
    jq -e '[.tools[] | select(.tool_id == "verso/web-search")] | length == 0' >/dev/null ||
    bad "a denied tool is in the catalog of that device"
code 2 env VERSO_TOKEN=$DENY verso runs create verso/web-search
# A device that may hand out rights cannot hand them out without the denial it carries itself.
verso devices add keeper --allow devices.manage --allow 'tools.run:*' --allow tools.deny:verso/web-search \
    --allow tools.deny:station/read_file >keeper.token 2>/dev/null
KEEPER=$(cat keeper.token)
code 4 env VERSO_ADMIN_TOKEN=$KEEPER verso devices add weak --allow 'tools.run:*'
grep -q permission_denied err || bad "a device with a denial handed out rights without it"
# Rights the keeper's denials do not cover: it may not hand such rights on, so it must not revoke that device either.
verso devices add loose --allow 'tools.run:*' >/dev/null 2>&1
LOOSE=$(verso devices list --json | jq -r '.devices[] | select(.name == "loose") | .device_id')
code 4 env VERSO_ADMIN_TOKEN=$KEEPER verso devices revoke "$LOOSE"
verso devices list --json | jq -e '[.devices[] | select(.name == "loose")] | length == 1' >/dev/null ||
    bad "the keeper revoked a device whose rights go beyond what it may give"
code 0 env VERSO_ADMIN_TOKEN=$KEEPER verso devices add same --allow 'tools.run:*' \
    --allow tools.deny:verso/web-search --allow tools.deny:station/read_file
ok "a tool left out by name is gone from the list, the instructions and the call; a device's tools.deny takes one away everywhere"
call my_runs '{}' >call.json
jq -e '.result.isError == false' call.json >/dev/null || bad "mcp my_runs: $(cat call.json)"
jq -r '.result.content[0].text' call.json | jq -e '.runs | type == "array" and length <= 10' >/dev/null ||
    bad "mcp my_runs: $(cat call.json)"
call my_runs '{"limit": 0}' | jq -e '.result.isError and
    (.result.content[0].text | contains("Invalid arguments"))' >/dev/null || bad "mcp my_runs with limit 0"
call run_status "{\"run_id\": \"$R\"}" >call.json
jq -e '.result.isError == false' call.json >/dev/null || bad "mcp run_status: $(cat call.json)"
jq -r '.result.content[0].text' call.json | jq -e --arg r "$R" '.run_id == $r and has("status")' >/dev/null ||
    bad "mcp run_status: $(cat call.json)"
call run_status '{"run_id": "run_missing"}' | jq -e '.result.isError and
    (.result.content[0].text | contains("No run run_missing"))' >/dev/null || bad "mcp run_status of a missing run"
call run_status "{\"run_id\": \"$R\"}" "$(cat searcher.token)" | jq -e --arg r "$R" \
    '.result.isError and (.result.content[0].text | contains("No run " + $r))' >/dev/null ||
    bad "mcp run_status of a run of another device"

# read_file: a small sandboxed tool writes a text note and a binary file; the note is read back in portions and
# compared with the downloaded file, then the refusals are checked.
mkdir reft; echo '{"schema_version": 1, "id": "test/read-file", "version": "1.0.0", "title": "t", "summary": "s",
    "executor": {"type": "process", "command": "{package}/run.sh", "args": ["{output}"]}}' >reft/verso.json
cat >reft/run.sh <<'SH'
#!/bin/sh
printf 'First line: caf\303\251, \316\224 and \342\202\254.\n' >"$1/note.txt"
printf 'Second line of the note, plain words only.\n' >>"$1/note.txt"
printf 'Third line, long enough to need another portion.\n' >>"$1/note.txt"
printf 'The fourth line, the last one of the note.\n' >>"$1/note.txt"
printf '\377\376\375\374\373' >"$1/data.bin"
SH
chmod +x reft/run.sh
verso tools install reft >/dev/null 2>&1; verso tools activate test/read-file --version 1.0.0 >/dev/null
RR=$(verso runs create test/read-file 2>/dev/null)
verso runs wait "$RR" --timeout 30s --json >rfile.json || bad "the read_file test run did not finish"
NOTE=$(jq -r '.artifacts[] | select(.name == "note.txt") | .artifact_id' rfile.json)
BIN=$(jq -r '.artifacts[] | select(.name == "data.bin") | .artifact_id' rfile.json)
[ -n "$NOTE" ] && [ -n "$BIN" ] || bad "the test tool left no artifacts: $(cat rfile.json)"
: >parts.txt; off=0; n=0
while [ $n -lt 30 ]; do
    n=$((n + 1))
    call read_file "{\"artifact_id\": \"$NOTE\", \"offset\": $off, \"max_chars\": 10}" >part.json
    jq -e '.result.isError == false' part.json >/dev/null || bad "mcp read_file: $(cat part.json)"
    jq -j '.result.content[0].text | fromjson | .text' part.json >>parts.txt
    off=$(jq -r '.result.content[0].text | fromjson | .next_offset' part.json)
    [ "$off" = null ] && break
done
[ "$off" = null ] || bad "read_file did not reach the end of the file"
verso artifacts download "$NOTE" --output note.txt >/dev/null
cmp parts.txt note.txt || bad "read_file portions are not the file"
call read_file '{"artifact_id": "art_missing"}' | jq -e '.result.isError and
    (.result.content[0].text | contains("The file ID is not available"))' >/dev/null ||
    bad "mcp read_file of a missing file"
call read_file "{\"artifact_id\": \"$NOTE\"}" "$(cat searcher.token)" | jq -e '.result.isError and
    (.result.content[0].text | contains("The file ID is not available"))' >/dev/null ||
    bad "mcp read_file of a file of another device"
call read_file "{\"artifact_id\": \"$BIN\"}" | jq -e '.result.isError and
    (.result.content[0].text | contains("not a text file"))' >/dev/null ||
    bad "mcp read_file of a binary file"
call read_file "{\"artifact_id\": \"$NOTE\", \"offset\": -1}" | jq -e '.result.isError and
    (.result.content[0].text | contains("Invalid arguments"))' >/dev/null ||
    bad "mcp read_file with a negative offset"
verso tools deactivate test/read-file >/dev/null
ok "mcp read_file: portions join into the downloaded file, missing, another device's, binary and negative offset refused"
call my_runs '{}' "$(cat searcher.token)" | jq -r '.result.content[0].text' |
    jq -e --arg r "$R" '[.runs[] | select(.run_id == $r)] | length == 0' >/dev/null ||
    bad "mcp my_runs of another device lists a run of the server's token"
call station_status '{}' >call.json
jq -e '(.result.content[0].text | type) == "string"' call.json >/dev/null ||
    bad "mcp station_status: $(cat call.json)"
call web_search '{"q": "rust"}' | jq -e '.result.isError == false' >out.json || bad "mcp web_search: $(cat out.json)"
call web_search '{"q": "rust"}' | jq -r '.result.content[0].text' | jq -e 'keys == ["results"] and (.results | length) == 5
    and (.results[0] | keys) == ["content", "title", "url"] and (.results[0].content | length) == 601' >/dev/null ||
    bad "mcp web_search result is not shortened"
call web_search '{}' | jq -e '.result.isError and (.result.content[0].text | contains("Invalid arguments"))' >/dev/null ||
    bad "mcp invalid arguments"
call web_read "{\"urls\": \"http://$IP:8811/article.html\"}" | jq -r '.result.content[0].text' |
    jq -e '.pages[0].status == "private_address"' >/dev/null || bad "mcp web_read"
code 28 curl -s -m 1 -H "$H" -d '{"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "web_search", "arguments": {"q": "slow"}}}' $MCP
left() { verso runs list --limit 5 --json | jq -e '[.runs[] | select(.tool_id == "verso/web-search")][0].status == "cancelled"' >/dev/null; }
for _ in $(seq 30); do left && break; sleep 0.1; done
left || bad "a call the client left did not cancel its run"

# What the station offers a model: the catalogue of groups, the instructions, and the groups a client asks for.
verso llm --json >llm.json
jq -e '
    ([.groups[] | select(.id == "station")][0] | .default == true and ([.tools[].name] | index("my_runs") != null)) and
    ([.groups[] | select(.id == "web")][0] | .default == false and
        ([.tools[].name] | sort == ["web_read", "web_search"])) and
    ([.groups[] | select(.id == "audio")][0] | .default == true and
        ([.tools[].name] | sort == ["extract_audio"])) and
    ([.groups[].id] | index("station") and index("web") and index("audio")) and
    (.instructions | startswith("You are the chat model of a Verso station") and
        contains("Group audio: extract_audio"))' llm.json >/dev/null ||
    bad "llm catalogue: $(cat llm.json)"
verso llm --groups web --json | jq -e '[.groups[].id] == ["web"]' >/dev/null || bad "llm --groups web"
curl -s -H "Authorization: Bearer $TOKEN" -H 'Accept-Language: ru' "$API/llm" |
    jq -e --slurpfile t /src/i18n/ru.json --slurpfile m /src/tools/web-search/verso.json '(.groups | map({key: .id, value: .}) | from_entries) as $g |
        $g.station.title == $t[0]["Station"] and ($g.station | has("confirm") | not) and
        ([$g.station.tools[] | select(.name == "my_runs").title] == [$t[0]["My runs"]]) and
        $g.web.title == $t[0]["Web search"] and $g.web.confirm == $m[0].llm.confirms.ru and
        ([$g.web.tools[] | select(.name == "web_search").title] == [$m[0].titles.ru])' >/dev/null ||
    bad "the catalogue does not follow the client's language"
verso llm >llm.txt
grep -qx 'web (off by default)' llm.txt || bad "llm text: $(cat llm.txt)"
grep -q '^audio ' llm.txt || bad "llm text: the audio group: $(cat llm.txt)"
! grep -qx 'audio (off by default)' llm.txt || bad "llm text: audio is on by default: $(cat llm.txt)"
grep -q '^  web_search — ' llm.txt || bad "llm text: a tool without a description: $(cat llm.txt)"
grep -q '^  extract_audio — ' llm.txt || bad "llm text: a tool without a description: $(cat llm.txt)"
verso llm --instructions >llm.txt
grep -q 'Group web: web_read, web_search' llm.txt || bad "llm --instructions: $(cat llm.txt)"
grep -q 'Group audio: extract_audio' llm.txt || bad "llm --instructions: $(cat llm.txt)"
# A device that may run one tool only is offered that tool alone, not the station's own tools.
curl -s -H "Authorization: Bearer $(cat searcher.token)" $API/llm >llm.json
jq -e '[.groups[].tools[].name] | index("station_load") == null' llm.json >/dev/null ||
    bad "llm of a narrow device: $(cat llm.json)"
code 2 verso mcp --groups 'bad group' </dev/null
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
    | verso mcp --groups web >stdio.out || bad "mcp --groups over stdio"
jq -s -e '[.[] | select(.id == 2)][0].result.tools | map(.name) | sort == ["run_status", "save_file", "web_read", "web_search"]' stdio.out >/dev/null ||
    bad "mcp --groups web over stdio: $(cat stdio.out)"
ok "llm: the catalogue a client shows, its groups and instructions; verso mcp --groups"

# A tool a model may call with a file: the model names an artifact it already has, the run gets that file, and the
# files of the run come back in the result and as resource_link content items.
mkdir llmf; cp -r $EX/text-stats/. llmf/
jq '.id = "test/text-stats-llm" | .llm = {"name": "text_stats", "group": "files", "description": "Count words in a text file."}' \
    llmf/verso.json >m && mv m llmf/verso.json
verso tools validate llmf >/dev/null || bad "an llm tool with a file input: $(cat err)"
verso tools install llmf >/dev/null 2>&1; verso tools activate test/text-stats-llm --version 1.0.0 >/dev/null
SART=$(jq -r '.artifacts[0].artifact_id' stats.json)
mcp '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' "$TOKEN" files >group.json
jq -e '[.result.tools[].name] == ["text_stats", "run_status"]' group.json >/dev/null || bad "mcp ?groups=files: $(cat group.json)"
jq -e '.result.tools[0].inputSchema.properties.text | (.properties.artifact_id != null and .properties.upload_id != null) and
    .minProperties == 1 and .maxProperties == 1' group.json >/dev/null ||
    bad "the file field of a model: $(cat group.json)"
call text_stats "{\"text\": {\"artifact_id\": \"$SART\"}}" "$TOKEN" files >call.json
jq -e '.result.isError == false' call.json >/dev/null || bad "mcp text_stats: $(cat call.json)"
jq -r '.result.content[0].text' call.json | jq -e '(.result // .) | (.words | type == "number") and (.files | length == 1) and
    (.files[0].name | endswith("-words.csv")) and .files[0].type == "text/csv" and .files[0].size > 0' >/dev/null ||
    bad "mcp text_stats files: $(jq -r '.result.content[0].text' call.json)"
FA=$(jq -r '.result.content[0].text' call.json | jq -r '.files[0].artifact_id')
jq -e --arg a "$FA" '.result.content[1] | .type == "resource_link" and .uri == ("/api/v1/artifacts/" + $a + "/content") and
    (.name | endswith("-words.csv")) and .mimeType == "text/csv" and .size > 0' call.json >/dev/null ||
    bad "mcp text_stats resource_link: $(cat call.json)"
URI=$(jq -r '.result.content[1].uri' call.json)
curl -s -H "$H" "http://127.0.0.1:8790$URI" >llm.csv
[ -s llm.csv ] || bad "the linked file cannot be downloaded"
# The same file belongs to another device: the call must fail instead of handing it over.
verso devices add filer --allow tools.run:test/text-stats-llm >filer.token 2>/dev/null
call text_stats "{\"text\": {\"artifact_id\": \"$SART\"}}" "$(cat filer.token)" files >call.json
jq -e '.result.isError and (.result.content[0].text | contains("is not available"))' call.json >/dev/null ||
    bad "mcp text_stats with a file of another device: $(cat call.json)"
call text_stats '{"text": {"artifact_id": "art_missing"}}' "$TOKEN" files >call.json
jq -e '.result.isError and (.result.content[0].text | contains("is not available"))' call.json >/dev/null ||
    bad "mcp text_stats with a missing file: $(cat call.json)"
ok "llm: tools with files — artifact_id in, files and resource_link out, another device's file refused"
# The same tool over the stdio bridge, as an agent on this computer uses it: a file goes in by its path, and the result
# is saved by a path.
agent() {
    stdio "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"
    jq -s 'map(select(.id == 2))[0].result' stdio.out >agent.json
}
stdio '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
jq -s -e 'map(select(.id == 1))[0].result.instructions | startswith("This computer is connected to a Verso station") and
    contains("Tools of a Verso station")' stdio.out >/dev/null || bad "the bridge: instructions: $(cat stdio.out)"
jq -s -e 'map(select(.id == 2))[0].result.tools | (map(.name) | index("save_file") != null) and
    (map(select(.name == "text_stats"))[0].inputSchema.properties.text.properties | has("path") and (has("upload_id") | not)) and
    (map(select(.name == "run_status"))[0] | .annotations.readOnlyHint and (.inputSchema.properties | has("wait_seconds")))' \
    stdio.out >/dev/null || bad "the bridge: tools/list: $(cat stdio.out)"
printf 'one two two\n' >"local words.txt"
agent text_stats "{\"text\": {\"path\": \"$PWD/local words.txt\"}}"
jq -e '(.isError | not) and ([.content[].type] == ["text", "text"]) and (.content[1].text | contains("save_file"))' \
    agent.json >/dev/null || bad "the bridge: a local file: $(cat agent.json)"
LA=$(jq -r '.content[0].text | fromjson | .files[0].artifact_id' agent.json)
agent save_file "{\"artifact_id\": \"$LA\", \"path\": \"$PWD/saved/new/\"}"
SAVED=$(jq -r '.content[0].text | fromjson | .saved' agent.json)
[ "$SAVED" = "$PWD/saved/new/local words-words.csv" ] && [ -s "$SAVED" ] || bad "the bridge: save_file: $(cat agent.json)"
agent save_file "{\"artifact_id\": \"$LA\", \"path\": \"$SAVED\"}"
jq -e '.isError and (.content[0].text | contains("already exists"))' agent.json >/dev/null ||
    bad "the bridge: save_file over a file: $(cat agent.json)"
agent save_file "{\"artifact_id\": \"$LA\", \"path\": \"here.csv\"}"
jq -e '.isError and (.content[0].text | contains("not an absolute path"))' agent.json >/dev/null ||
    bad "the bridge: a relative path: $(cat agent.json)"
agent text_stats "{\"text\": {\"path\": \"$PWD/missing.txt\"}}"
jq -e '.isError and (.content[0].text | contains("missing.txt"))' agent.json >/dev/null ||
    bad "the bridge: a missing file: $(cat agent.json)"
agent text_stats '{"text": {"wrong": 1}}'
jq -e '.isError and (.content[0].text | contains("/absolute/path") and (contains("upload_id") | not))' agent.json >/dev/null ||
    bad "the bridge: how a file is given: $(cat agent.json)"
# Several calls of one bridge that gives each of them no time: the file goes on after the call that began it, and the
# same call made again finds it; a result is saved the same way.
mkfifo bridge.in bridge.out
VERSO_MCP_CALL_MS=1 verso mcp --groups files <bridge.in >bridge.out 2>/dev/null & BRIDGE=$!
exec 7>bridge.in 8<bridge.out
ask() {
    echo "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}" >&7
    read -r -t 20 REPLY <&8 || bad "the bridge: no answer to $1"
    jq -c '.result.content[0].text | fromjson' <<<"$REPLY"
}
again() { # NAME ARGUMENTS STATUS: until the answer has another status
    AGAIN=0
    for _ in $(seq 100); do
        TOLD=$(ask "$1" "$2"); [ "$(jq -r .status <<<"$TOLD")" = "$3" ] || return 0
        AGAIN=$((AGAIN + 1)); sleep 0.1
    done
    bad "the bridge: $1 is $3 for ever"
}
head -c 30000000 /dev/zero | tr '\0' 'a' >big.txt
UPLOADS=$(ls data/uploads | wc -l)
again text_stats "{\"text\": \"$PWD/big.txt\"}" sending
[ "$AGAIN" -gt 0 ] || bad "the bridge: a call without time waited for the file"
[ $(($(ls data/uploads | wc -l) - UPLOADS)) -le 1 ] || bad "the bridge: the file was sent more than once"
TOLD=$(jq -c 'if .run_id then . else {run_id: "", done: .} end' <<<"$TOLD"); LONG=$(jq -r .run_id <<<"$TOLD")
[ -z "$LONG" ] || verso runs wait "$LONG" --timeout 30s >/dev/null || bad "the bridge: the run after a slow file"
again save_file "{\"artifact_id\": \"$LA\", \"path\": \"$PWD/saved/later.csv\"}" saving
cmp "$SAVED" saved/later.csv || bad "the bridge: a file saved over several calls: $TOLD"
exec 7>&- 8<&-; wait $BRIDGE || true; rm big.txt
ok "mcp: over stdio an agent gives a file of this computer by path and saves the result with save_file; slow files go on"

kill $FAKE $SITE; wait $FAKE $SITE 2>/dev/null || true
ok "mcp: built-in station tools and the agent tools, the groups a client asks for, the instructions for a model"

# Failure in the middle of work: ffmpeg is replaced with a slow stub.
stop TERM
printf '#!/bin/sh\nexec sleep 60\n' >slow/ffmpeg; chmod +x slow/ffmpeg
PATH="$T/slow:$PATH" start
# Cancelling, and a batch with a partial result.
R=$(echo "$INPUT" | verso runs create $TOOL --input -)
Q=$(echo "$INPUT" | verso runs create $TOOL --input -)
sleep 0.5
[ "$(verso runs cancel "$Q" --json | jq -r .status)" = cancelled ] || bad "the queued run was not cancelled at once"
verso runs cancel "$R" >/dev/null; verso runs cancel "$R" >/dev/null
code 1 verso runs wait "$R" --timeout 10s --json; [ "$(jq -r .status out)" = cancelled ] || bad "the started run was not cancelled"
! pgrep -x sleep >/dev/null || bad "the process survived the cancel"
ok "cancelling a queued and a started run stops the process"

R=$(echo "$INPUT" | verso runs create $TOOL --input -)
OLD=$(verso runs create $STATS --file text=βιβλιο.txt 2>/dev/null)
edit 'del(.sumary) | .version = "2.0.0" | .executor.requires = []'
cat >new/main.py <<'PY'
import json, os, signal, subprocess, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
subprocess.Popen(["sh", "-c", "trap '' TERM; sleep 60; :"])
leak = [k for k in os.environ if k.startswith("VERSO_")]
print("ordinary output")
print(json.dumps({"verso": "progress", "value": 0.5, "message": f"leak={leak}"}), flush=True)
time.sleep(60)
PY
verso tools install new >/dev/null 2>&1; verso tools activate $STATS --version 2.0.0 >/dev/null
verso runs cancel "$R" >/dev/null
verso runs wait "$OLD" --timeout 10s --json 2>/dev/null | jq -e '.tool_version == "1.0.0" and .result.words == 6' >/dev/null || bad "the run changed its version"
ok "an accepted run finishes on its own tool version"
R=$(verso runs create $STATS --file text=βιβλιο.txt 2>/dev/null); sleep 1
verso runs view "$R" --json | jq -e '.progress == {"value": 0.5, "message": "leak=[]"}' >/dev/null || bad "progress or environment"
code 1 verso tools remove $STATS --yes; grep -q tool_in_use err || bad "a tool with a running task was removed: $(cat err)"
verso tools view $STATS >/dev/null || bad "a refused removal changed the tool"
verso runs cancel "$R" >/dev/null; code 1 verso runs wait "$R" --timeout 15s
! pgrep -x sleep >/dev/null || bad "a descendant survived the cancel"
verso tools deactivate $STATS >/dev/null; code 2 verso tools view $STATS
ok "progress is visible; cancelling also ends descendants that ignore SIGTERM"

B=$(verso batches create --name "Night")
code 1 verso batches start "$B"; grep -q batch_empty err || bad "an empty batch started"
verso batches add "$B" $TOOL --file "video=κλιπ 1.mp4" >/dev/null 2>&1
verso batches add "$B" $TOOL --file video=evil.mp4 >/dev/null 2>&1
echo "$INPUT" | jq '.format = "mp3"' | verso batches add "$B" $TOOL --input - >/dev/null
code 2 verso batches wait "$B"
KB=$(verso batches create --idempotency-key kb); KI=$(echo "$INPUT" | verso batches add "$KB" $TOOL --input - --idempotency-key ki)
stop TERM; start    # the draft survives a restart; from here on, the real ffmpeg
[ "$(echo "$INPUT" | verso runs create $TOOL --input - --idempotency-key k1)" = "$(cat id1)" ] || bad "run key lost on restart"
[ "$(verso batches create --idempotency-key kb)" = "$KB" ] || bad "batch key lost on restart"
[ "$(echo "$INPUT" | verso batches add "$KB" $TOOL --input - --idempotency-key ki)" = "$KI" ] || bad "item key lost on restart"
[ "$(verso batches view "$KB" --json | jq .progress.total)" = 1 ] || bad "a retried item was added twice"
ok "idempotency keys survive a restart: a retry returns the run, the batch and the item created before it"
for i in 1 2; do verso batches start "$B" --json >start$i & P[i]=$!; done
wait "${P[1]}"; wait "${P[2]}"
runs_of() { jq -c '[.items[].run.run_id]' "$1"; }
[ "$(runs_of start1)" = "$(runs_of start2)" ] && [ "$(runs_of start1 | jq 'unique | length')" = 3 ] || bad "two starts made different runs"
[ "$(verso runs list --limit 200 --json | jq --arg b "$B" '[.runs[] | select(.batch_id == $b)] | length')" = 3 ] || bad "extra runs"
code 1 verso batches wait "$B" --timeout 1m --json
jq -e '.status == "finished" and .progress.succeeded == 2 and .progress.failed == 1' out >/dev/null || bad "batch outcome"
jq -r '.items[].run.artifacts[]? | "\(.artifact_id) \(.name)"' out >arts
while read -r id name; do verso artifacts download "$id" --output "batch-$name" >/dev/null; done <arts
cmp a.wav "batch-κλιπ 1.wav"
[ "$(ffprobe -v error -show_entries stream=codec_name -of csv=p=0 "batch-κλιπ 1.mp3")" = mp3 ] || bad "mp3 from the batch"
code 1 verso batches add "$B" $TOOL --input <(echo "$INPUT"); grep -q batch_started err || bad "adding after the start"
ok "batch: two starts make 3 runs, one failure does not prevent downloading the rest"
verso runs list --batch "$B" --limit 200 --json >flt.json
[ "$(jq -c '[.runs[].run_id] | sort' flt.json)" = "$(runs_of start1 | jq -c 'sort')" ] || bad "runs list --batch"
jq -e --arg b "$B" '(.runs | length) > 0 and ([.runs[] | select(.batch_id != $b)] | length == 0)' flt.json >/dev/null ||
    bad "runs list --batch returned another run"
verso runs list --status succeeded --limit 200 --json >flt.json
[ "$(jq -c '[.runs[].run_id] | sort' flt.json)" = \
    "$(verso runs list --limit 200 --json | jq -c '[.runs[] | select(.status == "succeeded") | .run_id] | sort')" ] ||
    bad "runs list --status succeeded"
verso runs list --tool "$TOOL" --limit 200 --json >flt.json
jq -e --arg t "$TOOL" '(.runs | length) > 0 and ([.runs[] | select(.tool_id != $t)] | length == 0)' flt.json >/dev/null ||
    bad "runs list --tool"
code 2 verso runs list --status bogus; grep -q invalid_input err || bad "an unknown status"
ok "runs list: --batch, --status and --tool narrow it, an unknown status is exit code 2"

stop TERM; PATH="$T/slow:$PATH" start
B=$(verso batches create)
for _ in 1 2 3; do echo "$INPUT" | verso batches add "$B" $TOOL --input - >/dev/null; done
verso batches start "$B" >/dev/null; sleep 0.5
verso batches cancel "$B" >/dev/null
code 1 verso batches wait "$B" --timeout 10s --json; [ "$(jq .progress.cancelled out)" = 3 ] || bad "cancelling a batch"
ok "cancelling a batch stops all its runs"

HB=$(verso batches create)
for _ in 1 2; do echo "$INPUT" | verso batches add "$HB" $TOOL --input - >/dev/null; done
HUNG=$(verso batches start "$HB" --json | jq -r '.items[0].run.run_id')
NEXT=$(echo "$INPUT" | verso runs create $TOOL --input -)
code 124 verso runs wait "$HUNG" --timeout 1s --json; tail -1 err | jq -e '.error.code == "timeout"' >/dev/null || bad "timeout code"; ok "wait timeout: exit code 124"
code 2 verso runs download "$HUNG"; grep -q "verso runs wait" err || bad "download of a running run"
verso runs wait "$HUNG" >/dev/null 2>&1 & W=$!; sleep 0.5; kill -TERM $W; G=0; wait $W || G=$?
[ $G = 143 ] || bad "SIGTERM while waiting: exit code $G"
[ "$(verso runs view "$NEXT" --json | jq -r .wait_reason)" = executor_busy ] || bad "wait_reason"
WAITS=$(tr_ru "Waiting for the previous run to finish")
[ "$(named ru "$API/runs/$NEXT" .wait_summary)" = "$WAITS" ] || bad "why a run waits, in the client's language"
[ "$(named ru "$API/runs?limit=50" ".runs[] | select(.run_id == \"$NEXT\").wait_summary")" = "$WAITS" ] || bad "the same in the list"
stop KILL; pkill -x sleep || true
start
verso runs view "$HUNG" --json | jq -e '.error.code == "execution_interrupted"' >/dev/null || bad "interrupted run"
verso runs wait "$NEXT" --timeout 1m >/dev/null
code 1 verso batches wait "$HB" --timeout 1m --json
jq -e '.status == "finished" and .progress.failed == 1 and .progress.succeeded == 1' out >/dev/null || bad "batch after a crash"
verso artifacts download "$ART" --output b.wav >/dev/null; cmp a.wav b.wav
ok "after a crash: the started run failed, the queued ones completed (also in its batch), the old result is unchanged"

# Only the local administrator deletes a result.
ADMIN=$(cat data/admin-token)
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $(cat data/token)" $API/artifacts/$ART)" = 403 ] &&
    jq -e '.code == "permission_denied"' out >/dev/null || bad "a client deleted a result"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/artifacts/art_nope)" = 404 ] ||
    bad "a missing result is not 404"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/artifacts/$ART)" = 200 ] &&
    jq -e --arg a "$ART" --arg r "$RUN" '.artifact_id == $a and .run_id == $r' out >/dev/null || bad "the result was not deleted: $(cat out)"
[ "$(curl -s -o out -w '%{http_code}' -H "$H" $API/artifacts/$ART)" = 404 ] &&
    [ "$(curl -s -o /dev/null -w '%{http_code}' -H "$H" $API/artifacts/$ART/content)" = 404 ] || bad "the file is still there"
[ "$(curl -s -H "$H" $API/runs/$RUN | jq -r .run_id)" = "$RUN" ] &&
    verso runs view "$RUN" --json | jq -e --arg a "$ART" '[.artifacts[].artifact_id] | index($a) == null' >/dev/null ||
    bad "the run went with its result"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/artifacts/$ART)" = 404 ] || bad "deleting twice"
ok "deleting a result: the local administrator alone, the run stays without it"

POLICY=$(curl -fs -H "Authorization: Bearer $ADMIN" $API/admin/history | jq -c '.policy')
[ "$(jq -r '.task_days' <<<"$POLICY")" = 0 ] || bad "the history defaults to no tasks: $POLICY"
[ "$(curl -s -o out -w '%{http_code}' -H "$H" $API/admin/history)" = 403 ] || bad "a client read the history"
curl -fs -X PATCH -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
    -d '{"requests": false, "perf": true, "switches": false, "journal_days": 0, "task_days": 0}' \
    $API/admin/history >out
jq -e '.policy | .requests == false and .perf == true and .switches == false and .journal_days == 0 and .task_days == 0' out >/dev/null ||
    bad "the history policy: $(cat out)"
[ "$(curl -fs -H "Authorization: Bearer $ADMIN" $API/admin/history | jq -c '.policy | {requests, perf, switches, journal_days, task_days}')" = \
    '{"requests":false,"perf":true,"switches":false,"journal_days":0,"task_days":0}' ] || bad "the history policy did not persist"
curl -fs -X PATCH -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d "$POLICY" $API/admin/history >/dev/null ||
    bad "the history policy was not put back"
ok "the history policy: read and set by the administrator alone, task_days 0 by default, kept across requests"

# The search: the title of the tool in the language of the client and the id of the run, both words in one run.
TOOL=$(curl -fs -H "$H" $API/runs/$RUN | jq -r .tool_id)
TITLE=$(curl -fs -H "$H" -H 'Accept-Language: ru' $API/tools | jq -r --arg t "$TOOL" '.tools[] | select(.tool_id == $t).title')
searched() { curl -fsG -H "$H" -H 'Accept-Language: ru' --data-urlencode "q=$1" "$API/runs?limit=5" | jq -c '[.runs[].run_id]'; }
[ -n "$TITLE" ] && [ "$(searched "$TITLE $RUN")" = "[\"$RUN\"]" ] && [ "$(searched "$RUN nosuchword")" = '[]' ] ||
    bad "the search of the runs: $(searched "$TITLE $RUN") $(searched "$RUN nosuchword")"
ok "the runs are searched by the title of the tool and the id"

# What the journals already hold: only the ones named are emptied, by the administrator alone.
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "$H" -H 'Content-Type: application/json' -d '{"journals": ["perf"]}' $API/admin/history/clear)" = 403 ] &&
    jq -e '.code == "permission_denied"' out >/dev/null || bad "a client cleared a journal"
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"journals": ["nope"]}' $API/admin/history/clear)" = 422 ] &&
    jq -e '.code == "invalid_input"' out >/dev/null || bad "an unknown journal was not refused"
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"journals": []}' $API/admin/history/clear)" = 422 ] ||
    bad "an empty list was not refused"
# The first reading comes right after a start, the next one in a minute: cleared before it, the journal would get it back.
for _ in $(seq 50); do curl -fs -H "$H" $API/perf | jq -e '.samples != []' >/dev/null && break; sleep 0.1; done
curl -fs -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"journals": ["perf"]}' \
    $API/admin/history/clear >out
jq -e '(.deleted.perf | type) == "number" and (.deleted | keys) == ["perf"]' out >/dev/null ||
    bad "clearing a journal: $(cat out)"
curl -fs -H "$H" $API/perf | jq -e '.samples == []' >/dev/null || bad "the cleared journal still holds rows"
ok "clearing the journals: the administrator alone, only the ones named, and they stay empty"

[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "$H" $API/runs/$RUN)" = 403 ] || bad "a client deleted a run"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/runs/$RUN)" = 204 ] ||
    bad "the finished run was not deleted: $(cat out)"
[ "$(curl -s -o out -w '%{http_code}' -H "$H" $API/runs/$RUN)" = 404 ] &&
    [ "$(curl -s -H "$H" "$API/runs?limit=200" | jq --arg r "$RUN" '[.runs[].run_id] | index($r) == null')" = true ] ||
    bad "the deleted run is still listed"
ok "a finished run is deleted by the administrator alone and leaves the list"

# One result can be hidden from the gallery alone, and a finished run goes with all its files.
[ "$(curl -fs -H "Authorization: Bearer $ADMIN" $API/admin/history | jq -r '.policy.file_days')" = 0 ] ||
    bad "the gallery is kept forever by default"
curl -fs -X PATCH -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
    -d '{"requests": true, "perf": true, "switches": true, "journal_days": 30, "task_days": 0, "file_days": 3}' \
    $API/admin/history | jq -e '.policy.file_days == 3' >/dev/null || bad "file_days was not set"
[ "$(curl -fs -H "Authorization: Bearer $ADMIN" $API/admin/history | jq -r '.policy.file_days')" = 3 ] ||
    bad "file_days did not persist"
curl -fs -X PATCH -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d "$POLICY" $API/admin/history \
    | jq -e '.policy.file_days == 0' >/dev/null || bad "file_days was not put back"
ok "the policy: file_days defaults to 0, is set and read back like the rest"

GR=$(echo "$INPUT" | verso runs create $TOOL --input -)
verso runs wait "$GR" --timeout 1m --json >hide.json
HART=$(jq -r '.artifacts[0].artifact_id' hide.json)
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "$H" $API/admin/gallery/$HART)" = 403 ] &&
    jq -e '.code == "permission_denied"' out >/dev/null || bad "a client hid a result"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/admin/gallery/art_nope)" = 404 ] ||
    bad "hiding a missing result is not 404"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/admin/gallery/$HART)" = 204 ] ||
    bad "the result was not hidden: $(cat out)"
curl -fs -H "Authorization: Bearer $ADMIN" $API/admin/gallery |
    jq -e --arg a "$HART" '[.runs[].artifacts[].artifact_id] | index($a) == null' >/dev/null ||
    bad "the hidden result is still in the gallery"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$H" $API/artifacts/$HART/content)" = 200 ] &&
    verso runs view "$GR" --json | jq -e --arg a "$HART" '[.artifacts[].artifact_id] | index($a) != null' >/dev/null ||
    bad "hiding touched the run or its file"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/artifacts/$HART)" = 200 ] ||
    bad "a hidden result was not deleted for good"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$H" $API/artifacts/$HART/content)" = 404 ] || bad "the deleted file is still there"
ok "hiding a result: the administrator alone and only in the gallery, the file stays until it is deleted"

# The administrator's file manager: pages, search, categories, the hidden list, restoring, storage
# and the cleanup preview — counted, never removed.
GR=$(echo "$INPUT" | verso runs create $TOOL --input -)
verso runs wait "$GR" --timeout 1m >/dev/null
FART=$(verso runs view "$GR" --json | jq -r '.artifacts[0].artifact_id')
NAME=$(verso runs view "$GR" --json | jq -r '.artifacts[0].name')
[ "$(curl -s -o out -w '%{http_code}' -H "$H" $API/admin/files)" = 403 ] || bad "a client listed the files"
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "$H" $API/admin/files/$FART/restore)" = 403 ] || bad "a client restored a file"
[ "$(curl -s -o out -w '%{http_code}' -H "$H" $API/admin/storage)" = 403 ] || bad "a client read the storage"
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "$H" -H 'Content-Type: application/json' -d '{}' $API/admin/storage/preview)" = 403 ] ||
    bad "a client previewed the cleanup"
curl -fs -H "Authorization: Bearer $ADMIN" "$API/admin/files?limit=1" >out
jq -e '(.files | length) == 1 and .total >= 1 and .total_size >= .files[0].size and .counts.visible == .total' out >/dev/null ||
    bad "the files page: $(cat out)"
curl -fs -H "Authorization: Bearer $ADMIN" --data-urlencode "q=${NAME^^}" -G "$API/admin/files" |
    jq -e --arg a "$FART" '[.files[].artifact_id] | index($a) != null' >/dev/null || bad "the search missed, whatever the case"
[ "$(curl -s -o out -w '%{http_code}' -H "Authorization: Bearer $ADMIN" --data-urlencode 'type=pictures' -G $API/admin/files)" = 422 ] &&
    jq -e '.code == "invalid_input"' out >/dev/null || bad "an unknown category was not refused"
curl -fs -H "Authorization: Bearer $ADMIN" "$API/admin/files?type=audio&limit=200" |
    jq -e --arg a "$FART" '[.files[].artifact_id] | index($a) != null' >/dev/null || bad "the category filter missed the audio"
curl -fs -X DELETE -H "Authorization: Bearer $ADMIN" $API/admin/gallery/$FART >/dev/null
curl -fs -H "Authorization: Bearer $ADMIN" "$API/admin/files?limit=200" |
    jq -e --arg a "$FART" '[.files[].artifact_id] | index($a) == null' >/dev/null || bad "the hidden file is still listed"
curl -fs -H "Authorization: Bearer $ADMIN" "$API/admin/files?hidden=true&limit=200" |
    jq -e --arg a "$FART" '[.files[].artifact_id] | index($a) != null' >/dev/null || bad "the hidden file is not in the hidden list"
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "Authorization: Bearer $ADMIN" $API/admin/files/art_nope/restore)" = 404 ] ||
    bad "restoring a missing file"
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "Authorization: Bearer $ADMIN" $API/admin/files/$FART/restore)" = 204 ] ||
    bad "the file was not restored: $(cat out)"
curl -fs -H "Authorization: Bearer $ADMIN" "$API/admin/files?limit=200" |
    jq -e --arg a "$FART" '[.files[].artifact_id] | index($a) != null' >/dev/null || bad "the restored file is not back"
curl -fs -H "Authorization: Bearer $ADMIN" $API/admin/storage >out
jq -e '.files >= 1 and .bytes >= 0 and (.categories | length == 6) and .purge.files == 0 and .purge.blocked == false' out >/dev/null ||
    bad "the storage summary: $(cat out)"
curl -fs -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"file_days": 36500}' \
    $API/admin/storage/preview >out
# nothing finished 100 years ago, so the count is honestly zero; the shape and the echo are what the test is for
jq -e '.file_days == 36500 and .files == 0 and .bytes == 0 and .blocked == false' out >/dev/null ||
    bad "the preview: $(cat out)"
[ "$(curl -fs -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{}' $API/admin/storage/preview | jq -r '.file_days')" = 0 ] ||
    bad "the preview without a horizon did not count under the stored policy"
[ "$(curl -fs -H "Authorization: Bearer $ADMIN" $API/admin/history | jq -r '.policy.file_days')" = 0 ] ||
    bad "the preview changed the policy"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$H" $API/artifacts/$FART/content)" = 200 ] || bad "the preview removed a file"
[ "$(curl -s -o out -w '%{http_code}' -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"file_days": 36501}' $API/admin/storage/preview)" = 422 ] ||
    bad "a nonsense horizon was counted"
ok "the file manager: pages, search and categories, hidden and restored, storage and preview — the administrator alone, nothing removed by counting"

GR=$(echo "$INPUT" | verso runs create $TOOL --input -)
GR2=$(echo "$INPUT" | verso runs create $TOOL --input -)
verso runs wait "$GR" --timeout 1m >/dev/null; verso runs wait "$GR2" --timeout 1m >/dev/null
snap() { find data -type f -not -path 'data/db*' | sort; }
snap >files.before
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "$H" $API/admin/runs/$GR2/with-files)" = 403 ] &&
    jq -e '.code == "permission_denied"' out >/dev/null || bad "a client removed a run with its files"
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/admin/runs/run_nope/with-files)" = 404 ] ||
    bad "a missing run is not 404"
LONG2=$(echo '{"key": "never"}' | verso runs create test/long --input -)
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/admin/runs/$LONG2/with-files)" = 409 ] &&
    jq -e '.code == "run_active"' out >/dev/null || bad "a run that is going was removed"
verso runs cancel "$LONG2" >/dev/null; code 1 verso runs wait "$LONG2" --timeout 10s
[ "$(curl -s -o out -w '%{http_code}' -X DELETE -H "Authorization: Bearer $ADMIN" $API/admin/runs/$GR2/with-files)" = 204 ] ||
    bad "the run with its files was not removed: $(cat out)"
[ "$(curl -s -o out -w '%{http_code}' -H "$H" $API/runs/$GR2)" = 404 ] || bad "the run is still there"
snap >files.after
comm -23 files.before files.after | grep -q . || bad "the files of the run are still on the disk"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$H" $API/runs/$GR)" = 200 ] &&
    verso runs view "$GR" --json | jq -e '.artifacts | length > 0' >/dev/null || bad "another run lost its result"
ok "a finished run with its files is removed by the administrator alone, the files with it"

read -r D DT < <(curl -fs -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"name": "before"}' \
    $API/admin/devices | jq -r '.device_id + " " + .token')
[ "$(curl -s -o out -w '%{http_code}' -X PATCH -H "Authorization: Bearer $DT" -H 'Content-Type: application/json' -d '{"name": "after"}' $API/admin/devices/$D/name)" = 403 ] &&
    jq -e '.code == "permission_denied" and .required == "devices.manage"' out >/dev/null || bad "a client renamed a device"
[ "$(curl -s -o out -w '%{http_code}' -X PATCH -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"name": "after"}' $API/admin/devices/dev_nope/name)" = 404 ] ||
    bad "renaming a missing device"
[ "$(curl -s -o out -w '%{http_code}' -X PATCH -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"name": "after"}' $API/admin/devices/$D/name)" = 200 ] &&
    jq -e --arg d "$D" '.device_id == $d and .name == "after" and (.permissions | type == "array")' out >/dev/null || bad "rename: $(cat out)"
[ "$(curl -s -H "Authorization: Bearer $DT" $API/me | jq -r '.device.name')" = after ] || bad "the rename broke the token"
ok "a device is renamed by the administrator alone and keeps its token, permissions and new name"
stop TERM
