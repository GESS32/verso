#!/bin/bash
# Check the mock itself: the real CLI works with it, scenarios and injected faults behave as documented.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE; T=$(mktemp -d); trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
M=http://127.0.0.1:8794; export VERSO_CONFIG="$T/c.json"
bad() { echo "FAIL: mock: $1"; cat "$T/log"; exit 1; }
ok() { echo "ok  mock: $1"; }
ctl() { curl -fsS -X "$1" "$M/_mock/$2" ${3:+-H 'Content-Type: application/json' -d "$3"}; }
code() { local want=$1 got=0; shift; "$@" >"$T/out" 2>"$T/err" || got=$?; [ $got = "$want" ] || { cat "$T/out" "$T/err"; bad "exit code $got instead of $want: $*"; }; }
total() { verso runs list --limit 200 --json | jq '.runs | length'; }
TMPDIR="$T" verso-mock --listen 127.0.0.1:8794 --run-seconds 0.3 --quiet 2>"$T/log" & PID=$!
for _ in $(seq 50); do curl -fs $M/health >/dev/null && break; sleep 0.1; done
echo mock-token >"$T/token"; echo mock-admin-token >"$T/admin"; echo video >"$T/clip.mp4"; cp "$T/clip.mp4" "$T/broken.mp4"
verso profile add m --url $M --token-file "$T/token" --admin-token-file "$T/admin" >/dev/null; verso profile use m >/dev/null

[ "$(verso runs list --json | jq -r '[.runs[].status] | unique | join(" ")')" = "cancelled failed succeeded" ] || bad "default history"
verso batches view bat_demo_partial --json | jq -e '.status == "finished" and .progress.failed == 1 and .progress.succeeded == 2' >/dev/null || bad "partly failed batch"
R=$(verso runs create verso/extract-audio --file video="$T/clip.mp4"); code 0 verso runs wait "$R" --timeout 10s
A=$(verso runs view "$R" --json | jq -r '.artifacts[0].artifact_id'); code 0 verso artifacts download "$A" --output "$T/a.wav"
[ "$(head -c 4 "$T/a.wav")" = RIFF ] || bad "the result is not WAV"
R=$(verso runs create verso/extract-audio --file video="$T/broken.mp4"); code 1 verso runs wait "$R" --timeout 10s
R=$(verso runs create mock/slow); code 0 verso runs cancel "$R"; code 1 verso runs wait "$R" --timeout 10s
ok "CLI: run, download, failure, cancel, ready-made history"

N=$(total); ctl POST faults '{"route": "POST /api/v1/runs", "drop": "after"}' >/dev/null
post() { curl -s -o "$T/reply" -w '%{http_code}' -X POST $M/api/v1/runs -H 'Authorization: Bearer mock-token' -H 'Content-Type: application/json' \
    -H 'Idempotency-Key: k1' -d '{"tool_id": "mock/slow", "input": {}}' || true; }
[ "$(post)" = 000 ] || bad "the response was not lost"; [ "$(post)" = 200 ] || bad "retry with the same key"
[ "$(total)" = $((N + 1)) ] || bad "the retry created a second run"
[ "$(ctl GET requests | jq '[.requests[] | select(.idempotency_key == "k1")] | length')" = 2 ] || bad "request log"
ctl POST faults '{"route": "GET /api/v1/status", "status": 503, "code": "unavailable", "times": 2}' >/dev/null
st() { curl -s -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer mock-token' $M/api/v1/status; }
[ "$(st) $(st) $(st)" = "503 503 200" ] || bad "fault counter"
ctl POST faults '{"route": "GET /api/v1/artifacts/*/content", "truncate": true, "times": 99}' >/dev/null
if verso artifacts download "$A" --output "$T/cut.wav" >/dev/null 2>&1; then bad "the broken download went unnoticed"; fi
[ ! -e "$T/cut.wav" ] || bad "a truncated file remains"; ctl DELETE faults >/dev/null
ok "lost response, 503, broken download, request log"

# A download that breaks twice is resumed and comes out whole.
code 0 verso artifacts download "$A" --output "$T/ref.wav"
ctl POST faults '{"route": "GET /api/v1/artifacts/*/content", "truncate": true, "times": 2}' >/dev/null
code 0 verso artifacts download "$A" --output "$T/resumed.wav"
cmp "$T/ref.wav" "$T/resumed.wav" || bad "the resumed download is not the whole file"
ctl DELETE faults >/dev/null
ok "a broken download is resumed"

ctl POST faults '{"route": "GET /api/v1/runs/*", "status": 503, "code": "unavailable", "times": 3}' >/dev/null
code 0 verso runs wait run_demo_audio --timeout 20s; grep -q "asking again" "$T/err" && grep -q "answers again" "$T/err" || bad "wait: 503"
ctl DELETE faults >/dev/null
code 0 verso runs wait run_demo_audio --timeout 0
S=$(verso runs create mock/slow); code 124 verso runs wait "$S" --timeout 0; verso runs cancel "$S" >/dev/null
code 2 verso runs view run_nope
code 2 verso --json runs view run_nope; tail -1 "$T/err" | jq -e '.error == {"exit_code": 2, "code": "not_found", "message": .error.message}' >/dev/null ||
    bad "a JSON error"
ok "wait: rides out a 503, --timeout 0 checks once; codes: 2 for an unknown ID, a JSON error with --json"

ctl PATCH batches/bat_demo_partial '{"status": "hibernating"}' >/dev/null
got=0; verso batches wait bat_demo_partial --timeout 2s >"$T/out" 2>&1 || got=$?
[ $got != 0 ] || bad "an unknown batch state was taken for success"; grep -q 'timed out' "$T/out" || bad "unknown state: $(cat "$T/out")"
ctl POST reset '{"scenario": "busy"}' >/dev/null
P='[.runs[] | [.status, .progress.value // .progress, .wait_reason]]'
one=$(verso runs list --json | jq -c "$P"); sleep 1; [ "$one" = "$(verso runs list --json | jq -c "$P")" ] || bad "busy is not frozen"
jq -e 'any(.[]; .[0] == "running") and any(.[]; .[0] == "queued")' <<<"$one" >/dev/null || bad "busy: $one"
ctl POST reset '{"scenario": "empty"}' >/dev/null; [ "$(total)" = 0 ] || bad "empty is not empty"
ok "unknown state, busy, empty"

verso station status --json >"$T/st"; jq -e '.controllable and (.engines | length) == 3 and .busy == null' "$T/st" >/dev/null ||
    bad "station: $(cat "$T/st")"
code 3 verso station start images; code 0 verso station start images --preset series --yes --json
jq -e '[.engines[] | select(.state == "running") | "\(.engine_id) \(.preset)"] == ["images series"]' "$T/out" >/dev/null ||
    bad "station start: $(cat "$T/out")"
ctl POST reset '{"scenario": "busy"}' >/dev/null; code 3 verso station action free --yes; grep -q station_busy "$T/err" ||
    bad "a busy station"
ok "station: engines on one GPU, confirmation, a busy station"
as() { curl -s -H "Authorization: Bearer $1" "$M/api/v1/$2" "${@:3}"; }
# The load of the machine: the simulated engine and strangers beside it, under the stats right.
as mock-token load | jq -e '(.processes | length) >= 2 and (.processes | any(.engine_id != null)) and
    (.processes | any(.engine_id == null))' >/dev/null || bad "load: $(cat "$T/out")"
as mock-token me | jq -e '.device == null and .permissions == ["tools.run:*", "runs.all", "chat", "stats"]' >/dev/null || bad "me"
KIOSK=$(as mock-admin-token admin/devices -X POST -d '{"name": "kiosk", "permissions": ["tools.run:mock/*"]}' | jq -r .token)
as "$KIOSK" tools | jq -e '[.tools[].tool_id | startswith("mock/")] | all' >/dev/null || bad "narrow catalog"
[ "$(as "$KIOSK" stats -o /dev/null -w '%{http_code}')" = 403 ] || bad "stats without the permission"
ctl POST reset '{"scenario": "empty"}' >/dev/null; [ "$(as "$KIOSK" me -o /dev/null -w '%{http_code}')" = 401 ] || bad "reset devices"
ok "device permissions: me, a narrow catalog, 403; reset removes devices"

# The private networks: one switch, off by default, and the addresses follow the state of the network.
as mock-token me | jq -e '.networks == []' >/dev/null || bad "a network while it is off"
code 0 verso station network
grep -q "tailscale  Tailscale: off, connected" "$T/out" || bad "not listed as off: $(cat "$T/out")"
code 0 verso station network tailscale on
grep -q "address https://100.101.102.103:8443" "$T/out" && grep -q ": on, connected" "$T/out" ||
    bad "the address is not printed: $(cat "$T/out")"
as mock-token me | jq -e '(.networks | length) == 1
    and (.addresses | index("https://100.101.102.103:8443") != null)' >/dev/null || bad "a device learns no address"
# The shared config keeps the network with its addresses and its hint. The mock's profile has no key, so the https
# address does not reach more_urls; only what is saved of the network is checked here.
HINT=$(as mock-token me | jq -r '.networks[0].hint // empty')
[ -n "$HINT" ] || bad "the mock gives no hint of the network"
verso profile refresh >/dev/null
jq -e '.profiles.m.networks[0] | .addresses == ["https://station.example.ts.net:8443", "https://100.101.102.103:8443"]
    and (.hint | type) == "string"' "$VERSO_CONFIG" >/dev/null ||
    bad "the network is not saved in the profile: $(cat "$VERSO_CONFIG")"
[ "$(jq -r '.profiles.m.networks[0].hint' "$VERSO_CONFIG")" = "$HINT" ] || bad "the hint is not the station's own"
ctl PATCH networks/tailscale '{"state": "down"}' >/dev/null
for _ in $(seq 50); do
    as mock-token me | jq -e '.networks | length == 1 and .[0].addresses == []' >/dev/null && break
    sleep 0.1
done
as mock-token me | jq -e '.networks | length == 1 and .[0].addresses == []' >/dev/null ||
    bad "the entry kept its address while the network is down"
code 0 verso station network tailscale
grep -q "on, not connected" "$T/out" && grep -q "Tailscale is turned off" "$T/out" || bad "no word on it: $(cat "$T/out")"
code 0 verso station network tailscale off
as mock-token me | jq -e '.networks == []' >/dev/null || bad "the entry stays after it is off"
verso profile refresh >/dev/null
jq -e '(.profiles.m.networks // []) == []' "$VERSO_CONFIG" >/dev/null ||
    bad "the profile keeps the network after it is off: $(cat "$VERSO_CONFIG")"
code 2 verso station network nope
code 2 verso station network nope on
ok "private networks: off by default, the address follows the network, unknown ID exits 2"
chat() { curl -s -H "Authorization: Bearer $1" "$M/v1/$2" "${@:3}"; }
chat mock-token models | jq -e '.data[0].id == "mock-vision"' >/dev/null || bad "chat models"
chat mock-token chat/completions -H 'Content-Type: application/json' -d '{"model": "mock-text", "stream": true, "messages": []}' >"$T/chat"
grep -q '"finish_reason":"stop"' "$T/chat" && grep -q 'data: \[DONE\]' "$T/chat" || bad "chat stream: $(cat "$T/chat")"
[ "$(chat nope models -o /dev/null -w '%{http_code}')" = 401 ] || bad "chat without a token"
{ printf '{"model": "mock-vision", "messages": [{"role": "user", "content": "'; head -c 3000000 /dev/zero | tr '\0' a; printf '"}]}'; } >"$T/big"
[ "$(chat mock-token chat/completions -o /dev/null -w '%{http_code}' -H 'Content-Type: application/json' --data-binary "@$T/big")" = 200 ] ||
    bad "a request of 3 MB, as with a picture"
for f in messages:message_stop responses:response.completed; do
    chat mock-token "${f%%:*}" -H 'Content-Type: application/json' -d '{"model": "mock-text", "stream": true}' >"$T/chat"
    grep -q "^event: ${f#*:}$" "$T/chat" || bad "${f%%:*} stream: $(cat "$T/chat")"
    chat mock-token "${f%%:*}" -H 'Content-Type: application/json' -d '{"model": "mock-text"}' | jq -e '.usage.output_tokens == 34' >/dev/null ||
        bad "a plain answer of ${f%%:*}"
done
ok "chat on /v1 through the server's proxy: completions, messages, responses"

# The tool loop runs in the mock too: the groups come in X-Verso-Tools, the events go as their own chunks.
evs() { grep '^data: {' "$1" | sed 's/^data: //'; }
kinds() { evs "$1" | jq -rs '[.[] | select(.verso.event) | .verso.event] | join(" ")'; }
text() { evs "$1" | jq -rs '[.[] | .choices[0].delta.content // empty] | join("")'; }
call() { evs "$1" | jq -rs '[.[] | select(.verso.event == "tool_call") | .verso.name] | join(" ")'; }
failed() { evs "$1" | jq -rs '[.[] | select(.verso.event == "tool_result") | .verso.failed == false] | all'; }
ask() { chat mock-token chat/completions -H 'Content-Type: application/json' -H "X-Verso-Tools: $1" \
    -d "{\"model\": \"mock-text\", \"stream\": $2, \"messages\": [{\"role\": \"user\", \"content\": \"$3\"}]}"; }

# The groups: `station` is on by default, `web` waits for its own header, plus instructions for the model.
L=$(as mock-token llm)
grp() { jq -c --arg g "$1" '.groups[] | select((.id // .name) == $g)' <<<"$L"; }
tnames() { jq -r '[.tools[] | if type == "object" then (.name // .tool_id // .id) else . end] | sort | join(" ")'; }
S=$(grp station); W=$(grp web)
for t in station_status my_runs; do grep -qw -- "$t" <<<"$(tnames <<<"$S")" || bad "llm: the station group misses $t: $S"; done
[ "$(tnames <<<"$W")" = "web_read web_search" ] || bad "llm: the web group: $W"
I=$(grp images)
[ "$(tnames <<<"$I")" = "draw_picture" ] || bad "llm: the images group: $I"
[ "$(jq -r '.default' <<<"$I")" = "true" ] || bad "llm: images is not on by default"
[ "$(jq -r '.default' <<<"$S")" = "true" ] || bad "llm: station is not on by default"
[ "$(jq -r '.default' <<<"$W")" = "false" ] || bad "llm: web is on by default"
[ -n "$(jq -r '.instructions // empty' <<<"$L")" ] || bad "llm: no instructions"
ok "llm: station by default, web off, instructions"

# The default groups: the model calls the tool itself — the call, the result, the answer, then [DONE].
ask default true "what is on the station?" >"$T/ev"
[ "$(kinds $T/ev)" = "tool_call tool_result summary" ] || bad "loop: events: $(kinds $T/ev)"
[ "$(call $T/ev)" = "station_status" ] || bad "loop: the call: $(call $T/ev)"
[ "$(failed $T/ev)" = "true" ] || bad "loop: the tool failed"
grep -q "The mock model used station_status" <<<"$(text $T/ev)" || bad "loop: the answer: $(text $T/ev)"
[ "$(grep '^data: ' $T/ev | tail -1)" = 'data: [DONE]' ] || bad "loop: no [DONE]"
ok "the loop: station_status through the proxy"

# A heavy tool on another engine: while the chat holds the GPU the run waits for consent, so the answer ends with
# consent_needed; allowing it switches the engine to images, and after the run chat comes back on.
chat mock-admin-token chat/completions -H 'Content-Type: application/json' -H 'X-Verso-Tools: default' \
    -d '{"model": "mock-text", "stream": true, "messages": [{"role": "user", "content": "use draw_picture"}]}' >"$T/ev"
consent() { evs "$T/ev" | jq -cs '[.[] | select(.verso.event == "consent_needed")][0]'; }
[ "$(consent)" != null ] || bad "consent: events: $(kinds $T/ev)"
consent | jq -e '(.verso.runs | length) == 1 and .verso.chat_unavailable == true' >/dev/null || bad "consent: $(consent)"
RUN=$(consent | jq -r '.verso.runs[0].run_id')
ALLOW=$(as mock-admin-token runs/"$RUN"/allow-engine-switch -X POST -d '{}')
jq -e '.allow_engine_switch == true' <<<"$ALLOW" >/dev/null || bad "consent: allow-engine-switch: $ALLOW"
code 0 verso runs wait "$RUN" --timeout 30s
BACK=""
for _ in $(seq 60); do
    BACK=$(as mock-token station | jq -r '[.engines[] | select(.state == "running") | "\(.engine_id) \(.preset)"] | join(" ")')
    if [ "$BACK" = "chat fast" ]; then break; fi
    sleep 0.5
done
[ "$BACK" = "chat fast" ] || bad "consent: chat did not come back: $BACK"
ok "consent: draw_picture waits, the run goes to images, chat returns on fast"
ctl POST reset '{"scenario": "empty"}' >/dev/null || bad "consent: reset after consent"

# A pipeline by a description: the draft comes as an event, nothing runs until the client starts it; the chat stops
# for the picture and comes back when the whole pipeline is over.
ask default true "make me a pipeline" >"$T/ev"
[ "$(kinds $T/ev)" = "tool_call tool_result pipeline_draft summary" ] || bad "draft: events: $(kinds $T/ev)"
DRAFT=$(evs "$T/ev" | jq -cs '[.[] | select(.verso.event == "pipeline_draft")][0].verso')
jq -e '.name == "Picture and form" and (.steps | length) == 2 and .chat_unavailable and .engines == ["images"]
    and .input_schema.required == ["topic"] and (.tools | map(.tool_id) | sort) == ["mock/all-fields", "mock/draw"]' \
    <<<"$DRAFT" >/dev/null || bad "draft: $DRAFT"
P=$(jq '{name, steps, input: {topic: "a fox", seed: null}, allow_engine_switch: true, return_chat: true}' <<<"$DRAFT" |
    as mock-admin-token pipelines -X POST -d @- | jq -r .pipeline_id)
code 0 verso pipelines wait "$P" --timeout 60s
BACK=""
for _ in $(seq 60); do
    BACK=$(as mock-token station | jq -r '[.engines[] | select(.state == "running") | "\(.engine_id) \(.preset)"] | join(" ")')
    if [ "$BACK" = "chat fast" ]; then break; fi
    sleep 0.5
done
[ "$BACK" = "chat fast" ] || bad "draft: chat did not come back: $BACK"
ok "a pipeline by a description: the draft, its start by the client, the chat comes back after it"
ctl POST reset '{"scenario": "empty"}' >/dev/null || bad "draft: reset"

# The web group comes on with its own header, and stays off without it.
ask web true "search verso" >"$T/ev"
[ "$(kinds $T/ev)" = "tool_call tool_result summary" ] || bad "web: events: $(kinds $T/ev)"
[ "$(call $T/ev)" = "web_search" ] || bad "web: the call: $(call $T/ev)"
[ "$(failed $T/ev)" = "true" ] || bad "web: the tool failed"
grep -q "The mock model used web_search" <<<"$(text $T/ev)" || bad "web: the answer"
ok "the loop: X-Verso-Tools: web turns the web group on"
ask default true "search verso" >"$T/ev"
[ "$(evs $T/ev | jq -s 'any(.[]; .verso.event == "tool_call")')" = "false" ] || bad "web: on without the header"
grep -q "Hello! This is the mock" <<<"$(text $T/ev)" || bad "web: the plain answer"
ok "the loop: web stays off by default"

# A plain answer carries the same events in .verso.events.
ask default false "show my runs" >"$T/plain"
jq -e '.choices[0].message.content | startswith("The mock model used my_runs")' "$T/plain" >/dev/null ||
    bad "plain: $(cat "$T/plain")"
[ "$(jq -r '[.verso.events[]?.verso.event] | join(" ")' "$T/plain")" = "tool_call tool_result summary" ] ||
    bad "plain: events"
ok "a plain answer keeps the events"

# Without the header the client's own tools pass through the plain proxy.
chat mock-token chat/completions -H 'Content-Type: application/json' -d '{"model": "mock-text", "stream": false,
    "tools": [{"type": "function", "function": {"name": "web_search", "parameters": {"type": "object",
    "properties": {"query": {"type": "string"}}, "required": ["query"]}}}],
    "messages": [{"role": "user", "content": "search verso"}]}' >"$T/own"
jq -e '.choices[0].finish_reason == "tool_calls" and
    .choices[0].message.tool_calls[0].function.name == "web_search"' "$T/own" >/dev/null || bad "own tools: $(cat "$T/own")"
jq -e '.choices[0].message.tool_calls[0].function.arguments | contains("search verso")' "$T/own" >/dev/null ||
    bad "own tools: the arguments"
ok "own tools: the proxy carries them as they are"

# With the engine's tools off the loop says so and leaves the plain answer alone.
TMPDIR="$T" verso-mock --listen 127.0.0.1:8795 --quiet --chat-tools off 2>>"$T/log" & NOFF=$!
for _ in $(seq 50); do curl -fs http://127.0.0.1:8795/health >/dev/null && break; sleep 0.1; done
curl -s -H 'Authorization: Bearer mock-token' -H 'Content-Type: application/json' -H 'X-Verso-Tools: default' \
    -d '{"model": "mock-text", "stream": true, "messages": [{"role": "user", "content": "what is on the station?"}]}' \
    http://127.0.0.1:8795/v1/chat/completions >"$T/ev"
[ "$(kinds $T/ev)" = "tools_unavailable" ] || bad "chat-tools off: events: $(kinds $T/ev)"
grep -q "Hello! This is the mock" <<<"$(text $T/ev)" || bad "chat-tools off: the answer"
[ "$(grep '^data: ' $T/ev | tail -1)" = 'data: [DONE]' ] || bad "chat-tools off: no [DONE]"
kill $NOFF; wait $NOFF || true
ok "--chat-tools off: tools_unavailable and the plain answer"

kill $PID; wait $PID || true; [ -z "$(find "$T" -mindepth 1 -maxdepth 1 -type d)" ] || bad "the temporary directory remains"
ok "stopping removes temporary files"
