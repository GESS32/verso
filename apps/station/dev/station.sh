#!/bin/bash
# Station control through a fake driver: status, confirmation, refusals, one change at a time, failures, permissions.
. "$(dirname "$0")/station-common.sh"

start --chat-url http://127.0.0.1:9
verso profile add l --url http://127.0.0.1:8796 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use l >/dev/null
api token station | jq -e '.controllable == false and .engines == [{"engine_id": "chat", "title": "Chat", "kind": "chat",
    "state": "stopped", "preset": null, "presets": [], "detail": null, "stop_confirm": null, "speed": null, "update": null}] and .gpu_others == []' >/dev/null ||
    bad "without a driver"
code 1 verso station start chat --yes; grep -q station_control_unavailable err || bad "control without a driver"
stop
ok "without a driver the configured engines are shown, control is refused"

POLL=1000 start --station-driver driver
grep -q "controlled by its driver" log || bad "no warning about the driver"
verso station status --json | jq -e '.controllable and ([.engines[] | "\(.engine_id) \(.state)"] == ["llm running", "img stopped"])
    and .actions[0].active and .engines[0].speed.tokens == 900 and .engines[0].presets[1].requires_mode == "mode.b"
    and .gpu_others == ["docker: other"]' >/dev/null || bad "status: $(cat out)"
verso station status >out; grep -q "llm        running.*98 tok/s.*big (needs mode.b)" out && grep -q "another process: docker: other" out ||
    bad "status text"
code 3 verso station start img; grep -q "llm is running" err && grep -q -- "--yes" err || bad "confirmation"
code 0 verso station start img --yes --json
jq -e '[.engines[] | select(.state == "running") | .engine_id] == ["img"]' out >/dev/null || bad "the answer is the new state"
grep -q "^start img --yes" state/calls || bad "--yes was not passed"
# The journal of switches records the change: who, what, how long, and the refusal before it.
api admin-token switches >out
jq -e '[.switches[] | select(.target == "img" and .kind == "start")] | length >= 1' out >/dev/null ||
    bad "the switch journal missed the start: $(cat out)"
jq -e '[.switches[] | select(.outcome == "refused")] | length >= 1' out >/dev/null || bad "no refusal in the switch journal"
# The journal narrows with a time window: a window from the future holds nothing, one from long ago holds the changes.
api admin-token "switches?since=$(date -u -d '+1 day' +%Y-%m-%dT%H:%M:%SZ)" >out
jq -e '.switches == []' out >/dev/null || bad "switches since the future: $(cat out)"
api admin-token "switches?since=2000-01-01T00:00:00Z" >out
jq -e '(.switches | length) >= 1' out >/dev/null || bad "switches since 2000: $(cat out)"
# The load of the machine: the driver's own call, the engine marked, the stranger not; the stranger's direct
# connection to the engine keeps `client_of`, and the unseen clients are passed through.
api admin-token load >out
jq -e '(.processes | length) == 2 and .processes[0].engine_id == "llm" and .processes[0].run_id == null and
    .processes[0].vram_bytes == 1073741824 and .processes[1].engine_id == null and .processes[1].client_of == "llm" and
    .other_clients == [{"address": "192.168.0.42", "engine_id": "llm", "connections": 3}]' out >/dev/null ||
    bad "load: $(cat out)"
ok "status with the answer speed, a preset's mode and other GPU holders; a confirmation with exit code 3; a start answers with the new state; the switch journal keeps starts and refusals"

[ "$(api token station/engines/llm/start -o /dev/null -w '%{http_code}' -X POST)" = 403 ] || bad "the client token controls the station"
[ "$(api token station -o /dev/null -w '%{http_code}')" = 200 ] || bad "the client token sees the station"
code 2 verso station start nope --yes; grep -q "unknown engine: nope" err || bad "an unknown engine"
[ "$(api admin-token station/engines/-rf/start -o /dev/null -w '%{http_code}' -X POST)" = 404 ] || bad "an ID like an option"
code 5 verso station action fail; grep -q station_driver_failed err && grep -q "something broke" err || bad "a driver failure"
touch state/busy; code 3 verso station start llm --yes; grep -q station_busy err || bad "a busy station"
rm state/busy
ok "permissions, unknown IDs, a failing driver, a busy station"

echo 2 >state/delay
api admin-token station/engines/llm/start -m 0.5 -X POST -d '{"confirm": true}' >/dev/null || true
[ "$(api admin-token station/engines/img/start -o out -w '%{http_code}' -X POST -d '{"confirm": true}')" = 409 ] &&
    jq -e '.code == "station_busy"' out >/dev/null || bad "two changes at once"
for _ in $(seq 30); do [ "$(cat state/running)" = llm ] && break; sleep 0.1; done
[ "$(cat state/running)" = llm ] || bad "the change stopped with the client"
verso station status --json | jq -e '.engines[0].state == "running"' >/dev/null || bad "a stale reading after the change"
ok "one change at a time; it finishes even if the client leaves"

# /station/stream: the state at once, then only changes — through the server at once, around it within the poll
rm -f state/delay
events() { grep -c '^event: station' stream || true; }
running() { grep '^data:' stream | tail -1 | sed 's/^data: //' | jq -r '[.engines[] | select(.state == "running") | .engine_id] | join(",")'; }
api token station/stream -N >stream & LISTEN=$!
sleep 0.5; [ "$(events)" = 1 ] && [ "$(running)" = llm ] || bad "the stream does not start with the state: $(cat stream)"
sleep 1.2; [ "$(events)" = 1 ] || bad "an event without a change"
api admin-token station/engines/img/start -X POST -d '{"confirm": true}' >/dev/null
sleep 0.3; [ "$(events)" = 2 ] && [ "$(running)" = img ] || bad "a change through the server did not come at once: $(running)"
echo llm >state/running; for _ in $(seq 15); do [ "$(events)" = 3 ] && break; sleep 0.1; done
[ "$(events)" = 3 ] && [ "$(running)" = llm ] || bad "a change around the server did not come: $(running)"
# api runs curl in a subshell: stop curl itself
pkill -P $LISTEN; wait $LISTEN 2>/dev/null || true; sleep 1.2
before=$(grep -c '^status' state/calls); sleep 1.5
[ "$(grep -c '^status' state/calls)" = "$before" ] || bad "the driver is still asked with nobody listening"
ok "the station stream: the state at once, a change through the server at once, around it within a poll, quiet otherwise"

touch state/broken; sleep 1.1; code 5 verso station status; grep -q "cannot read the sensors" err || bad "a broken status"
stop
ok "a driver that cannot read the station is reported"

# The general driver, see station-common.sh
code 0 verso-station-driver check; grep -q "ok, engines: 3, actions: 3" out || bad "general driver: check of good settings"
sed 's/"mode.b"}/"mode.c"}/' g/station.json >g/typo.json
code 1 verso-station-driver check g/typo.json; grep -q 'there is no action `mode.c`' err || bad "general driver: check names a typo"
start --station-driver /src/target/debug/verso-station-driver
verso station status --json | jq -e '[.engines[] | .state] == ["stopped", "stopped", "stopped"] and .gpu_others == []
    and ([.actions[] | select(.active) | .action_id] == ["mode.a"]) and .engines[0].presets[1].requires_mode == "mode.b"' \
    >/dev/null || bad "general driver: status $(cat out)"
# The names come from the station in the client's language; the map of the driver's titles stays out of the answer
RU_A='Режим А' RU_MODES='Режимы' RU_BIG='Большой' RU_YES='Да' RU_ASK='Окна?' RU_STOP='Ответы?'  # cyrillic-ok
api admin-token station -H 'Accept-Language: ru-RU,ru;q=0.8,en;q=0.5' >out
jq -e --arg a "$RU_A" --arg m "$RU_MODES" --arg b "$RU_BIG" \
    '[.actions[] | select(.group == "mode") | .title] == [$a, "Mode B"] and .groups[0].title == $m
        and .engines[0].presets[1].title == $b
        and ([.engines[], .engines[].presets[], .actions[], .groups[]] | map(has("titles")) | any | not)' out >/dev/null ||
    bad "general driver: Russian names: $(cat out)"
api admin-token station -H 'Accept-Language: de' >out
jq -e '.actions[0].title == "Mode A" and .groups[0].title == "Modes"' out >/dev/null ||
    bad "general driver: an unknown language falls back to English"
code 0 verso station start llm --json
jq -e '.engines[0] | .state == "running" and .preset == "small" and .detail == "context 32k" and .speed.tokens == 300' out \
    >/dev/null || bad "general driver: the first preset, its detail and the speed"
code 0 verso station start tts   # off the GPU: nothing to stop
code 3 verso station start img; grep -q "answers of the LLM are cut off" err || bad "general driver: one engine on the GPU"
code 0 verso station start img --yes --json
jq -e '[.engines[] | .state] == ["stopped", "running", "running"]' out >/dev/null || bad "general driver: the GPU changes hands"
ok "general driver: engines from station.json, one on the GPU, the others are stopped only with consent"

code 3 verso station start llm --preset big --yes; grep -q "Big: only in Mode B" err || bad "general driver: a preset's mode"
code 3 verso station action mode.b; grep -q "closes the windows" err || bad "general driver: an action asks"
api admin-token station -H 'Accept-Language: ru' >out
jq -e --arg d "$RU_YES" --arg q "$RU_ASK" '[.actions[] | [.detail, .confirm, .danger]]
    == [[null, null, false], [$d, $q, false], [null, "power off?", true]]
    and ([.actions[] | has("details") or has("confirms")] | any | not)' out >/dev/null || bad "general driver: an action's texts: $(cat out)"
api admin-token station/actions/mode.b -X POST -d '{}' -H 'Accept-Language: ru' >out
jq -e --arg q "$RU_ASK" '.code == "confirmation_required" and .detail == $q' out >/dev/null || bad "general driver: a question in Russian: $(cat out)"
code 0 verso station action mode.b --yes
code 0 verso station start llm --preset big --yes --json
jq -e '.engines[0].preset == "big" and .engines[1].state == "stopped"' out >/dev/null || bad "general driver: the mode lets the preset in"
code 3 verso station start llm --preset small; grep -q "answers of the LLM are cut off" err || bad "general driver: a preset switch asks"
for change in engines/llm/stop engines/img/start; do
    api admin-token "station/$change" -X POST -d '{}' -H 'Accept-Language: ru' >out
    jq -e --arg q "$RU_STOP" '.code == "confirmation_required" and .detail == $q' out >/dev/null ||
        bad "general driver: what a stop cuts off, in Russian ($change): $(cat out)"
done
echo "the task queue is running" >g/busy; sleep 0.3
code 3 verso station stop llm --yes; grep -q "the task queue is running" err || bad "general driver: a busy station"
rm g/busy; sleep 0.3
code 0 verso station action poweroff --yes --json
[ -e g/off ] && jq -e '[.engines[] | .state] == ["stopped", "stopped", "stopped"]' out >/dev/null ||
    bad "general driver: power off stops the engines first"
code 2 verso station start nope --yes; grep -q "unknown engine: nope" err || bad "general driver: an unknown engine"
stop
ok "general driver: modes of presets, confirmed actions, a busy station, power off"

# Engines added through the server: the driver declares the forms and writes the commands, beside the owner's settings.
# A fake docker: a file stands for the containers of the project.
mkdir g/bin g/my; echo '{}' >g/my/compose.yaml; before=$(sha256sum g/station.json)
cat >g/bin/docker <<SH
#!/bin/sh
case "\$*" in
"compose -f $G/my/compose.yaml config --services") echo web; echo db ;;
"compose -f $G/my/compose.yaml up -d web") touch $G/my/up ;;
"compose -f $G/my/compose.yaml stop web") rm -f $G/my/up ;;
"ps -q --filter label=com.docker.compose.project.working_dir=$G/my --filter label=com.docker.compose.service=web")
    [ ! -e $G/my/up ] || echo 0123 ;;
*) echo "unexpected: \$*" >&2; exit 1 ;;
esac
SH
chmod +x g/bin/docker; PATH="$G/bin:$PATH" start --station-driver /src/target/debug/verso-station-driver
api admin-token admin/engine-templates >out
jq -e '[.templates[] | select(.template_id == "compose") | .fields[] | select(.required) | .field_id] == ["title", "file"]' out \
    >/dev/null || bad "added engines: templates $(cat out)"
[ "$(api token admin/engine-templates -o /dev/null -w '%{http_code}')" = 403 ] || bad "added engines: a client sees the forms"
add() { api "${TOKEN:-admin-token}" admin/engines -o out -w '%{http_code}' -X POST -d "{\"template_id\": \"compose\", \"values\": $1}"; }
[ "$(TOKEN=token add '{}')" = 403 ] || bad "added engines: a client adds"
refused() { [ "$(add "$1")" = 409 ] && jq -e --arg d "$2" '.code == "engine_refused" and .detail == $d' out >/dev/null || bad "added engines: $2"; }
refused '{"title": "Mine"}' "file: Fill in this field"
refused "{\"title\": \"Mine\", \"file\": \"$G/nope.yaml\"}" "file: There is no such file"
refused "{\"title\": \"Mine\", \"file\": \"$G/my/compose.yaml\", \"service\": \"x\"}" "service: There is no such service in the file"
[ ! -e g/station-engines.json ] || bad "added engines: a refusal wrote the file"
MINE="{\"title\": \"Images\", \"file\": \"$G/my/compose.yaml\", \"service\": \"web\", \"kind\": \"images\"}"
[ "$(add "$MINE")" = 200 ] && jq -e '[.engines[] | [.engine_id, .removable, .state]]
    == [["llm", null, "stopped"], ["img", null, "stopped"], ["tts", null, "stopped"], ["images-2", true, "stopped"]]' out >/dev/null ||
    bad "added engines: the answer $(cat out)"
[ "$(sha256sum g/station.json)" = "$before" ] || bad "added engines: the owner's settings were changed"
PATH="$G/bin:$PATH" code 0 verso-station-driver check; grep -q "engines: 4" out || bad "added engines: check"
code 0 verso station start images-2 --json; jq -e '.engines[3].state == "running"' out >/dev/null || bad "added engines: a start"
del() { api admin-token "admin/engines/$1" -o out -w '%{http_code}' -X DELETE; }
[ "$(del images-2)" = 409 ] && grep -q "stop it first" out || bad "added engines: a running one is removed"
[ "$(del llm)" = 409 ] && grep -q "remove it there" out || bad "added engines: the owner's engine is removed"
[ "$(del nope)" = 404 ] || bad "added engines: an unknown one is removed"
code 0 verso station stop images-2 --yes
[ "$(del images-2)" = 200 ] && jq -e '.engines | length == 3' out >/dev/null || bad "added engines: a removal"
[ -e g/my/compose.yaml ] || bad "added engines: the removal touched the project"
code 0 verso station add comfyui folder="$G/my" port=8190; [ ! -e g/my/up ] || bad "ComfyUI in containers: started by being added"
jq -e --arg f "$G/my/compose.yaml" '.engines[0] | .kind == "images" and .ready == "http://127.0.0.1:8190/system_stats"
    and .start == ["docker", "compose", "-f", $f, "up", "-d"] and .update == null' g/station-engines.json >/dev/null ||
    bad "ComfyUI in containers: $(cat g/station-engines.json)"
code 1 verso station add comfyui folder="$G/my" options=--lowvram; grep -q "options: Set this in the Compose file" err ||
    bad "ComfyUI in containers: options that would be lost"
code 0 verso station remove comfyui
stop
ok "engines are added from the driver's forms and removed; the owner's settings and the project stay as they are"

# Strata by its form. A fake one in ~/.local/bin, out of the PATH as for a service, with a server for its /v1/status.
# The presets come from Strata itself: a new one needs no other step.
mkdir -p s/home/.local/bin s/bin s/run s/www/v1; S=$T/s; echo '{}' >s/station.json; echo '[]' >s/presets; echo '[]' >s/running
printf '#!/bin/sh\nwhile [ "$1" != -- ]; do shift; done; shift; exec "$@"\n' >s/bin/systemd-run
cat >s/home/.local/bin/strata <<SH
#!/bin/sh
echo "\$*" >>$S/calls
case "\$*" in
"launch --list-presets --output json") echo "a note"; echo "{\"ok\": true, \"presets\": \$(cat $S/presets)}" ;;
"launch --status --output json") echo "{\"ok\": true, \"running\": \$(cat $S/running)}" ;;
"launch --preset broken --yes --no-tui") echo "strata: not enough memory" >&2; exit 5 ;;
"launch --preset "*" --yes --no-tui")
    echo "[{\"name\": \"\$3\", \"state\": \"ready\", \"port\": 8795, \"url\": \"http://127.0.0.1:8795\"}]" >$S/running ;;
"launch --stop") echo '[]' >$S/running ;;
"--version") echo "strata \$(cat $S/version) (build x)" ;;
"update --check --output json")
    [ ! -e $S/offline ] || { rm $S/offline; echo '{"ok": false, "error": {"code": 6, "message": "no internet"}}'; exit 6; }
    st=available; [ "\$(cat $S/version)" != "\$(cat $S/feed)" ] || st=current
    echo "{\"ok\": true, \"app\": {\"offered\": \"\$(cat $S/feed)\"}, \"control\": {\"status\": \"\$st\", \"installed\": \"1\", \"offered\": \"2\"},
        \"engine\": {\"status\": \"current\"}}" | tr -d '\n' ;;
"update --yes --output json"*)
    case "\$*" in *--stop-model) echo '[]' >$S/running ;; *) grep -q name $S/running && exit 7 ;; esac
    [ ! -e $S/bad ] || { echo '{"ok": false, "results": [{"error": "the test start failed"}]}'; exit 6; }
    cat $S/feed >$S/version; echo '{"ok": true, "results": []}' ;;
*) echo "unexpected: \$*" >&2; exit 1 ;;
esac
SH
chmod +x s/bin/systemd-run s/home/.local/bin/strata; echo 0.1 >s/version; echo 0.2 >s/feed
echo '{"last_timings": {"cache_n": 100, "prompt_n": 50, "predicted_n": 300, "predicted_per_second": 97.8}}' >s/www/v1/status
python3 -m http.server 8795 --bind 127.0.0.1 --directory s/www >/dev/null 2>&1 & WWW=$!
HOME=$S/home PATH=$S/bin:$PATH XDG_RUNTIME_DIR=$S/run XDG_STATE_HOME=$S/state VERSO_STATION_CONFIG=$S/station.json \
    VERSO_UPDATE_TICK_MS=300 start --station-driver /src/target/debug/verso-station-driver
api admin-token admin/engine-templates | jq -e '[.templates[] | select(.template_id == "strata") | .fields[].field_id] == ["title"]' \
    >/dev/null || bad "strata: no form"
add() { api admin-token admin/engines -o out -w '%{http_code}' -X POST -d '{"template_id": "strata", "values": {}}'; }
[ "$(add)" = 409 ] && grep -q "title: Strata has no saved presets" out || bad "strata: added without presets"
SAVED='{"name": "Small 32K", "model": "Q4", "context": 32768, "port": 8795, "access": "local"}, {"name": "Broken"}'
echo "[$SAVED]" >s/presets
[ "$(add)" = 200 ] && jq -e '.engines == [.engines[0]] and (.engines[0] | [.engine_id, .kind, .state, .removable] == ["strata", "chat", "stopped", true]
    and [.presets[] | [.preset_id, .title, .detail]] == [["small-32k", "Small 32K", "Q4 · 32K · port 8795"], ["broken", "Broken", null]])' \
    out >/dev/null || bad "strata: the answer $(cat out)"
[ "$(add)" = 409 ] && grep -q "Strata is already on this station" out || bad "strata: added twice"
code 0 verso station start strata --json
jq -e '.engines[0] | .state == "running" and .preset == "small-32k" and .detail == "Q4 · 32K · port 8795"
    and .speed.tokens_per_second == 97.8 and .speed.prompt_tokens == 150' out >/dev/null || bad "strata: a start: $(cat out)"
echo "[{\"name\": \"New\"}, $SAVED]" >s/presets
code 3 verso station start strata --preset new
[ "$(grep -c -- --stop s/calls)" = 0 ] || bad "strata: stopped without consent"
code 0 verso station start strata --preset new --yes --json
jq -e '.engines[0] | .preset == "new" and (.presets | length) == 3' out >/dev/null || bad "strata: a new preset: $(cat out)"
code 5 verso station start strata --preset broken --yes; grep -q "not enough memory" err || bad "strata: why it did not start"
code 0 verso station start strata --preset new
# its updates: found, installed with consent, the preset is back, also when the update failed; then by themselves
code 2 verso station update --yes; code 2 verso station update strata --check --yes
touch s/offline; code 0 verso station update strata --check
grep -q "^Strata 0.1: there is 0.2 (Control 1 -> 2). Install it: verso station update strata$" out || bad "strata: the check: $(cat out)"
[ ! -e s/offline ] || bad "strata: the check did not ask"
verso station status | grep -q "^new version of Strata: 0.2 " || bad "strata: the status is silent about a new version"
code 3 verso station update strata; ! grep -q "^update --yes" s/calls || bad "strata: updated without consent"
code 0 verso station update strata --yes --json
jq -e '.engines[0] | [.state, .preset, .update.current, .update.available] == ["running", "new", "0.2", null]' out >/dev/null ||
    bad "strata: a running model after the update: $(cat out)"
code 0 verso station update strata --check; grep -q "^Strata 0.2 is up to date$" out || bad "strata: up to date: $(cat out)"
echo 0.3 >s/feed; touch s/bad; code 5 verso station update strata --yes; grep -q "the test start failed" err || bad "strata: why no update"
verso station status --json | jq -e '.engines[0] | [.state, .preset, .update.current] == ["running", "new", "0.2"]' >/dev/null ||
    bad "strata: a failed update left the model stopped"
rm s/bad; code 0 verso station stop strata --yes
code 0 verso station auto-update; grep -q "are off" out || bad "strata: automatic updates are not off by default"
code 0 verso station auto-update on --json; jq -e '.auto and .check_hours == 6' out >/dev/null || bad "strata: turned on: $(cat out)"
for _ in $(seq 50); do [ "$(cat s/version)" = 0.3 ] && break; sleep 0.2; done
[ "$(cat s/version)" = 0.3 ] || bad "strata: no automatic update"
for _ in $(seq 50); do verso station update strata --check >out 2>err && break; sleep 0.2; done
[ "$(tail -1 s/calls)" != "launch --preset new --yes --no-tui" ] && [ "$(cat s/running)" = '[]' ] || bad "strata: a stopped model was started"
code 0 verso station auto-update off; grep -q "are off" out || bad "strata: turned off"
code 0 verso station start strata --preset new
code 0 verso station stop strata --yes --json; jq -e '.engines[0].state == "stopped"' out >/dev/null || bad "strata: a stop"
[ "$(api admin-token admin/engines/strata -o out -w '%{http_code}' -X DELETE)" = 200 ] || bad "strata: a removal"
[ -z "$(ls s/state/verso/station)" ] || bad "strata: left behind: $(ls s/state/verso/station)"
stop; kill $WWW
ok "Strata: added by its form, its own presets, the speed, a switch with consent, the reason of a failed start, its updates by hand and by themselves"

# Engine updates: the driver checks and installs (update_check, update), the server decides when (/admin/updates)
mkdir u; U=$T/u; echo small >u/llm
echo '{"current": "1.0", "available": "1.1"}' >u/check
cat >u/station.json <<JSON
{"engines": [
  {"engine_id": "llm", "title": "LLM", "kind": "chat", "up": ["test", "-e", "$U/llm"],
   "start": ["sh", "-c", "echo \$VERSO_PRESET >$U/llm"], "stop": ["rm", "-f", "$U/llm"], "preset": ["cat", "$U/llm"],
   "presets": [{"preset_id": "small", "title": "Small"}],
   "update_check": ["cat", "$U/check"],
   "update": ["sh", "-c", "echo \"\$VERSO_ENGINE_RUNNING \$VERSO_PRESET\" >>$U/updated; v=\$(jq -r .available $U/check); echo \"{\\\\\"current\\\\\": \\\\\"\$v\\\\\", \\\\\"available\\\\\": null}\" >$U/check"]},
  {"engine_id": "img", "title": "Images", "kind": "images", "up": ["test", "-e", "$U/img"],
   "start": ["touch", "$U/img"], "stop": ["rm", "-f", "$U/img"]}],
 "busy": ["cat", "$U/busy"]}
JSON
python3 - <<'PY' & CHAT=$!
import http.server, time
class Chat(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"])); time.sleep(3)
        self.send_response(200); self.end_headers(); self.wfile.write(b'{"done": true}')
    def log_message(self, *a): pass
http.server.ThreadingHTTPServer(("127.0.0.1", 8813), Chat).serve_forever()
PY
VERSO_STATION_CONFIG=$U/station.json XDG_STATE_HOME=$U/state VERSO_UPDATE_TICK_MS=300 \
    start --chat-url http://127.0.0.1:8813 --station-driver /src/target/debug/verso-station-driver
api admin-token station >out
jq -e '.engines[0].update == {"current": null, "available": null, "checked_at": null, "detail": null}
    and .engines[1].update == null' out >/dev/null || bad "updates: an unchecked engine: $(cat out)"
api admin-token station/engines/llm/update-check -X POST >out
jq -e '.engines[0].update | .current == "1.0" and .available == "1.1" and (.checked_at | length) > 0' out >/dev/null ||
    bad "updates: the check: $(cat out)"
[ "$(api admin-token station/engines/img/update-check -o /dev/null -w '%{http_code}' -X POST)" = 404 ] ||
    bad "updates: an engine the station does not update"
[ "$(api admin-token station/engines/llm/update -o out -w '%{http_code}' -X POST)" = 409 ] &&
    jq -e '.code == "confirmation_required"' out >/dev/null || bad "updates: a running engine restarts only with consent"
api admin-token station/engines/llm/update -X POST -d '{"confirm": true}' >out
jq -e '.engines[0] | .state == "running" and .update.current == "1.1" and .update.available == null' out >/dev/null ||
    bad "updates: after the update: $(cat out)"
[ "$(cat u/updated)" = "1 small" ] || bad "updates: the update did not learn the running preset: $(cat u/updated)"
api admin-token switches >out
jq -e '[.switches[] | select(.kind == "update" and .target == "llm" and .outcome == "ok")] | length == 1' out >/dev/null ||
    bad "updates: the journal of switches: $(cat out)"
ok "updates: the check is kept for the status, a running engine is updated with consent and its preset, the journal records it"

[ "$(api token admin/updates -o /dev/null -w '%{http_code}')" = 403 ] || bad "updates: a device reads the policy"
api admin-token admin/updates | jq -e '. == {"auto": false, "check_hours": 6, "idle_minutes": 30, "manual": []}' >/dev/null ||
    bad "updates: the default policy"
[ "$(api admin-token admin/updates -o /dev/null -w '%{http_code}' -X PATCH -d '{"auto": true}')" = 400 ] ||
    bad "updates: a partial policy"
[ "$(api admin-token admin/updates -o /dev/null -w '%{http_code}' -X PATCH \
    -d '{"auto": true, "check_hours": 9000, "idle_minutes": 0}')" = 422 ] || bad "updates: a policy out of range"
[ "$(api admin-token admin/updates -o /dev/null -w '%{http_code}' -X PATCH \
    -d '{"auto": true, "check_hours": 6, "idle_minutes": 0, "manual": ["--yes"]}')" = 422 ] || bad "updates: a bad engine ID"
# the chat answers for longer than the quiet the policy asks for: the update waits for the end of the answer
echo '{"current": "1.1", "available": "1.2"}' >u/check
api admin-token station/engines/llm/update-check -X POST >/dev/null
api token ../../v1/chat/completions -X POST -d '{"model": "m", "messages": []}' >answer & ANSWER=$!; sleep 0.3
api admin-token admin/updates -X PATCH -d '{"auto": true, "check_hours": 6, "idle_minutes": 0}' >/dev/null
sleep 1.5; [ "$(wc -l <u/updated)" = 1 ] || bad "updates: an automatic update in the middle of an answer"
grep -q "llm 1.2 waits: the chat is answering" log || bad "updates: no word that the chat holds the update"
api admin-token admin/updates -X PATCH -d '{"auto": false, "check_hours": 6, "idle_minutes": 0}' >/dev/null
wait $ANSWER; grep -q 'done' answer || bad "updates: the answer was cut: $(cat answer)"
kill $CHAT
# a new version, a busy station: the automatic update waits, then goes once the station is idle
echo '{"current": "1.1", "available": "1.2"}' >u/check
api admin-token station/engines/llm/update-check -X POST >/dev/null
echo "the queue holds the GPU" >u/busy
api admin-token admin/updates -X PATCH -d '{"auto": true, "check_hours": 6, "idle_minutes": 0}' >/dev/null
sleep 1.5; [ "$(wc -l <u/updated)" = 1 ] || bad "updates: an automatic update while the station is busy"
grep -q "llm 1.2 waits: the queue holds the GPU" log || bad "updates: no word why the update waits"
rm u/busy
for _ in $(seq 30); do [ "$(wc -l <u/updated)" = 2 ] && break; sleep 0.2; done
[ "$(wc -l <u/updated)" = 2 ] || bad "updates: the automatic update did not come once idle"
# The driver's line in u/updated comes first; the server journals the switch once the driver has exited, so wait for the row.
upd_row() { jq -e '[.switches[] | select(.kind == "update" and .actor == "updater" and .target == "llm")] | length == 1' out >/dev/null; }
for _ in $(seq 30); do api admin-token switches >out; upd_row && break; sleep 0.2; done
upd_row || bad "updates: the automatic update in the journal: $(cat out)"
sleep 1; [ "$(wc -l <u/updated)" = 2 ] || bad "updates: an update installed twice"
# an engine left out of the automatic updates waits for the user, and goes once it is back in
api admin-token admin/updates -X PATCH -d '{"auto": true, "check_hours": 6, "idle_minutes": 0, "manual": ["llm"]}' |
    jq -e '.manual == ["llm"]' >/dev/null || bad "updates: the policy names the manual engines"
echo '{"current": "1.2", "available": "1.3"}' >u/check
api admin-token station/engines/llm/update-check -X POST >out
sleep 1.5; [ "$(wc -l <u/updated)" = 2 ] || bad "updates: a manual engine was updated by itself"
jq -e '.engines[0].update.available == "1.3"' out >/dev/null || bad "updates: a manual engine is still checked"
api admin-token admin/updates -X PATCH -d '{"auto": true, "check_hours": 6, "idle_minutes": 0}' >/dev/null
for _ in $(seq 30); do [ "$(wc -l <u/updated)" = 3 ] && break; sleep 0.2; done
[ "$(wc -l <u/updated)" = 3 ] || bad "updates: the engine is automatic again"
stop
ok "updates: the policy is the local administrator's; an automatic update waits for an idle station and goes once, a manual engine is left alone"
