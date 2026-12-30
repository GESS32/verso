#!/bin/bash
# The measurement of the queue (dev/queue-bench.py) on a stand-in station: what it counts, when it refuses, and that it
# leaves the engines as they were. Part of dev/check.sh; alone: apps/station/dev/run.sh dev/check.sh queue-bench
. "$(dirname "$0")/station-common.sh"

start --chat-url http://127.0.0.1:9
verso profile add l --url http://127.0.0.1:8796 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use l >/dev/null
stop
start --station-driver /src/target/debug/verso-station-driver --tool-isolation off
# add NAME ENGINE COMMAND: a tool that needs the engine, if one is named
add() {
    mkdir "$1"
    jq -n --arg name "$1" --arg engine "$2" --arg command "$3" '{schema_version: 1, id: "test/\($name)", version: "1.0.0",
        title: "T", summary: "s", executor: {type: "process", command: "sh", args: ["-c", $command, "{output}"]}}
        + if $engine == "" then {} else {engine: $engine} end' >"$1/verso.json"
    verso tools install "$1" >/dev/null 2>&1; verso tools activate "test/$1" --version 1.0.0 >/dev/null
}
add draw img "test -e $G/img && echo done >\"\$0/out.txt\""
add say llm "test -e $G/llm && echo done >\"\$0/out.txt\""
add broken img "exit 1"
add hold "" "sleep 3; echo done >\"\$0/out.txt\""
verso station start llm --preset small --yes >/dev/null
echo '[{"tool_id": "test/draw", "input": {}}, {"tool_id": "test/say", "input": {}}, {"tool_id": "test/draw", "input": {}},
       {"tool_id": "test/say", "input": {}}]' >jobs.json
echo '[{"tool_id": "test/broken", "input": {}}]' >broken.json
bench() { python3 /src/dev/queue-bench.py --rounds 1 "$@"; }

code 3 bench --jobs jobs.json
grep -q "engines running now: LLM" out && grep -q "Nothing was started" err && [ "$(cat g/llm)" = small ] || bad "without --yes"
verso runs create test/hold --input <(echo '{}') >held
for _ in $(seq 50); do [ "$(verso status --json | jq .runs.running)" = 1 ] && break; sleep 0.1; done
code 3 bench --jobs jobs.json --yes
grep -q "the station is busy: 1 running" err && [ "$(cat g/llm)" = small ] || bad "took a busy station"
verso runs wait "$(cat held)" --timeout 30s >/dev/null 2>&1 || bad "the job that kept the station busy was cut off"
ok "asks before it stops an engine and does not take a busy station"

code 0 bench --jobs jobs.json --yes --gpu Test --out bench.json
jq -e '.gpu == "Test" and (.passes | map(.mode) == ["one_by_one", "queue"]) and
    .summary.one_by_one.engine_starts == 4 and .summary.queue.engine_starts == 2 and .summary.times_faster > 0 and
    (.passes | all((.jobs | length == 4) and .seconds >= .mean_seconds_to_result))' bench.json >/dev/null ||
    bad "the result: $(cat bench.json)"
grep -q "^| In the queue | .* | 2 | " out || bad "the table"
[ "$(cat g/llm)" = small ] && [ ! -e g/img ] || bad "the engine that ran before did not come back"
ok "counts 4 engine starts one at a time and 2 in the queue, and starts the engine that ran before with its preset"

code 1 bench --jobs broken.json --yes
grep -q "^test/broken .*: failed" err && [ "$(cat g/llm)" = small ] || bad "a failed job"
ok "a failed job ends the measurement, and the engine comes back"

echo '[{"tool_id": "test/hold", "input": {}}, {"tool_id": "test/hold", "input": {}}]' >long.json
python3 /src/dev/queue-bench.py --rounds 1 --jobs long.json --yes >out 2>err & BENCH=$!
for _ in $(seq 100); do [ "$(verso status --json | jq .runs.running)" = 1 ] && break; sleep 0.1; done
[ ! -e g/llm ] || bad "the measurement did not stop the engine"
kill -TERM $BENCH; got=0; wait $BENCH || got=$?
[ $got = 130 ] && [ "$(cat g/llm)" = small ] || bad "interrupted: exit code $got"
verso status --json | jq -e '.runs == {"queued": 0, "running": 0}' >/dev/null || bad "interrupted: jobs are left in the queue"
stop
ok "interrupted, it cancels its jobs and the engine comes back"
