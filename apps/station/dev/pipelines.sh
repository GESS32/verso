#!/bin/bash
# Pipelines with fake tools: results pass from step to step, a plan repeats a step and then uses a template,
# limits, failures, cancelling, checks of a definition, a file from the client.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_CHAT_URL VERSO_COMFYUI_URL VERSO_STATION_DRIVER; T=$(mktemp -d); cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
export VERSO_CONFIG="$T/c.json"
bad() { echo "FAIL: pipelines: $1"; cat out err log 2>/dev/null | tail -40; exit 1; }
ok() { echo "ok  pipelines: $1"; }
code() { local want=$1 got=0; shift; "$@" >out 2>err || got=$?; [ $got = "$want" ] || bad "exit code $got instead of $want: $*"; }

mkdir echo draw judge join
# echo: answers its text (and the content of a file), "slow" and "nap" sleep, "fail" fails
cat >echo/echo.py <<'PY'
import json, os, sys, time
out, text = sys.argv[1], sys.argv[2]
content = open(sys.argv[3]).read() if len(sys.argv) > 3 else None
if text == "slow": time.sleep(60)
if text == "nap": time.sleep(2)
if text == "fail": sys.exit("asked to fail")
open(os.path.join(out, "answer.txt"), "w").write(text)
print(json.dumps({"verso": "result", "value": {"answer": text, "seed": 7, "content": content}}))
PY
# draw: a "picture" that holds its prompt
cat >draw/draw.py <<'PY'
import os, sys
open(os.path.join(sys.argv[1], "picture.png"), "w").write(sys.argv[2])
PY
# judge: a plan. A sharp picture gets the post, another one is drawn again, sharper; "never" is never satisfied
cat >judge/judge.py <<'PY'
import json, sys
picture, mode = open(sys.argv[1]).read(), sys.argv[2]
if "sharp" in picture and mode != "never":
    steps = [{"like": "post"}]
else:
    steps = [{"like": "img", "input": {"prompt": picture + " sharp"}}, {"like": "check"}]
print(json.dumps({"verso": "result", "value": {"steps": steps}}))
PY
# join: the content of all its files in their order, and the names it was told of
cat >join/join.py <<'PY'
import json, os, sys
names = [f["name"] for f in json.load(sys.stdin)["files"]["parts"]]
open(os.path.join(sys.argv[1], "all.txt"), "w").write("|".join(open(p).read().strip() for p in sys.argv[2:]))
print(json.dumps({"verso": "result", "value": {"names": names}}))
PY
cat >join/verso.json <<'JSON'
{"schema_version": 1, "id": "test/join", "version": "1.0.0", "title": "Join", "summary": "s",
 "input": [{"name": "parts", "type": "files", "required": true, "minimum": 2, "maximum": 4}],
 "executor": {"type": "process", "command": "python3", "args": ["{package}/join.py", "{output}", "{input.parts}"]}}
JSON
cat >echo/verso.json <<'JSON'
{"schema_version": 1, "id": "test/echo", "version": "1.0.0", "title": "Echo", "summary": "s",
 "input": [{"name": "text", "type": "string", "required": true}, {"name": "image", "type": "file"},
           {"name": "n", "type": "integer"}],
 "executor": {"type": "process", "command": "python3",
              "args": ["{package}/echo.py", "{output}", "{input.text}", {"if": "image", "args": ["{input.image}"]}]}}
JSON
cat >draw/verso.json <<'JSON'
{"schema_version": 1, "id": "test/draw", "version": "1.0.0", "title": "Draw", "summary": "s",
 "input": [{"name": "prompt", "type": "string", "required": true}],
 "gpu": "{setting.gpu}", "settings": [{"name": "gpu", "type": "boolean", "title": "GPU", "default": true}],
 "executor": {"type": "process", "command": "python3", "args": ["{package}/draw.py", "{output}", "{input.prompt}"]}}
JSON
cat >judge/verso.json <<'JSON'
{"schema_version": 1, "id": "test/judge", "version": "1.0.0", "title": "Judge", "summary": "s",
 "input": [{"name": "image", "type": "file", "required": true},
           {"name": "mode", "type": "string", "default": "normal", "enum": ["normal", "never"]}],
 "executor": {"type": "process", "command": "python3", "args": ["{package}/judge.py", "{input.image}", "{input.mode}"]}}
JSON

export VERSO_PIPELINES="$T/ready"; mkdir ready      # empty until the check of the ready ones
verso-station --listen 127.0.0.1:8793 --data-dir data --tool-isolation off 2>log & SERVER=$!
for _ in $(seq 50); do curl -fs 127.0.0.1:8793/health >/dev/null && break; sleep 0.1; done
verso profile add l --url http://127.0.0.1:8793 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use l >/dev/null
for tool in echo draw judge join; do verso tools install $tool >/dev/null 2>&1; verso tools activate test/$tool --version 1.0.0 >/dev/null; done
view() { verso pipelines view "$1" --json >out; jq -r "$2" out; }
node() { jq -r --arg s "$1" --arg b "$2" '.nodes[] | select(.step_id == $s and .branch == $b) | .run.run_id' out; }

cat >fox.json <<'JSON'
{"name": "fox",
 "steps": [
  {"id": "idea", "tool_id": "test/echo", "input": {"text": "a fox"}},
  {"id": "img", "tool_id": "test/draw", "input": {"prompt": "{{idea.answer}} in snow"}},
  {"id": "check", "tool_id": "test/judge", "input": {"image": "{{img.file}}"}, "plan": true},
  {"id": "post", "tool_id": "test/echo", "template": true,
   "input": {"text": "posted, seed {{idea.seed}}", "n": "{{idea.seed}}", "image": "{{img.file}}"}}]}
JSON
P=$(verso pipelines create fox.json)
verso pipelines wait "$P" --timeout 60s >/dev/null 2>&1 || bad "the pipeline did not succeed: $(verso pipelines view "$P")"
[ "$(view "$P" '[.nodes[] | (if .branch == "" then "" else .branch + "/" end) + .step_id] | join(" ")')" = \
    "idea img check @check/img @check/check @check/@check/post" ] || bad "steps: $(cat out)"
POST=$(node post @check/@check)
verso runs view "$POST" --json >out
jq -e '.result.answer == "posted, seed 7" and .result.content == "a fox in snow sharp" and .input.n == 7' out \
    >/dev/null || bad "the post did not get the repeated picture: $(cat out)"
jq -e --arg p "$P" '.pipeline_id == $p' out >/dev/null || bad "a run does not name its pipeline"
ART=$(jq -r '[.artifacts[] | select(.name == "answer.txt") | .artifact_id] | .[0] // empty' out)
[ -n "$ART" ] || bad "the post has no answer.txt: $(cat out)"
gone() { curl -s -o /dev/null -w '%{http_code}' -X DELETE -H "Authorization: Bearer $(cat data/admin-token)" \
    "http://127.0.0.1:8793/api/v1/artifacts/$ART"; }
ok "steps pass results and files on; a plan draws again and then posts the accepted picture"

# foreach: every item in a branch of its own, a plan inside one of them, one list for the step below; what the client
# uploaded is an item too. The picture drawn again is the one that is read.
cat >each.json <<'JSON'
{"name": "each",
 "steps": [
  {"id": "idea", "tool_id": "test/echo", "input": {"text": "owl\nfox, sharp\n\n"}},
  {"id": "post", "tool_id": "test/echo", "template": true, "input": {"text": "{{item}}", "image": "{{img.file}}"}},
  {"id": "pet", "foreach": "{{idea.answer}}", "steps": [
    {"id": "img", "tool_id": "test/draw", "input": {"prompt": "{{item}}"}},
    {"id": "check", "tool_id": "test/judge", "input": {"image": "{{img.file}}"}, "plan": true}]},
  {"id": "all", "tool_id": "test/echo", "input": {"text": "{{read.one.content}}"}, "after": ["pet"]}]}
JSON
echo "from a file" >item.txt
UP=$(curl -s -H "Authorization: Bearer $(cat data/token)" --data-binary @item.txt "127.0.0.1:8793/api/v1/uploads?filename=item.txt" | jq -r .upload_id)
jq --arg u "$UP" '.steps |= .[:3] + [{"id": "read", "foreach": [{"upload_id": $u}, {"upload_id": $u}], "steps": [
    {"id": "one", "tool_id": "test/echo", "input": {"text": "x", "image": "{{item}}"}}]}] + .[3:]' each.json >each2.json
P=$(verso pipelines create each2.json)
verso pipelines wait "$P" --timeout 60s >/dev/null 2>&1 || bad "foreach did not succeed: $(verso pipelines view "$P")"
[ "$(view "$P" '[.nodes[] | select(.branch != "") | .branch + "/" + .step_id] | sort | join(" ")')" = \
    "pet#1/@check/@check/post pet#1/@check/check pet#1/@check/img pet#1/check pet#1/img pet#2/@check/post pet#2/check pet#2/img read#1/one read#2/one" ] ||
    bad "the steps of foreach: $(cat out)"
verso runs view "$(node post pet#1/@check/@check)" --json | jq -e '.result.answer == "owl" and .result.content == "owl sharp"' >/dev/null ||
    bad "an item lost its text or picture"
verso runs view "$(node all "")" --json | jq -e '.result.answer | fromjson == ["from a file\n", "from a file\n"]' >/dev/null ||
    bad "the results of the items are not one list: $(verso runs view "$(node all "")" --json)"
verso pipelines download "$P" -o pets >/dev/null; ls pets | tr '\n' ' ' >out
[ "$(cat pets/img-2/*.png)" = "fox, sharp" ] && [ -d pets/post-1 ] && [ -d pets/idea ] || bad "the files of the items: $(cat out)"
jq '.max_steps = 4' each.json | jq '.steps |= .[:3]' >many.json
P=$(verso pipelines create many.json); code 1 verso pipelines wait "$P" --timeout 30s
view "$P" . >/dev/null
jq -e '.status == "failed" and (.nodes | length) == 2 and .nodes[1].step_id == "pet" and .nodes[1].tool_id == ""
    and (.nodes[1].error | contains("max_steps (4)"))' out >/dev/null || bad "too many items: $(cat out)"
ok "foreach: a branch for every item, with plans and files, one list for what is below; the limit holds before it starts"

# Files of the items in one step, beside a file of the client; the client's list of files is a list for foreach too.
echo second >item2.txt
UP2=$(curl -s -H "Authorization: Bearer $(cat data/token)" --data-binary @item2.txt "127.0.0.1:8793/api/v1/uploads?filename=item2.txt" | jq -r .upload_id)
jq -n --arg a "$UP" --arg b "$UP2" '{"input": {"texts": [{"upload_id": $a}, {"upload_id": $b}], "extra": null}, "steps": [
    {"id": "pet", "foreach": "{{input.texts}}", "steps": [
        {"id": "img", "tool_id": "test/echo", "input": {"text": "x", "image": "{{item}}"}},
        {"id": "pic", "tool_id": "test/draw", "input": {"prompt": "{{img.content}}"}}]},
    {"id": "all", "tool_id": "test/join", "input": {"parts": [{"upload_id": $b}, "{{pet.pic.file}}", "{{input.extra}}"]}},
    {"id": "few", "tool_id": "test/join", "input": {"parts": "{{all.file}}"}}]}' >gather.json
P=$(verso pipelines create gather.json); code 1 verso pipelines wait "$P" --timeout 60s
view "$P" . >/dev/null
jq -e '.nodes[-1] | .step_id == "few" and .run == null and (.error | contains("from 2 to 4 files, not 1"))' out >/dev/null ||
    bad "a step with too few files: $(cat out)"
verso runs view "$(node all "")" --json | jq -e '.status == "succeeded" and .result.names == ["item2.txt", "picture.png", "picture.png"]' >/dev/null ||
    bad "the gathered files: $(verso runs view "$(node all "")" --json)"
verso runs download "$(node all "")" --output-dir gathered >/dev/null; [ "$(cat gathered/all.txt)" = "second|from a file|second" ] ||
    bad "the order of the gathered files: $(cat gathered/*)"
[ "$(verso run test/join parts=item.txt parts=item2.txt -o joined 2>/dev/null)" = joined/all.txt ] &&
    [ "$(cat joined/all.txt)" = "from a file|second" ] || bad "a list of files from the CLI: $(cat joined/* 2>&1)"
code 2 verso run test/draw prompt=x prompt=y
ok "files: a list of the client goes over foreach, the files of the items are gathered in one step in their order"

# Estimates: a run takes as long as earlier ones with its settings (n, not the text) and starts after those before it;
# the pipeline counts the steps it has not started, the least while its plan has not run.
for n in 1 2; do T1=$([ $n = 1 ] && echo quick || echo nap)
    echo '{"text": "'$T1'", "n": '$n'}' | verso runs create test/echo --input - >/dev/null; done
SLOW=$(echo '{"text": "slow", "n": 3}' | verso runs create test/echo --input -)
LONG=$(echo '{"text": "a", "n": 2}' | verso runs create test/echo --input -)
SHORT=$(echo '{"text": "nap", "n": 1}' | verso runs create test/echo --input -)
P=$(verso pipelines create fox.json)
for _ in $(seq 60); do verso runs view "$SLOW" --json | jq -e '.status == "running"' >/dev/null && break; sleep 0.1; done
verso runs view "$LONG" --json >out
jq -e '.estimate | .seconds >= 2 and .starts_at < .finishes_at' out >/dev/null || bad "the estimate of a queued run: $(cat out)"
verso runs view "$SHORT" --json >out; jq -e '.estimate.seconds <= 1' out >/dev/null || bad "similar settings: $(cat out)"
[[ $(jq -r .estimate.starts_at out) > $(verso runs view "$LONG" --json | jq -r .estimate.starts_at) ]] || bad "the order of the queue: $(cat out)"
verso runs view "$LONG" | grep -qE '^estimate: starts (now|in .*), ends in ' || bad "the estimate in the text: $(verso runs view "$LONG")"
view "$P" . >/dev/null; jq -e '.estimate | .at_least and .seconds >= 1' out >/dev/null || bad "the estimate of a pipeline: $(cat out)"
verso runs cancel "$SLOW" >/dev/null; verso pipelines wait "$P" --timeout 60s >/dev/null 2>&1 || bad "the pipeline after the estimates"
[ "$(view "$P" .estimate)" = null ] && [ "$(verso runs view "$LONG" --json | jq .estimate)" = null ] || bad "an estimate of what is over: $(cat out)"
ok "estimates: by similar runs, after those before it in the queue, for the steps of a pipeline that are still ahead"

# A tool whose setting takes it off the GPU goes beside the work there, even a run that waits already.
SLOW=$(echo '{"text": "slow"}' | verso runs create test/echo --input -)
R=$(echo '{"prompt": "x"}' | verso runs create test/draw --input -)
for _ in $(seq 60); do verso runs view "$SLOW" --json | jq -e '.status == "running"' >/dev/null && break; sleep 0.1; done
sleep 0.5; [ "$(verso runs view "$R" --json | jq -r .status)" = queued ] || bad "a run did not wait for the GPU"
verso tools settings test/draw gpu=false >/dev/null
verso runs wait "$R" --timeout 10s >out 2>&1 || bad "a run off the GPU waits for it: $(cat out)"
[ "$(verso runs view "$SLOW" --json | jq -r .status)" = running ] || bad "the work on the GPU was over too early"
verso tools settings test/draw gpu=true >/dev/null; verso runs cancel "$SLOW" >/dev/null
ok "a setting takes a tool off the GPU: its waiting run goes beside the work there"

# /events: what is open at once, then every change until the end; another device sees only its own.
listen() { curl -sN -H "Authorization: Bearer $1" -H "Accept-Language: ${3:-en}" 127.0.0.1:8793/api/v1/events >"$2" & }
told() { sed -n "/^event: $2\$/{n;s/^data: //p;}" "$1"; }   # FILE EVENT: its data, one JSON a line
heard() { for _ in $(seq 50); do told "$1" "$2" | jq -se "$3" >/dev/null && return; sleep 0.1; done; bad "events: no $2 with $3: $(cat "$1")"; }
verso devices add stranger --allow 'tools.run:*' >stranger.token 2>/dev/null
NAP=$(echo '{"text": "nap"}' | verso runs create test/echo --input -)
listen "$(cat data/admin-token)" all; listen "$(tail -1 stranger.token)" other
heard all snapshot 'length == 1 and (.[0].runs | map(.run_id)) == ["'"$NAP"'"] and .[0].pipelines == []'
heard other snapshot '.[0].runs == []'
P=$(verso pipelines create fox.json)
heard all pipeline 'any(.pipeline_id == "'"$P"'" and .status == "running")'
heard all pipeline 'last | .pipeline_id == "'"$P"'" and .status == "succeeded"'
heard all run '[.[] | select(.pipeline_id == "'"$P"'" and .status == "succeeded") | .run_id] | length == 6 and (unique | length) == 6'
heard all run 'any(.run_id == "'"$NAP"'" and .status == "succeeded" and (.artifacts | length) == 1)'
N=$(grep -c '^event' all); sleep 0.6; [ "$(grep -c '^event' all)" = "$N" ] || bad "an event without a change: $(cat all)"
[ "$(grep -c '^event' other)" = 1 ] || bad "another device's work is told: $(cat other)"
curl -s -X POST -H "Authorization: Bearer $(tail -1 stranger.token)" -H 'Content-Type: application/json' \
    -d '{"tool_id": "test/echo", "input": {"text": "mine"}}' 127.0.0.1:8793/api/v1/runs >/dev/null
heard other run 'last | .status == "succeeded" and .input.text == "mine"'
pkill -x curl || true
ok "events: a snapshot, then each change of runs and pipelines once; a device hears only of its own"

# `runs list --pipeline` names exactly the runs of the pipeline's started steps, and not none.
NODES=$(verso pipelines view "$P" --json | jq -c '[.nodes[].run.run_id | select(. != null)] | sort')
RUNS=$(verso runs list --pipeline "$P" --limit 200 --json | jq -c '[.runs[].run_id] | sort')
[ "$RUNS" != "[]" ] || bad "no run of $P is listed"
[ "$NODES" = "$RUNS" ] || bad "runs of $P: $RUNS, its steps have $NODES"
ok "runs list --pipeline gives the runs of the steps"

sed 's/"input": {"image": "{{img.file}}"}/"input": {"image": "{{img.file}}", "mode": "never"}/' fox.json |
    jq '.max_steps = 6' >never.json
P=$(verso pipelines create never.json)
code 1 verso pipelines wait "$P" --timeout 60s
[ "$(view "$P" '.status')" = failed ] && grep -q "exceeds max_steps (6)" <(view "$P" '.nodes[].error // empty') ||
    bad "an endless plan: $(cat out)"
[ "$(view "$P" '.nodes | length')" = 5 ] || bad "an endless plan ran too much"
ok "a plan that never ends stops at max_steps"

cat >fail.json <<'JSON'
{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "fail"}},
           {"id": "b", "tool_id": "test/echo", "input": {"text": "{{a.answer}}"}},
           {"id": "c", "tool_id": "test/echo", "input": {"text": "on its own"}},
           {"id": "d", "tool_id": "test/echo", "input": {"text": "{{c.missing}}"}}]}
JSON
P=$(verso pipelines create fail.json)
code 1 verso pipelines wait "$P" --timeout 30s
view "$P" . >/dev/null
jq -e '.status == "failed" and ([.nodes[].step_id] == ["a", "c", "d"]) and (.nodes[0].run.status == "failed")
    and (.nodes[1].run.status == "succeeded") and (.nodes[2].run == null)
    and (.nodes[2].error | contains("has no missing"))' out >/dev/null || bad "failures: $(cat out)"
ok "a failed step stops the steps after it, the others finish; a missing result field is explained"

P=$(echo '{"steps": [{"id": "z", "tool_id": "test/echo", "input": {"text": "x"}},
                     {"id": "a", "tool_id": "test/echo", "input": {"text": "slow"}, "after": ["z"]},
                     {"id": "b", "tool_id": "test/echo", "input": {"text": "{{a.answer}}"}}]}' | verso pipelines create -)
for _ in $(seq 50); do [ "$(view "$P" '.nodes[1].run.status')" = running ] && break; sleep 0.2; done
[ "$(gone)" = 200 ] || bad "a file of another work was kept: $(cat out)"
view "$P" . >/dev/null; ART=$(jq -r '.nodes[0].run.artifacts[0].artifact_id' out)
[ "$(gone)" = 409 ] || bad "a file was removed while its pipeline was unfinished: $(cat out)"
verso pipelines cancel "$P" >/dev/null
for _ in $(seq 50); do [ "$(view "$P" '.nodes[1].run.status')" = cancelled ] && break; sleep 0.2; done
jq -e '.status == "cancelled" and (.nodes | length) == 2 and .nodes[1].run.status == "cancelled"' out >/dev/null ||
    bad "cancel: $(cat out)"
[ "$(gone)" = 200 ] || bad "the file stayed busy after the pipeline was cancelled: $(cat out)"
ok "cancelling stops the running step and starts no more; its files can be removed after it, those of other work at any time"

# A step cancelled while it waits in the queue ends its pipeline at once, not when the run ahead of it is over.
SLOW=$(echo '{"text": "slow"}' | verso runs create test/echo --input -)
for _ in $(seq 50); do [ "$(verso runs view "$SLOW" --json | jq -r .status)" = running ] && break; sleep 0.1; done
P=$(echo '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "x"}}]}' | verso pipelines create -)
for _ in $(seq 50); do [ "$(view "$P" '.nodes[0].run.status')" = queued ] && break; sleep 0.1; done
verso runs cancel "$(node a "")" >/dev/null
for _ in $(seq 30); do [ "$(view "$P" .status)" = failed ] && break; sleep 0.1; done
[ "$(view "$P" .status)" = failed ] || bad "a pipeline does not see its cancelled step: $(cat out)"
[ "$(verso runs view "$SLOW" --json | jq -r .status)" = running ] || bad "the run ahead ended too early for this check"
verso runs cancel "$SLOW" >/dev/null
ok "a step cancelled in the queue ends its pipeline at once"

# A device without runs.all cannot read another device's file through a step.
TA=$(verso devices add a --allow 'tools.run:*' 2>/dev/null); TB=$(verso devices add b --allow 'tools.run:*' 2>/dev/null)
as() { curl -s -H "Authorization: Bearer $1" "http://127.0.0.1:8793/api/v1/$2" "${@:3}"; }
R=$(as "$TA" runs -d '{"tool_id": "test/echo", "input": {"text": "private"}}' | jq -r .run_id)
for _ in $(seq 50); do [ "$(as "$TA" "runs/$R" | jq -r .status)" = succeeded ] && break; sleep 0.1; done
FILE=$(as "$TA" "runs/$R" | jq -r '.artifacts[0].artifact_id')
STEPS='{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "x"}},
    {"id": "b", "tool_id": "test/echo", "input": {"text": "{{a.answer}}", "image": {"artifact_id": "'$FILE'"}}}]}'
for who in "$TA succeeded" "$TB failed"; do
    P=$(as "${who% *}" pipelines -d "$STEPS" | jq -r .pipeline_id)
    for _ in $(seq 50); do as "${who% *}" "pipelines/$P" >out; [ "$(jq -r .status out)" = running ] || break; sleep 0.1; done
    [ "$(jq -r .status out)" = "${who#* }" ] || bad "a file of a device, wanted ${who#* }: $(cat out)"
done
jq -e '.nodes[1].run == null and (.nodes[1].error | contains("is gone"))' out >/dev/null || bad "another device's file: $(cat out)"
ok "a step reads its owner's files and not those of another device"

refuse() {
    local want=$1 body=$2
    [ "$(curl -s -o out -w '%{http_code}' -H "Authorization: Bearer $(cat data/${3:-admin-token})" \
        http://127.0.0.1:8793/api/v1/pipelines -d "$body")" = "$want" ] || bad "refusal $want: $body: $(cat out)"
}
refuse 422 '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "{{b.answer}}"}}, {"id": "b", "tool_id": "test/echo", "input": {"text": "x"}}]}'
grep -q "not an earlier step" out || bad "a reference forward"
refuse 422 '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"txt": "x"}}]}'
grep -q "unknown field: txt" out || bad "an unknown field"
refuse 422 '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {}}]}'
refuse 404 '{"steps": [{"id": "a", "tool_id": "test/none", "input": {}}]}'
refuse 403 '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "x"}}], "allow_engine_switch": true}' token
refuse 422 '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "x", "image": {"upload_id": "upl_0"}}}]}'
ok "definitions are checked: references, fields, tools, consent, uploads"

# A draft is told everything that is wrong with it at once, and creates nothing.
draft() {
    curl -s -o out -w '%{http_code}' -H "Authorization: Bearer $(cat data/token)" \
        http://127.0.0.1:8793/api/v1/pipelines/validate -d "$1"
}
BEFORE=$(verso pipelines list --limit 200 --json | jq '.pipelines | length')
[ "$(draft '{"name": "d", "input": [{"name": "about", "type": "string", "title": "About", "required": true}],
    "steps": [{"id": "img", "tool_id": "test/draw", "input": {"prompt": "{{input.about}}"}},
              {"id": "say", "tool_id": "test/echo", "input": {"text": "look", "image": "{{img.file}}"}}]}')" = 200 ] &&
    jq -e '.valid and .problems == [] and .input_schema.required == ["about"] and .engines == []
        and .chat_unavailable == false and .tools == [{"tool_id": "test/draw", "title": "Draw"},
        {"tool_id": "test/echo", "title": "Echo"}]' out >/dev/null || bad "a good draft: $(cat out)"
draft '{"steps": [{"id": "a", "tool_id": "test/none", "input": {}}, {"id": "b", "tool_id": "test/echo", "input": {"txt": "x"}},
    {"id": "c", "tool_id": "test/draw", "input": {"prompt": "{{b.url}} {{input.x}}"}}]}' >/dev/null
jq -e '(.valid | not) and ([.problems[] | [.step, .field]] ==
    [["a", null], ["b", "txt"], ["b", "text"], ["c", "prompt"]])' out >/dev/null || bad "a wrong draft: $(cat out)"
[ "$(draft '{"steps": 1}')" = 400 ] || bad "a draft that is no draft"
[ "$(verso pipelines list --limit 200 --json | jq '.pipelines | length')" = "$BEFORE" ] || bad "a draft was started"
# What a model gets: the tools in short, the inputs of the chosen ones, the problems of a draft.
model() {
    curl -s -H "Authorization: Bearer $(cat data/token)" -H 'Content-Type: application/json' http://127.0.0.1:8793/mcp \
        -d "{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"tools/call\", \"params\": {\"name\": \"$1\", \"arguments\": $2}}" |
        jq -r '.result.content[0].text' >out
}
model list_tools '{}'
jq -e '[.tools[].tool_id] == ["test/draw", "test/echo", "test/join", "test/judge"] and all(.tools[]; has("input") | not)' out \
    >/dev/null || bad "list_tools: $(cat out)"
model list_tools '{"tool_ids": ["test/echo"]}'
jq -e '.tools | length == 1 and .[0].input.text == "string, required" and .[0].input.image == "file"' out >/dev/null ||
    bad "list_tools of one: $(cat out)"
model draft_pipeline '{"name": "d", "steps": [{"id": "a", "tool_id": "test/echo", "input": {}}]}'
jq -e '.valid == false and .problems == ["step a: text: test/echo needs it"]' out >/dev/null || bad "draft_pipeline: $(cat out)"
model draft_pipeline '{"name": "d", "steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "x"}}]}'
jq -e '.valid and (.note | contains("has not seen it"))' out >/dev/null || bad "a good draft of a model: $(cat out)"
ok "a draft: every mistake at once, nothing is started; a model gets the tools and the same check"

echo "from the client" >note.txt
P=$(echo '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "x"}}]}' |
    verso pipelines create - --file a.image=note.txt 2>/dev/null)
verso pipelines wait "$P" --timeout 30s >/dev/null 2>&1 || bad "a pipeline with a file"
verso runs view "$(view "$P" '.nodes[0].run.run_id')" --json | jq -e '.result.content == "from the client\n"' >/dev/null ||
    bad "the uploaded file did not reach the step"
verso pipelines list | grep -q "^$P  succeeded" || bad "the list"
ok "a file from the client reaches its step; the list shows the pipelines"

# Ready pipelines: a file in the directory is offered at once with its form, what was typed in stays text, a
# value not given leaves the field of the tool unset, one file goes to two steps.
[ "$(verso pipelines templates --json | jq -c .templates)" = "[]" ] || bad "templates out of nowhere"
echo '{' >ready/broken.json
cat >ready/note.json <<'JSON'
{"id": "test/note", "title": "Note", "titles": {"xx": "Nota"}, "summary": "A picture and a note",
 "input": [{"name": "about", "type": "string", "title": "About", "required": true},
           {"name": "photo", "type": "file"}, {"name": "n", "type": "integer", "default": 3, "maximum": 9}],
 "steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "{{input.about}}", "image": "{{input.photo}}", "n": "{{input.n}}"}},
           {"id": "b", "tool_id": "test/echo", "input": {"text": "re: {{a.answer}}", "image": "{{input.photo}}"}}]}
JSON
verso pipelines templates --json >out
jq -e '.templates | length == 1 and (.[0] | .available and .template_id == "test/note" and .tools == ["test/echo"]
    and .engines == [] and .input_schema.required == ["about"] and .input_schema.properties.photo.format == "verso-upload")' \
    out >/dev/null || bad "the list of templates: $(cat out)"
grep -q "broken.json" log || bad "a broken template is not told: $(cat log)"
verso pipelines templates test/note >out; grep -q "verso pipelines run test/note" out || bad "no command: $(cat out)"
echo '{"about": "{{a.answer}} {{"}' >about.json
P=$(verso pipelines start test/note --input about.json --file photo=note.txt 2>/dev/null)
verso pipelines wait "$P" --timeout 30s >/dev/null 2>&1 || bad "a ready pipeline: $(verso pipelines view "$P")"
view "$P" . >/dev/null
jq -e '.name == "Note" and .definition.template_id == "test/note" and .definition.input.n == 3 and ([.nodes[].run.input.text] == ["{{a.answer}} {{", "re: {{a.answer}} {{"])
    and .nodes[0].run.input.n == 3' out >/dev/null || bad "a ready pipeline: $(cat out)"
verso runs view "$(jq -r '.nodes[1].run.run_id' out)" --json | jq -e '.result.content == "from the client\n"' >/dev/null ||
    bad "the file did not reach the second step"
P=$(echo '{"about": "x"}' | verso pipelines start test/note --input -)
verso pipelines wait "$P" --timeout 30s >/dev/null 2>&1 || bad "a ready pipeline without the photo"
view "$P" . >/dev/null; jq -e 'all(.nodes[].run.input; has("image") | not)' out >/dev/null || bad "a photo out of nowhere: $(cat out)"
code 2 verso pipelines start test/note --file about=note.txt; code 2 verso pipelines start test/none
refuse 422 '{"template_id": "test/note", "input": {}}'; grep -q "about is required" out || bad "a required field: $(cat out)"
refuse 422 '{"template_id": "test/note", "input": {"about": "x", "n": 10}}'
refuse 422 '{"template_id": "test/note", "input": {"about": "x", "photo": {"upload_id": "upl_0"}}}'
refuse 422 '{"template_id": "test/note", "input": {"about": "x"}, "steps": [{"id": "a", "tool_id": "test/echo"}]}'
refuse 404 '{"template_id": "test/none", "input": {}}'
refuse 422 '{"input": {"a": "x"}, "steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "{{input.b}}"}}]}'
curl -s -H 'Accept-Language: xx' -H "Authorization: Bearer $(cat data/token)" http://127.0.0.1:8793/api/v1/pipeline-templates |
    jq -e '.templates[0].title == "Nota"' >/dev/null || bad "the name in the client's language"
verso tools deactivate test/echo >/dev/null
verso pipelines templates --json | jq -e '.templates[0] | (.available | not) and (.unavailable_reason | contains("test/echo")) and (.unavailable_summary | contains("not turned on"))' \
    >/dev/null || bad "a template without its tool"
verso tools activate test/echo --version 1.0.0 >/dev/null
ok "ready pipelines: the form, what was typed in, files, refusals, a name in the client's language"

[ "$(verso pipelines run test/note about=hi photo=note.txt n=4 -o got 2>/dev/null)" = "got/a/answer.txt
got/b/answer.txt" ] && [ "$(cat got/b/answer.txt)" = "re: hi" ] || bad "run: $(find got)"
verso pipelines run test/note about=hi --step b -o one --json >out 2>/dev/null
jq -e '.pipeline.status == "succeeded" and ([.files[] | [.step, .output]] == [["b", "one/b/answer.txt"]])' out >/dev/null ||
    bad "run --step: $(cat out)"
P=$(jq -r .pipeline.pipeline_id out)
[ "$(verso pipelines download "$P" --step b -o one)" = one/b/answer-2.txt ] || bad "download"
STEPS='{"steps": [{"id": "dub-en", "tool_id": "test/echo", "input": {"text": "en"}}, {"id": "dub-de", "tool_id": "test/echo", "input": {"text": "de"}},
    {"id": "du", "tool_id": "test/echo", "input": {"text": "x"}}]}'
M=$(echo "$STEPS" | verso pipelines create -); verso pipelines wait "$M" --timeout 30s >/dev/null 2>&1 || bad "similar names"
[ "$(verso pipelines download "$M" --step dub -o many | sort | tr '\n' ' ')" = "many/dub-de/answer.txt many/dub-en/answer.txt " ] &&
    [ "$(verso pipelines download "$M" --step du -o few)" = few/du/answer.txt ] || bad "the beginning of a step name"
code 2 verso pipelines download "$P" --step c -o one; grep -q "steps with files: a, b" err || bad "a step without files"
code 2 verso pipelines run test/note abuot=hi -o never; grep -q "its fields: about" err && [ ! -e never ] || bad "a wrong field"
code 1 verso pipelines run test/note about=fail -o failed; grep -q "asked to fail" err || bad "a failed one does not say why"
code 124 verso pipelines run test/note about=slow -o slow --timeout 1s
P=$(sed -n 's/ started; .*verso pipelines download .*//p' err); [ -n "$P" ] || bad "run: how to go on: $(cat err)"
code 2 verso pipelines download "$P"; grep -q "still running" err || bad "download of a running one"
verso pipelines cancel "$P" >/dev/null
P=$(verso pipelines create fail.json); code 1 verso pipelines wait "$P" --timeout 30s
code 1 verso pipelines download "$P" -o part; [ "$(cat out)" = part/c/answer.txt ] || bad "what a failed one made: $(cat out)"
ok "run starts, waits and downloads in one command; download, one step, what a failed one made"

stop() { kill $SERVER; wait $SERVER 2>/dev/null || true; }
# A step is tried again after 1 s and then after 4 s, not 30 s and 2 min.
serve() {
    verso-station --listen 127.0.0.1:8793 --data-dir data --tool-isolation off --busy-retry 1 --station-poll-ms 100 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8793/health >/dev/null && return; sleep 0.1; done; bad "the server did not start"
}
stop; serve
P=$(verso pipelines create fox.json)
verso pipelines wait "$P" --timeout 60s >/dev/null 2>&1 || bad "after a restart"
ok "pipelines work after a restart"

# A service that goes away and comes back: "die" kills it once, "busy" is a 503 once, "no" is a refusal, "long" takes 2 s
mkdir away
cat >away/verso.json <<'JSON'
{"schema_version": 1, "id": "test/away", "version": "1.0.0", "title": "Away", "summary": "s",
 "input": [{"name": "say", "type": "string"}], "executor": {"type": "http", "url": "http://127.0.0.1:8794/"}}
JSON
cat >away.py <<'PY'
import http.server, json, os, time
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        say = json.loads(self.rfile.read(int(self.headers["Content-Length"])))["say"]
        with open("asked", "a") as f: f.write(say + "\n")
        first = open("asked").read().split().count(say) == 1
        if say == "die" and first: os._exit(1)
        if say == "long": time.sleep(2)
        body = json.dumps({"said": say}).encode()
        self.send_response(400 if say == "no" else 503 if say == "busy" and first else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
http.server.ThreadingHTTPServer(("127.0.0.1", 8794), H).serve_forever()
PY
service() {
    python3 away.py 2>/dev/null & SERVICE=$!
    for _ in $(seq 50); do curl -s 127.0.0.1:8794 >/dev/null && return; sleep 0.1; done; bad "the service did not start"
}
gone() { kill $SERVICE 2>/dev/null || true; wait $SERVICE 2>/dev/null || true; }
# say FIRST SECOND: a step of echo, one of the service, and one with its answer
say() {
    echo '{"steps": [{"id": "a", "tool_id": "test/echo", "input": {"text": "'"$1"'"}},
        {"id": "b", "tool_id": "test/away", "input": {"say": "'"$2"'"}, "after": ["a"]},
        {"id": "c", "tool_id": "test/echo", "input": {"text": "{{b.said}}"}}]}' | verso pipelines create -
}
b_is() {
    for _ in $(seq 100); do [ "$(view "$1" '.nodes[1].run | "\(.status) \(.wait_reason) \(.retries // 0)"')" = "$2" ] && return; sleep 0.1; done
    bad "the step is not $2: $(cat out)"
}
done_with() {  # PIPELINE RETRIES: it succeeded, only its second step was repeated, and the third got the answer
    code 0 verso pipelines wait "$1" --timeout 30s; view "$1" . >/dev/null
    jq -e --argjson n "$2" '[.nodes[].run | .retries // 0] == [0, $n, 0] and .nodes[2].run.input.text == .nodes[1].run.input.say' out \
        >/dev/null || bad "retries: $(cat out)"
}
service
verso tools install away >/dev/null; verso tools activate test/away --version 1.0.0 >/dev/null
P=$(say x die); b_is "$P" "queued retrying 1"; gone; service; done_with "$P" 1
P=$(say x busy); done_with "$P" 1
P=$(say nap late); gone; b_is "$P" "queued retrying 1"; service; done_with "$P" 1
ok "a step whose service drops the connection, is overloaded or does not answer is started again"

P=$(say x no); code 1 verso pipelines wait "$P" --timeout 30s; [ "$(grep -c '^no$' asked)" = 1 ] || bad "a refusal was repeated"
P=$(say nap never); gone; code 1 verso pipelines wait "$P" --timeout 30s
view "$P" . >/dev/null; jq -e '.nodes[1].run | .retries == 2 and .error.code == "tool_unavailable"' out >/dev/null || bad "the last try: $(cat out)"
ok "a refusal is not repeated; the third failure is the last"

# Going on: the step that succeeded keeps its run, the failed one gets a new run. "kept" is the run of the first step.
kept() { view "$1" '.nodes[0].run.run_id'; }
K=$(kept "$P"); OLD=$(view "$P" '.nodes[1].run.run_id'); service
code 0 verso pipelines resume "$P"; done_with "$P" 0
[ "$(kept "$P")" = "$K" ] && [ "$(view "$P" '.nodes[1].run.run_id')" != "$OLD" ] || bad "resume: $(cat out)"
code 1 verso pipelines resume "$P"; grep -q "has succeeded" err || bad "a pipeline that has succeeded goes on"
P=$(say x long); b_is "$P" "running null 0"; K=$(kept "$P")
code 1 verso pipelines resume "$P"; grep -q "still running" err || bad "a running pipeline goes on"
verso pipelines cancel "$P" >/dev/null; b_is "$P" "cancelled null 0"
code 0 verso pipelines resume "$P" --json; jq -e '.status == "running" and (.nodes | length) == 1' out >/dev/null || bad "resume: $(cat out)"
done_with "$P" 0; [ "$(kept "$P")" = "$K" ] || bad "the step that had succeeded ran again"
gone
ok "a failed or cancelled pipeline goes on from the step that did not succeed"

# A repeated request gets its pipeline even when the tool is gone from the catalog since.
again() { curl -s -o out -w '%{http_code}' -X POST -H "Authorization: Bearer $(cat data/token)" -H 'Idempotency-Key: once' \
    127.0.0.1:8793/api/v1/pipelines -d "{\"steps\": [{\"id\": \"a\", \"tool_id\": \"test/judge\", \"input\": {\"mode\": \"$1\"}, \"template\": true},
        {\"id\": \"b\", \"tool_id\": \"test/echo\", \"input\": {\"text\": \"x\"}}]}"; }
[ "$(again never)" = 201 ] || bad "a pipeline with a key: $(cat out)"; P=$(jq -r .pipeline_id out)
verso tools deactivate test/judge >/dev/null
[ "$(again never)" = 200 ] && [ "$(jq -r .pipeline_id out)" = "$P" ] || bad "a repeated request: $(cat out)"
[ "$(again normal)" = 409 ] || bad "another request with the same key: $(cat out)"
verso tools activate test/judge --version 1.0.0 >/dev/null
ok "a repeated request with its key gets the same pipeline, whatever became of the tools"

# A revoked device leaves no work behind: neither a step that runs nor one that would start later.
verso devices add guest 2>/dev/null >guest.token
DEVICE=$(verso devices list --json | jq -r '.devices[] | select(.name == "guest") | .device_id')
P=$(curl -s -X POST -H "Authorization: Bearer $(cat guest.token)" 127.0.0.1:8793/api/v1/pipelines -d '{"steps": [
    {"id": "a", "tool_id": "test/echo", "input": {"text": "slow"}}, {"id": "b", "tool_id": "test/echo", "input": {"text": "x"}, "after": ["a"]}]}' |
    jq -r .pipeline_id)
for _ in $(seq 50); do [ "$(view "$P" '.nodes[0].run.status')" = running ] && break; sleep 0.1; done
verso devices revoke "$DEVICE" >/dev/null
for _ in $(seq 50); do [ "$(view "$P" '[.status, .nodes[].run.status] | join(" ")')" = "cancelled cancelled" ] && break; sleep 0.1; done
[ "$(view "$P" '[.status, .nodes[].run.status] | join(" ")')" = "cancelled cancelled" ] || bad "work of a revoked device: $(cat out)"
ok "revoking a device cancels its unfinished work"

service; P=$(say x long); b_is "$P" "running null 0"; stop; serve
grep -q "1 interrupted pipeline step(s) start again" log || bad "the interrupted step"
done_with "$P" 1
ALONE=$(echo '{"say": "long"}' | verso runs create test/away --input -); sleep 0.5; stop; serve
verso runs view "$ALONE" --json | jq -e '.error.code == "execution_interrupted"' >/dev/null || bad "a run outside a pipeline was repeated"
gone
ok "a restart of the server continues the interrupted step and does not repeat a run of its own"
