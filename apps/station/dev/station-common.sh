# The server, the helpers and the two stand-in stations of station.sh and queue.sh; sourced by them.
# shellcheck shell=bash
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_CHAT_URL VERSO_STATION_DRIVER; T=$(mktemp -d); cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
export VERSO_CONFIG="$T/c.json"
bad() { echo "FAIL: $(basename "$0" .sh): $1"; cat out err log 2>/dev/null; exit 1; }
ok() { echo "ok  $(basename "$0" .sh): $1"; }
code() { local want=$1 got=0; shift; "$@" >out 2>err || got=$?; [ $got = "$want" ] || bad "exit code $got instead of $want: $*"; }
A=http://127.0.0.1:8796/api/v1
# wait gives up on a run blocked on consent after 1 s instead of 5.
export VERSO_CONSENT_SETTLE_MS=1000
# The station is polled every POLL ms instead of 2 s, and runs waiting for an engine ask every 2.5 polls: the waits
# below are in these units.
start() {
    VERSO_STATION_POLL_MS=${POLL:-250} verso-station --listen 127.0.0.1:8796 --data-dir data "$@" 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8796/health >/dev/null && return; sleep 0.1; done; bad "the server did not start"
}
stop() { kill $SERVER; wait $SERVER 2>/dev/null || true; }
api() { curl -s -H "Authorization: Bearer $(cat data/$1)" "$A/$2" "${@:3}"; }

# A station driver of its own: state/ says what runs.
mkdir state; echo llm >state/running
cat >driver <<'SH'
#!/bin/sh
S=$(dirname "$0")/state; cmd=$1; shift; echo "$cmd $*" >>"$S/calls"
yes=; case " $* " in *" --yes "*) yes=1 ;; esac
running=$(cat "$S/running" 2>/dev/null || true)
st() { if [ "$running" = "$1" ]; then echo running; else echo stopped; fi; }
case $cmd in
status)
    [ ! -e "$S/broken" ] || { echo "cannot read the sensors" >&2; exit 1; }
    busy=null; [ ! -e "$S/busy" ] || busy='"the queue holds the GPU"'
    printf '{"engines": [{"engine_id": "llm", "title": "LLM", "kind": "chat", "state": "%s", "speed": {"tokens_per_second": 97.5, "tokens": 900},
        "presets": [{"preset_id": "small", "title": "Small"}, {"preset_id": "big", "title": "Big", "requires_mode": "mode.b"}]},
        {"engine_id": "img", "title": "Images", "kind": "images", "state": "%s"}],
        "actions": [{"action_id": "mode.a", "title": "A", "group": "mode", "active": true}, {"action_id": "fail", "title": "F"}],
        "busy": %s, "gpu_others": ["docker: other"]}\n' "$(st llm)" "$(st img)" "$busy" ;;
load)
    [ ! -e "$S/broken" ] || { echo "cannot read the sensors" >&2; exit 1; }
    echo '{"processes": [{"pid": 4242, "name": "llama-server", "cpu_percent": 137.5, "memory_bytes": 8589934592,
          "vram_bytes": 1073741824, "engine_id": "llm"},
          {"pid": 77, "name": "stray", "cpu_percent": 2.0, "memory_bytes": 104857600, "engine_id": null, "client_of": "llm"}],
          "other_clients": [{"address": "192.168.0.42", "engine_id": "llm", "connections": 3}]}' ;;
start)
    case $1 in llm | img) ;; *) echo "unknown engine: $1" >&2; exit 4 ;; esac
    [ ! -e "$S/busy" ] || { echo "the queue holds the GPU" >&2; exit 3; }
    if [ -n "$running" ] && [ "$running" != "$1" ] && [ -z "$yes" ]; then echo "$running is running" >&2; exit 3; fi
    sleep "$(cat "$S/delay" 2>/dev/null || echo 0)"; echo "$1" >"$S/running" ;;
stop) rm -f "$S/running" ;;
action) if [ "$1" = fail ]; then echo "something broke" >&2; exit 1; fi ;;
esac
SH
chmod +x driver

# The general driver (crates/verso-station-driver): engines from station.json, here files stand for processes
mkdir g; G=$T/g
cat >g/station.json <<JSON
{"engines": [
  {"engine_id": "llm", "title": "LLM", "kind": "chat", "up": ["test", "-e", "$G/llm"],
   "start": ["sh", "-c", "echo \$VERSO_PRESET >$G/llm"], "stop": ["rm", "-f", "$G/llm"],
   "stop_confirm": "answers of the LLM are cut off", "stop_confirms": {"RU": "\u041e\u0442\u0432\u0435\u0442\u044b?"}, "preset": ["cat", "$G/llm"],
   "speed": ["echo", "{\"tokens_per_second\": 88.5, \"tokens\": 300}"],
   "presets": [{"preset_id": "small", "title": "Small", "detail": "context 32k"},
               {"preset_id": "big", "title": "Big", "titles": {"ru": "\u0411\u043e\u043b\u044c\u0448\u043e\u0439"}, "requires_mode": "mode.b"}]},
  {"engine_id": "img", "title": "Images", "kind": "images", "up": ["test", "-e", "$G/img"],
   "start": ["touch", "$G/img"], "stop": ["rm", "-f", "$G/img"]},
  {"engine_id": "tts", "title": "Voice", "kind": "voice", "gpu": false, "ready": ["test", "-e", "$G/tts"],
   "start": ["touch", "$G/tts"], "stop": ["rm", "-f", "$G/tts"]}],
 "actions": [
  {"action_id": "mode.a", "title": "Mode A", "titles": {"ru": "\u0420\u0435\u0436\u0438\u043c\u0020\u0410"}, "group": "mode", "active": ["test", "!", "-e", "$G/mode-b"], "run": ["rm", "-f", "$G/mode-b"]},
  {"action_id": "mode.b", "title": "Mode B", "group": "mode", "active": ["test", "-e", "$G/mode-b"], "run": ["touch", "$G/mode-b"],
   "detail": "for big models", "details": {"RU": "\u0414\u0430"},
   "confirm": "switching to mode B closes the windows", "confirms": {"ru": "\u041e\u043a\u043d\u0430?"}},
  {"action_id": "poweroff", "title": "Power off", "run": ["touch", "$G/off"], "confirm": "power off?", "stop_engines": true, "danger": true}],
 "groups": [{"group_id": "mode", "title": "Modes", "titles": {"ru": "\u0420\u0435\u0436\u0438\u043c\u044b"}}],
 "busy": ["cat", "$G/busy"]}
JSON
export VERSO_STATION_CONFIG=$G/station.json XDG_STATE_HOME=$G/state
