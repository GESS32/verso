#!/bin/bash
# The queue and the GPU: a run starts the engine it needs, asks before it stops another, and the chat comes back.
# Part of dev/check.sh; alone: apps/station/dev/run.sh dev/check.sh queue
. "$(dirname "$0")/station-common.sh"

start --chat-url http://127.0.0.1:9
verso profile add l --url http://127.0.0.1:8796 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use l >/dev/null
stop

# The queue starts the engine a tool needs through the driver; stopping another engine takes the run's consent
for t in draw:img say:llm ghost:nope plain:; do
    name=${t%%:*} engine=${t#*:}; mkdir "$name"
    # The tool fails unless its engine runs, so a run that went ahead of its engine is noticed.
    cat >"$name/verso.json" <<JSON
{"schema_version": 1, "id": "test/$name", "version": "1.0.0", "title": "T", "summary": "s",
 ${engine:+\"engine\": \"$engine\",}
 "executor": {"type": "process", "command": "sh",
              "args": ["-c", "test -z \"\$1\" || test -e \"\$1\"; echo \$1 >\"\$0/out.txt\"", "{output}", "${engine:+$G/$engine}"]}}
JSON
done
# A tool may name the kind of engine instead of the station's id: test/talk needs "chat", which here is llm.
mkdir talk; jq '.id = "test/talk" | .engine = "chat"' say/verso.json >talk/verso.json
start --station-driver /src/target/debug/verso-station-driver --tool-isolation off
for t in draw say ghost plain talk; do verso tools install $t >/dev/null; verso tools activate test/$t --version 1.0.0 >/dev/null; done
verso tools view test/draw --json | jq -e '.engine == "img"' >/dev/null || bad "the tool does not say which engine it needs"
verso tools view test/plain --json | jq -e '.engine == null' >/dev/null || bad "a tool with no engine says one"
verso tools view test/draw >out
grep -q "^engine: img (a run may wait for it to start or for consent to stop other work: --allow-engine-switch)" out ||
    bad "tools view does not show the engine: $(cat out)"
ok "the catalog says which engine a tool needs, and nothing for a tool that needs none"
run() { local tool=$1; shift; api admin-token runs -X POST -d "{\"tool_id\": \"test/$tool\", \"input\": {}$*}" | jq -r .run_id; }
view() { verso runs view "$1" --json >out; jq -r "$2" out; }
until_is() { for _ in $(seq 150); do [ "$(view "$1" "$2")" = "$3" ] && return; sleep 0.2; done; bad "$1: $2 is not $3"; }
DRAW=$(run draw); until_is "$DRAW" .status succeeded
[ -e g/img ] || bad "queue: the engine was not started"
SAY=$(run say); until_is "$SAY" '.status + " " + .wait_reason' "queued engine_switch_needed"
PLAIN=$(run plain); until_is "$PLAIN" .status succeeded
GHOST=$(run ghost); until_is "$GHOST" .wait_reason engine_unavailable
verso runs cancel "$GHOST" >/dev/null
ok "queue: a free GPU is taken without asking; another engine is not stopped without consent, other runs go ahead"
code 3 verso runs wait "$SAY" --timeout 30s --json
jq -e '.status == "queued"' out >/dev/null && grep -q "queued (engine_switch_needed)" err &&
    tail -1 err | jq -e '.error.exit_code == 3 and .error.code == "engine_switch_needed"' >/dev/null &&
    grep -q "waits for your consent" err || bad "queue: wait does not stop at a run that waits for consent"
ok "queue: wait shows why a run waits and stops with code 3 when only the user can let it go"

[ "$(api token runs -o out -w '%{http_code}' -X POST -d '{"tool_id": "test/say", "input": {}, "allow_engine_switch": true}')" = 403 ] &&
    jq -e '.code == "permission_denied"' out >/dev/null || bad "queue: consent without station.control"
SAY2=$(verso runs create test/say --input <(echo '{}') --allow-engine-switch)
until_is "$SAY2" .status succeeded; until_is "$SAY" .status succeeded
[ -e g/llm ] && [ ! -e g/img ] || bad "queue: the engines did not change hands"
ok "queue: a run with consent switches the engine, and the runs that waited for it go too"

DRAW2=$(run draw); SAY3=$(run say)
until_is "$SAY3" .status succeeded; until_is "$DRAW2" .wait_reason engine_switch_needed
B=$(verso batches create); verso batches add "$B" test/draw --input <(echo '{}') >/dev/null
echo "the task queue is running" >g/busy
verso batches start "$B" --allow-engine-switch >/dev/null
until_is "$DRAW2" .wait_reason station_busy
rm g/busy
verso batches wait "$B" --timeout 30s >/dev/null || bad "queue: the batch did not switch the engine"
until_is "$DRAW2" .status succeeded
grep -q "starting engine img for queued runs, may stop other work" log || bad "queue: the log"
TALK=$(verso runs create test/talk --input <(echo '{}') --allow-engine-switch)
until_is "$TALK" .status succeeded; [ -e g/llm ] && [ ! -e g/img ] || bad "queue: the kind chat did not start llm"
DRAW3=$(verso runs create test/draw --input <(echo '{}') --allow-engine-switch); until_is "$DRAW3" .status succeeded
stop
ok "queue: runs of the running engine go first; a batch gives consent; a busy station holds the switch; a tool may name the engine's kind"

# Consent after the start: a queued run, then a pipeline with its later steps.
start --station-driver /src/target/debug/verso-station-driver --tool-isolation off
SAY4=$(run say); until_is "$SAY4" '.status + " " + .wait_reason' "queued engine_switch_needed"
[ "$(api token runs/$SAY4/allow-engine-switch -o out -w '%{http_code}' -X POST)" = 403 ] || bad "queue: late consent without station.control"
code 3 verso runs wait "$SAY4" --timeout 30s; grep -q "verso runs allow-engine-switch $SAY4" err || bad "queue: wait names the consent command"
code 0 verso runs allow-engine-switch "$SAY4" --json; jq -e '.allow_engine_switch' out >/dev/null || bad "queue: late consent"
until_is "$SAY4" .status succeeded
echo '{"steps": [{"id": "d", "tool_id": "test/draw"}, {"id": "s", "tool_id": "test/say", "after": ["d"]}]}' >late.json
LP=$(verso pipelines create late.json)
for _ in $(seq 150); do
    [ "$(verso pipelines view "$LP" --json | jq -r '.nodes[0].run.wait_reason')" = engine_switch_needed ] && break; sleep 0.2
done
code 0 verso pipelines allow-engine-switch "$LP" --json; jq -e '.definition.allow_engine_switch' out >/dev/null || bad "pipeline: late consent"
verso pipelines wait "$LP" --timeout 60s >/dev/null 2>&1 || bad "pipeline: late consent did not let the steps switch engines"
DRAW4=$(verso runs create test/draw --input <(echo '{}') --allow-engine-switch); until_is "$DRAW4" .status succeeded  # img, as before
stop
ok "queue: consent after the start lets a queued run and the later steps of a pipeline switch engines"

# The chat comes back after the heavy run that stopped it: a model's call waits for consent, the run is allowed, and
# the driver starts the chat again with the preset it ran.
start --station-driver /src/target/debug/verso-station-driver --tool-isolation off
rm -f g/busy g/off
# The engines are set up through the driver, never by removing their files: the server keeps a reading of the station
# for `--station-poll`, and a change behind its back leaves it believing an engine still runs.
verso station stop img --yes >/dev/null 2>&1 || true
code 0 verso station start llm --preset small --yes
# The station as the server itself answers with it: llm running with its preset, img stopped, so a run of img waits.
for _ in $(seq 150); do
    verso station status --json >out 2>/dev/null
    [ "$(jq -r '.engines[0].state' out)" = running ] && [ "$(jq -r '.engines[1].state' out)" = stopped ] && break; sleep 0.2
done
jq -e '.engines[0] | .engine_id == "llm" and .state == "running" and .preset == "small"' out >/dev/null ||
    bad "the chat comes back: the station is not set up: $(cat out)"
jq -e '.engines[1] | .engine_id == "img" and .state == "stopped"' out >/dev/null ||
    bad "the chat comes back: img is not stopped: $(cat out)"
[ "$(cat g/llm)" = small ] || bad "the chat comes back: the chat did not start"
mkdir draw-llm
jq '.id = "test/draw-llm" | .llm = {"group": "tests", "name": "draw_test",
    "description": "Draws a test picture.", "default": true}' draw/verso.json >draw-llm/verso.json
verso tools install draw-llm >/dev/null; verso tools activate test/draw-llm --version 1.0.0 >/dev/null
mkdir note
jq '.id = "test/note" | .light = true | .timeout_seconds = 30 | del(.engine)
    | .executor.args = ["-c", "sleep 1; echo note >\"$0/note.txt\"", "{output}"]' draw/verso.json >note/verso.json
verso tools install note >/dev/null; verso tools activate test/note --version 1.0.0 >/dev/null
MCP=http://127.0.0.1:8796/mcp
call() {
    curl -s -H "Authorization: Bearer $(cat data/admin-token)" -H 'Content-Type: application/json' \
        -d "{\"jsonrpc\": \"2.0\", \"id\": 3, \"method\": \"tools/call\", \"params\": {\"name\": \"$1\", \"arguments\": $2}}" "$MCP${3:-}"
}
# A client that waits less than the run takes: the call answers in its time, the run goes on, and run_status waits for
# its end.
mkdir slow
jq '.id = "test/slow" | del(.engine) | .executor.args = ["-c", "sleep 3; echo slow >\"$0/slow.txt\"", "{output}"]
    | .llm = {"name": "slow_test", "group": "test", "description": "Takes a while."}' draw/verso.json >slow/verso.json
verso tools install slow >/dev/null; verso tools activate test/slow --version 1.0.0 >/dev/null
TEXT=$(call slow_test '{}' '?hold=1' | jq -r '.result.content[0].text')
jq -e '.status == "running" or .status == "queued"' <<<"$TEXT" >/dev/null || bad "hold: the call: $TEXT"
SLOW=$(jq -r .run_id <<<"$TEXT")
TEXT=$(call run_status "{\"run_id\": \"$SLOW\"}" | jq -r '.result.content[0].text')
jq -e '.status == "running" or .status == "queued"' <<<"$TEXT" >/dev/null || bad "hold: the run did not go on: $TEXT"
TEXT=$(call run_status "{\"run_id\": \"$SLOW\", \"wait_seconds\": 30}" | jq -r '.result.content[0].text')
jq -e '.status == "succeeded"' <<<"$TEXT" >/dev/null || bad "run_status does not wait for the end: $TEXT"
# A light run that outlasts the call goes on as well, and run_status tells its result whole, as the call would have.
mkdir quick
cat >quick/say.sh <<'SH'
#!/bin/sh
sleep 2; printf '{"verso": "result", "value": {"text": "%03000d"}}\n' 0
SH
chmod +x quick/say.sh
jq '.id = "test/quick" | .light = true | .timeout_seconds = 30 | del(.engine)
    | .executor.command = "{package}/say.sh" | .executor.args = []
    | .llm = {"name": "quick_test", "group": "test", "description": "Says much."}' draw/verso.json >quick/verso.json
verso tools install quick >/dev/null; verso tools activate test/quick --version 1.0.0 >/dev/null
TEXT=$(call quick_test '{}' '?hold=1' | jq -r '.result.content[0].text')
QUICK=$(jq -r .run_id <<<"$TEXT"); [ "$QUICK" != null ] || bad "hold: a light call: $TEXT"
TEXT=$(call run_status "{\"run_id\": \"$QUICK\", \"wait_seconds\": 30}" | jq -r '.result.content[0].text')
jq -e '.status == "succeeded" and (.result.text | length == 3000)' <<<"$TEXT" >/dev/null || bad "run_status cuts the result: $TEXT"
call run_status "{\"run_id\": \"$SLOW\", \"wait_seconds\": 600}" | jq -e '.result.isError' >/dev/null || bad "run_status waits for too long"
ok "mcp: a call ends within the client's time, the run goes on, run_status waits for its end"
# The call comes while other work holds the GPU: its engine is not said to start, and the model is still told of the
# consent once the lane is free, not that the run starts on its own. The work outlasts the call's first look (SETTLE).
mkdir hold
jq '.id = "test/hold" | del(.engine) | .executor.args = ["-c", "sleep 7"]' draw/verso.json >hold/verso.json
verso tools install hold >/dev/null; verso tools activate test/hold --version 1.0.0 >/dev/null
HOLD=$(run hold); until_is "$HOLD" .status running
call draw_test '{}' >called & CALL=$!
for _ in $(seq 20); do
    WAITS=$(verso runs list --tool test/draw-llm --json | jq -r '.runs[0].wait_reason // empty'); [ -n "$WAITS" ] && break; sleep 0.1
done
[ "$WAITS" = executor_busy ] || bad "a run behind other work waits for: $WAITS"
[ "$(view "$HOLD" .status)" = running ] || bad "the other work ended too early for the check"
wait $CALL; TEXT=$(jq -r '.result.content[0].text' called)
jq -e '.status == "needs_consent" and .chat_unavailable == true and (.run_id | type == "string")' <<<"$TEXT" >/dev/null ||
    bad "the chat comes back: the call: $TEXT"
jq -e '.note | contains("allow-engine-switch")' <<<"$TEXT" >/dev/null || bad "an agent is not told how the user allows it: $TEXT"
RUN=$(jq -r .run_id <<<"$TEXT")
# Following a run that waits for the user answers without waiting out its time.
FROM=$SECONDS; TEXT=$(call run_status "{\"run_id\": \"$RUN\", \"wait_seconds\": 40}" | jq -r '.result.content[0].text')
jq -e '.wait_reason == "engine_switch_needed" and (.note | contains("allow-engine-switch"))' <<<"$TEXT" >/dev/null &&
    [ $((SECONDS - FROM)) -lt 20 ] || bad "run_status of a run that waits for the user: $TEXT"
code 0 verso runs allow-engine-switch "$RUN" --json
until_is "$RUN" .status succeeded
for _ in $(seq 150); do [ "$(cat g/llm 2>/dev/null)" = small ] && break; sleep 0.2; done
[ "$(cat g/llm 2>/dev/null)" = small ] || bad "the chat comes back: the chat did not come back"
# the engine's file is there before the driver answers, and the server says "running" only after that
for _ in $(seq 50); do
    verso station status --json >out 2>/dev/null
    [ "$(jq -r '.engines[0].state' out)" = running ] && break; sleep 0.2
done
jq -e '.engines[0] | .engine_id == "llm" and .state == "running" and .preset == "small"' out >/dev/null ||
    bad "the chat comes back: the station: $(cat out)"
api admin-token switches >out
jq -e '[.switches[] | select(.kind == "start" and .target == "llm" and .preset == "small" and .actor == "executor")] |
    length >= 1' out >/dev/null || bad "the chat comes back: the journal: $(cat out)"
# Several runs in one call take one consent, and the chat comes back once, after the last of them.
api admin-token switches >out
STARTS=$(jq '[.switches[] | select(.kind == "start" and .target == "llm" and .actor == "executor")] | length' out)
TEXT=$(call draw_test '{"count": 3}' | jq -r '.result.content[0].text')
jq -e '.status == "needs_consent" and .runs == 3 and .chat_unavailable and (.batch_id | type == "string")' <<<"$TEXT" \
    >/dev/null || bad "a batch asks for the consent: $TEXT"
BATCH=$(jq -r .batch_id <<<"$TEXT")
code 0 verso batches allow-engine-switch "$BATCH" --json
code 0 verso batches wait "$BATCH" --timeout 60s
for _ in $(seq 150); do
    verso station status --json >out 2>/dev/null
    [ "$(jq -r '.engines[0].state' out)" = running ] && break; sleep 0.2
done
jq -e '.engines[0] | .state == "running" and .preset == "small"' out >/dev/null || bad "after a batch: $(cat out)"
api admin-token switches >out
[ "$(jq '[.switches[] | select(.kind == "start" and .target == "llm" and .actor == "executor")] | length' out)" = \
    $((STARTS + 1)) ] || bad "the chat came back more than once for a batch: $(cat out)"
ok "a batch of a model takes one consent, the chat comes back once after its last run"
# The consent is needed only after the call was over: run_status tells what it stops, and the chat still comes back, also
# after a second run on another engine.
cp g/station.json g/three.json
jq '.engines += [.engines[1] | walk(if type == "string" then sub("/img$"; "/mus") else . end)
    | .engine_id = "mus" | .title = "Music" | .kind = "music"]' g/three.json >g/station.json
mkdir speak
jq '.id = "test/speak" | .engine = "mus" | .llm.name = "speak_test"' draw-llm/verso.json >speak/verso.json
verso tools install speak >/dev/null; verso tools activate test/speak --version 1.0.0 >/dev/null
HOLD=$(run hold); until_is "$HOLD" .status running
TEXT=$(call draw_test '{}' '?hold=1' | jq -r '.result.content[0].text'); RUN=$(jq -r .run_id <<<"$TEXT")
jq -e '.status == "queued" and .wait_reason == "executor_busy"' <<<"$TEXT" >/dev/null || bad "a late consent: the call: $TEXT"
BATCH=$(call draw_test '{"count": 2}' '?hold=1' | jq -r '.result.content[0].text' | jq -r .batch_id)
SPEAK=$(call speak_test '{}' '?hold=1' | jq -r '.result.content[0].text' | jq -r .run_id)
for WORK in "$RUN" "$BATCH"; do
    TEXT=$(call run_status "{\"run_id\": \"$WORK\", \"wait_seconds\": 40}" | jq -r '.result.content[0].text')
    jq -e '.wait_reason == "engine_switch_needed" and .chat_unavailable == true and .tool_id == "test/draw-llm" and
        (.note | contains("allow-engine-switch"))' <<<"$TEXT" >/dev/null || bad "a late consent: run_status of $WORK: $TEXT"
done
verso batches cancel "$BATCH" >/dev/null
code 0 verso runs allow-engine-switch "$RUN" --json; code 0 verso runs allow-engine-switch "$SPEAK" --json
until_is "$RUN" .status succeeded; until_is "$SPEAK" .status succeeded
for _ in $(seq 100); do
    verso station status --json >out 2>/dev/null
    [ "$(jq -r '.engines[0].state' out)" = running ] && break; sleep 0.2
done
jq -e '.engines[0] | .state == "running" and .preset == "small"' out >/dev/null || bad "a late consent: no chat: $(cat out)"
cp g/three.json g/station.json
ok "a consent that is needed after the call was over: run_status tells of it, the chat comes back after runs on two engines"
# A pipeline that gives the chat back: a light step between two heavy ones does not bring it up too early.
api admin-token switches >out
STARTS=$(jq '[.switches[] | select(.kind == "start" and .target == "llm" and .actor == "executor")] | length' out)
P=$(verso pipelines create - <<'JSON'
{"allow_engine_switch": true, "return_chat": true, "steps": [{"id": "one", "tool_id": "test/draw"},
  {"id": "between", "tool_id": "test/note", "after": ["one"]}, {"id": "two", "tool_id": "test/draw", "after": ["between"]}]}
JSON
)
code 0 verso pipelines wait "$P" --timeout 60s
for _ in $(seq 150); do
    verso station status --json >out 2>/dev/null
    [ "$(jq -r '.engines[0].state' out)" = running ] && break; sleep 0.2
done
jq -e '.engines[0] | .state == "running" and .preset == "small"' out >/dev/null || bad "after a pipeline: $(cat out)"
api admin-token switches >out
[ "$(jq '[.switches[] | select(.kind == "start" and .target == "llm" and .actor == "executor")] | length' out)" = \
    $((STARTS + 1)) ] || bad "the chat came back more than once for a pipeline: $(cat out)"
ok "a pipeline with return_chat brings the chat back once, after its last step"
# The block below starts from the state the queue blocks left: img running on the GPU.
code 0 verso station start img --yes
grep -q "img .*running" <(verso station status) || bad "the chat comes back: img did not come back to the GPU"
stop
ok "the chat comes back after the heavy run that stopped it, with the preset it ran"

# Pipelines on two engines: each engine starts once per round and runs the current step of every pipeline
start --station-driver /src/target/debug/verso-station-driver --tool-isolation off
cat >pipe.json <<'JSON'
{"allow_engine_switch": true, "steps": [{"id": "ask", "tool_id": "test/say"},
  {"id": "draw", "tool_id": "test/draw", "after": ["ask"]}, {"id": "post", "tool_id": "test/say", "after": ["draw"]}]}
JSON
grep -q "^img" <(verso station status) && grep -q "img .*running" <(verso station status) || bad "pipelines: img should run first"
: >log
P1=$(verso pipelines create pipe.json); P2=$(verso pipelines create pipe.json)
verso pipelines wait "$P1" --timeout 60s >/dev/null 2>&1 && verso pipelines wait "$P2" --timeout 60s >/dev/null 2>&1 ||
    bad "pipelines: did not finish"
# the time has no zeros at its end, and as text 1.57Z comes after 1.574Z: compared without the Z
order=$(for p in $P1 $P2; do verso pipelines view "$p" --json | jq -r '.nodes[] | (.run.started_at | rtrimstr("Z")) + " " + .step_id'; done |
    LC_ALL=C sort | cut -d' ' -f2 | tr '\n' ' ')
[ "$order" = "ask ask draw draw post post " ] || bad "pipelines: steps did not group by engine: $order"
[ "$(grep -c "^starting engine" log)" = 3 ] || bad "pipelines: engines started $(grep -c "^starting engine" log) times"
stop
ok "pipelines: the current step of every pipeline runs while its engine is up: 3 engine starts for two pipelines, not 6"

# A ComfyUI workflow names no engine and waits for the kind `images`, though the station calls the engine img
echo llm >state/running; rm -f state/broken state/busy
start --station-driver driver --tool-isolation off --comfyui-url http://127.0.0.1:9
mkdir comfy
jq '.id = "test/comfy" | del(.engine) | .executor = {"type": "comfyui", "workflow": "workflow.json"}' say/verso.json >comfy/verso.json
echo '{}' >comfy/workflow.json
verso tools install comfy >/dev/null; verso tools activate test/comfy --version 1.0.0 >/dev/null
COMFY=$(run comfy)
until_is "$COMFY" '.status + " " + .wait_reason' "queued engine_switch_needed"
verso runs cancel "$COMFY" >/dev/null
COMFY2=$(verso runs create test/comfy --input <(echo '{}') --allow-engine-switch)
until_is "$COMFY2" .status failed
[ "$(cat state/running)" = img ] || bad "queue: the kind images did not start img"
# While somebody changes the station, a run does not start on the engine that is about to stop.
jq '.id = "test/swift" | .engine = "img" | .executor.args = ["-c", "true"]' say/verso.json | sed 's/"T"/"Q"/' >swift.json
mkdir swift; mv swift.json swift/verso.json; verso tools install swift >/dev/null; verso tools activate test/swift --version 1.0.0 >/dev/null
echo 2 >state/delay; verso station start llm --yes >/dev/null 2>&1 & CHANGE=$!
sleep 0.7; QUICK=$(run swift); sleep 0.7
[ "$(view "$QUICK" .status)" = queued ] || bad "queue: a run started during a change of the station: $(cat out)"
wait $CHANGE; rm state/delay
until_is "$QUICK" '.status + " " + .wait_reason' "queued engine_switch_needed"
stop
ok "queue: a ComfyUI workflow finds its engine by the kind images, not by the station's name"
