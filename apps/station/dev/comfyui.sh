#!/bin/bash
# ComfyUI tools in front of a fake ComfyUI: runs wait for it and explain why, the others go ahead; input, images,
# cancellation and its errors.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_CHAT_URL VERSO_COMFYUI_URL; T=$(mktemp -d); cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
export VERSO_CONFIG="$T/c.json"
bad() { echo "FAIL: comfyui: $1"; cat out log comfy.log 2>/dev/null; exit 1; }
ok() { echo "ok  comfyui: $1"; }
view() { verso runs view "$1" --json >out; jq -r "$2" out; }
until_is() { for _ in $(seq 100); do [ "$(view "$1" "$2")" = "$3" ] && return; sleep 0.2; done; bad "$1: $2 is not $3"; }

cat >comfy.py <<'PY'
import email, email.policy, http.server, json, os, sys, time, urllib.parse
log = open("comfy.log", "a", buffering=1)
prompts, started, deleted, owners = {}, {}, set(), {}
def lasts(i): return 4 if prompts[i] == "long" else 1
def item(i): return [int(i[1:]), i, {}, {"client_id": owners[i]}, []]
class Comfy(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def answer(self, body, status=200, raw=None):
        data = raw if raw is not None else json.dumps(body).encode()
        self.send_response(status); self.send_header("Content-Length", str(len(data))); self.end_headers(); self.wfile.write(data)
    def body(self):
        return self.rfile.read(int(self.headers["Content-Length"]))
    def do_GET(self):
        if os.path.exists("frozen"): time.sleep(120)   # hangs with the connection open
        url = urllib.parse.urlparse(self.path); q = dict(urllib.parse.parse_qsl(url.query))
        if url.path == "/system_stats":
            return self.answer({"system": {}})
        if url.path == "/queue":
            # "lost": a restarted ComfyUI that forgot the workflow — neither in the queue nor in the history
            busy = [i for i in prompts if i not in deleted and prompts[i] != "lost" and (prompts[i] in ("slow", "late", "freeze") or time.time() - started[i] < lasts(i))]
            return self.answer({"queue_running": [item(i) for i in busy]})
        if url.path == "/view":
            log.write(f"view {q['subfolder']}/{q['filename']} {q['type']}\n")
            return self.answer(None, raw=b"PNG " + q["filename"].encode())
        if url.path == "/history":
            return self.answer({i: e for i in list(prompts)[-int(q["max_items"]):] for e in self.entry(i).values()})
        self.answer(self.entry(url.path.removeprefix("/history/")))
    def entry(self, id):
        text = prompts.get(id)
        if text is None or time.time() - started[id] < lasts(id) or text in ("slow", "lost", "late", "freeze"):
            return {}
        if text == "boom":
            status = {"status_str": "error", "messages": [["execution_error", {"exception_message": "out of memory\n"}]]}
            return {id: {"prompt": item(id), "status": status, "outputs": {}}}
        images = [{"filename": "fox_00001_.png", "subfolder": "verso", "type": "output"}, {"filename": "p.png", "subfolder": "", "type": "temp"}]
        return {id: {"prompt": item(id), "status": {"status_str": "success", "messages": []}, "outputs": {"10": {"images": images}, "11": {"images": images[:1]},
                "12": {"gifs": [{"filename": "clip.mp4", "subfolder": "verso", "type": "output"}], "text": ["a note"]}}}}
    def do_POST(self):
        if os.path.exists("frozen"): time.sleep(120)
        data = self.body()
        if self.path == "/upload/image":
            form = email.message_from_bytes(b"Content-Type: " + self.headers["Content-Type"].encode() + b"\r\n\r\n" + data, policy=email.policy.default)
            part = next(p for p in form.iter_parts() if p.get_filename())
            log.write(f"upload {part.get_filename()} {part.get_content()!r}\n")
            return self.answer({"name": part.get_filename(), "subfolder": "", "type": "input"})
        body = json.loads(data)
        if self.path == "/prompt":
            nodes = body["prompt"]; text = nodes["5"]["inputs"]["text"]
            log.write(f"prompt {json.dumps(nodes, sort_keys=True)}\n")
            if text == "hang":   # accepts the connection and never answers
                time.sleep(120)
            if text == "invalid":
                error = {"error": {"message": "Prompt outputs failed validation"}, "node_errors": {"5": {"errors": [{"message": "Value not in list", "details": "sampler"}]}}}
                return self.answer(error, 400)
            id = f"p{len(prompts)}"; prompts[id] = text; started[id] = time.time(); owners[id] = body["client_id"]
            if text == "late":   # at work on it, but the answer does not come
                time.sleep(120)
            return self.answer({"prompt_id": id, "number": 0})
        if self.path == "/interrupt":
            log.write(f"interrupt {body.get('prompt_id')}\n")
        if self.path == "/queue":
            deleted.update(body["delete"]); log.write(f"delete {body['delete']}\n")
        self.answer({})
http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Comfy).serve_forever()
PY

mkdir image echo
cat >image/verso.json <<'JSON'
{"schema_version": 1, "id": "test/image", "version": "1.0.0", "title": "Image", "summary": "s",
 "input": [{"name": "prompt", "type": "string", "required": true}, {"name": "photo", "type": "file"},
           {"name": "steps", "type": "integer", "default": 8}],
 "settings": [{"name": "model", "type": "string", "default": "base.safetensors"}],
 "executor": {"type": "comfyui", "workflow": "workflow.json", "settings": {"model": "1.unet_name"},
              "inputs": {"prompt": "5.text", "photo": "12.image", "steps": "8.steps"}, "random": ["8.seed"]}}
JSON
cat >image/workflow.json <<'JSON'
{"prompt": {"1": {"class_type": "UNETLoader", "inputs": {"unet_name": "x.safetensors"}},
            "5": {"class_type": "CLIPTextEncode", "inputs": {"text": "x"}},
            "8": {"class_type": "KSampler", "inputs": {"seed": 42, "steps": 4, "model": ["1", 0]}},
            "12": {"class_type": "LoadImage", "inputs": {"image": "none.png"}}}}
JSON
cat >echo/verso.json <<'JSON'
{"schema_version": 1, "id": "test/echo", "version": "1.0.0", "title": "Echo", "summary": "s",
 "executor": {"type": "process", "command": "sh", "args": ["-c", "echo done >\"$0/done.txt\"", "{output}"]}}
JSON

serve() {
    verso-station --listen 127.0.0.1:8792 --data-dir data --tool-isolation off \
        --comfyui-url http://127.0.0.1:8797/ 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8792/health >/dev/null && break; sleep 0.1; done
}
serve
verso profile add l --url http://127.0.0.1:8792 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use l >/dev/null
for tool in image echo; do verso tools install $tool >/dev/null 2>&1; verso tools activate test/$tool --version 1.0.0 >/dev/null; done
verso tools settings test/image model=mine.safetensors >/dev/null
echo photo-bytes >photo.png
FOX=$(echo '{"prompt": "a fox"}' | verso runs create test/image --input - --file photo=photo.png 2>/dev/null)
ECHO=$(verso runs create test/echo --input <(echo '{}'))
verso runs wait "$ECHO" --timeout 20s >/dev/null 2>&1 || bad "a run behind a waiting one did not go ahead"
until_is "$FOX" '.status + " " + .wait_reason' "queued engine_unavailable"
ok "while ComfyUI is stopped its runs wait, explain why, and let the others go ahead"

python3 comfy.py 8797 &
verso runs wait "$FOX" --timeout 30s --json >out 2>/dev/null || bad "the run did not finish"
[ "$(jq -r '[.artifacts[].name] | join(" ")' out)" = "00-fox_00001_.png 01-fox_00001_.png 02-clip.mp4" ] || bad "artifacts"
verso artifacts download "$(jq -r '.artifacts[0].artifact_id' out)" --output fox.png >/dev/null
[ "$(cat fox.png)" = "PNG fox_00001_.png" ] && grep -q "view verso/fox_00001_.png output" comfy.log || bad "image content"
grep -q "upload verso-upl_[0-9a-f]* 'photo-bytes" comfy.log || bad "the photo was not uploaded"
P=$(grep '^prompt' comfy.log | head -1 | cut -d' ' -f2-)
[ "$(jq -r '.["5"].inputs.text' <<<"$P")" = "a fox" ] && [ "$(jq -r '.["8"].inputs.steps' <<<"$P")" = 8 ] || bad "input: $P"
[ "$(jq -r '.["1"].inputs.unet_name' <<<"$P")" = mine.safetensors ] || bad "setting: $P"
[[ "$(jq -r '.["12"].inputs.image' <<<"$P")" == verso-upl_* ]] && [ "$(jq -r '.["8"].inputs.model[0]' <<<"$P")" = 1 ] || bad "file: $P"
SEED=$(jq '.["8"].inputs.seed' <<<"$P"); [ "$SEED" != 42 ] || bad "the seed was not random"
ok "the workflow gets the input, a setting, the photo and a random seed; saved pictures and video become results, previews do not"

SLOW=$(echo '{"prompt": "slow"}' | verso runs create test/image --input -)
until_is "$SLOW" .status running
verso runs cancel "$SLOW" >/dev/null; until_is "$SLOW" .status cancelled
grep -q "interrupt p1" comfy.log && grep -q "delete \['p1'\]" comfy.log || bad "cancel did not reach ComfyUI"
BOOM=$(echo '{"prompt": "boom"}' | verso runs create test/image --input -)
until_is "$BOOM" .status failed; [ "$(view "$BOOM" .error.message)" = "The workflow failed: out of memory" ] || bad "an error"
INVALID=$(echo '{"prompt": "invalid"}' | verso runs create test/image --input -)
until_is "$INVALID" .status failed
grep -q "refused the workflow: Prompt outputs failed validation; Value not in list: sampler" out || bad "a refusal"
ok "cancel interrupts the workflow in ComfyUI; its errors and refusals are explained"
LOST=$(echo '{"prompt": "lost"}' | verso runs create test/image --input -)
until_is "$LOST" .status failed; [ "$(view "$LOST" .error.code)" = tool_unavailable ] || bad "a lost workflow"
HANG=$(echo '{"prompt": "hang"}' | verso runs create test/image --input -)
until_is "$HANG" .status running
verso runs cancel "$HANG" >/dev/null; until_is "$HANG" .status cancelled
LATE=$(echo '{"prompt": "late"}' | verso runs create test/image --input -)
for _ in $(seq 50); do grep -q '^prompt.*"text": "late"' comfy.log && break; sleep 0.1; done
ID=p$(curl -s '127.0.0.1:8797/queue' | jq -r '.queue_running[-1][0]')
verso runs cancel "$LATE" >/dev/null; until_is "$LATE" .status cancelled
grep -q "interrupt $ID" comfy.log && grep -q "delete \['$ID'\]" comfy.log || bad "a workflow without an answer goes on in ComfyUI"
FREEZE=$(echo '{"prompt": "freeze"}' | verso runs create test/image --input -)
for _ in $(seq 50); do grep -q '^prompt.*"text": "freeze"' comfy.log && break; sleep 0.1; done; sleep 0.5
touch frozen; verso runs cancel "$FREEZE" >/dev/null; until_is "$FREEZE" .status cancelled; rm frozen
ID=$(curl -s 127.0.0.1:8797/queue | jq -r '.queue_running[-1][1]')
curl -s 127.0.0.1:8797/queue -d "{\"delete\": [\"$ID\"]}" >/dev/null   # nobody else would end it here
grep -q "run $FREEZE: ComfyUI does not answer" log || bad "a frozen ComfyUI is not told of"
ok "a workflow forgotten by a restarted ComfyUI fails; a hung ComfyUI does not block cancelling, and one that took the workflow without an answer gives it up"
# As a step of a pipeline the forgotten workflow is queued again; the one that failed in ComfyUI is not.
PIPE=$(echo '{"steps": [{"id": "lost", "tool_id": "test/image", "input": {"prompt": "lost"}},
    {"id": "boom", "tool_id": "test/image", "input": {"prompt": "boom"}}]}' | verso pipelines create -)
again() { verso pipelines view "$PIPE" --json >out; jq -r '[.nodes[].run | "\(.status) \(.wait_reason) \(.retries // 0)"] | join(", ")' out; }
for _ in $(seq 100); do [ "$(again)" = "queued retrying 1, failed null 0" ] && break; sleep 0.2; done
[ "$(again)" = "queued retrying 1, failed null 0" ] || bad "a step ComfyUI forgot: $(again)"
verso pipelines cancel "$PIPE" >/dev/null
ok "a pipeline step ComfyUI forgot is queued again, one that failed there is not"

# A restart of the server leaves ComfyUI at work: the step goes on with its workflow, or takes it finished.
down() { kill $SERVER; wait $SERVER 2>/dev/null || true; }
queued() { grep -c "^prompt.*\"text\": \"$1\"" comfy.log || true; }
step() { echo "{\"steps\": [{\"id\": \"img\", \"tool_id\": \"test/image\", \"input\": {\"prompt\": \"$1\"}}]}" | verso pipelines create -; }
sent() { for _ in $(seq 50); do [ "$(queued "$1")" = 1 ] && return; sleep 0.1; done; bad "$1 did not reach ComfyUI"; }
once() {  # PIPELINE PROMPT
    verso pipelines wait "$1" --timeout 30s >/dev/null 2>&1 || bad "the step $2 after a restart"
    [ "$(queued "$2")" = 1 ] || bad "$2 was queued in ComfyUI $(queued "$2") times"
    verso pipelines view "$1" --json | jq -e '.nodes[0].run | .retries == 1 and (.artifacts | length) == 3' >/dev/null || bad "the step $2"
    grep -q "goes on with its workflow in ComfyUI" log || bad "the log of the step $2"
}
P=$(step long); sent long; down; serve; once "$P" long
P=$(step short); sent short; down; sleep 1.2; serve; once "$P" short
ok "a step interrupted by a restart takes its workflow, still running or finished, and does not queue another"
# A run of its own is over after a restart, and so is one being cancelled: ComfyUI drops only their workflows.
ALONE=$(echo '{"prompt": "slow"}' | verso runs create test/image --input -)
for _ in $(seq 50); do [ "$(queued slow)" = 2 ] && break; sleep 0.1; done
ID=p$(($(curl -s '127.0.0.1:8797/queue' | jq -r '.queue_running[-1][0]')))
curl -s 127.0.0.1:8797/prompt -d '{"client_id": "someone", "prompt": {"5": {"inputs": {"text": "slow"}}}}' >/dev/null
down; serve; until_is "$ALONE" .error.code execution_interrupted
for _ in $(seq 50); do grep -q "delete \['$ID'\]" comfy.log && break; sleep 0.1; done
grep -q "interrupt $ID" comfy.log && grep -q "delete \['$ID'\]" comfy.log || bad "the workflow of an interrupted run stays in ComfyUI"
[ "$(curl -s '127.0.0.1:8797/queue' | jq -c '[.queue_running[][3].client_id]')" = '["someone"]' ] || bad "the queue: $(curl -s 127.0.0.1:8797/queue)"
ok "the workflow of a run that a restart ended is taken out of ComfyUI, the work of others stays"
down

verso-station --listen 127.0.0.1:8792 --data-dir data --tool-isolation off 2>log & SERVER=$!
for _ in $(seq 50); do curl -fs 127.0.0.1:8792/health >/dev/null && break; sleep 0.1; done
verso tools list --json >out; [ "$(jq -r '.tools[] | select(.tool_id == "test/image") | .unavailable_reason' out)" = \
    "the station has no ComfyUI: add it as an engine, or see --comfyui-url" ] || bad "a ComfyUI tool on a server without ComfyUI"
ok "without --comfyui-url its tools are unavailable and say why"

# ComfyUI as an engine of the station, by its form: a Git checkout in a folder, with an environment and fake systemd. The
# server finds its address by itself.
kill $SERVER; wait $SERVER 2>/dev/null || true
H=$T/home; C=$H/ComfyUI; mkdir -p bin "$C/.venv/bin" up
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com
cat >bin/systemd-run <<SH
#!/bin/bash
for a in "\$@"; do case \$a in --unit=*) u=\${a#*=} ;; --working-directory=*) d=\${a#*=} ;; --) break ;; esac; done
while [ "\$1" != -- ]; do shift; done; shift
cd "\$d"; echo "\$*" >>$T/starts; setsid "\$@" >>$T/unit.log 2>&1 & echo \$! >$T/up/\$u
SH
cat >bin/systemctl <<SH
#!/bin/bash
case "\$*" in
"--user is-active -q "*) kill -0 "\$(cat $T/up/\$4 2>/dev/null)" 2>/dev/null ;;
"--user stop "*) p=\$(cat $T/up/\$3 2>/dev/null) || exit 0; kill \$p; while kill -0 \$p 2>/dev/null; do sleep 0.1; done; rm $T/up/\$3 ;;
*) echo "unexpected: \$*" >&2; exit 1 ;;
esac
SH
cat >"$C/.venv/bin/python" <<SH
#!/bin/bash
case "\$1 \$2" in
"-c import importlib.util"*) [ ! -e $T/no-torch ] ;;
"-c import importlib.meta"*) echo torch==2.0+card ;;
"-m pip") [ "\$3" = --version ] && exit; cat "\${@: -3:1}" >>$T/pip; cat "\${@: -1}" >>$T/pins ;;
*) exec python3 "\$@" ;;
esac
SH
chmod +x bin/* "$C/.venv/bin/python"
git init -q -b master origin
release() { # VERSION NODES-THAT-FAIL [TAG]
    echo "__version__ = \"$1\"" >origin/comfyui_version.py; echo "frontend==$1" >origin/requirements.txt
    cat >origin/main.py <<PY
import os, runpy, sys
if "--quick-test-for-ci" in sys.argv:
    assert "--lowvram" not in sys.argv and "--fast" in sys.argv and os.getcwd() == os.path.dirname(os.path.abspath(__file__))
    for n in "$2".split(): print(f"   0.1 seconds (IMPORT FAILED): /x/custom_nodes/{n}")
    sys.exit(0)
os.chdir("$T/work"); sys.argv = ["comfy.py", sys.argv[sys.argv.index("--port") + 1]]
runpy.run_path("$T/comfy.py", run_name="__main__")
PY
    git -C origin add -A; git -C origin commit -qm "$1"; [ -z "${3-}" ] || git -C origin tag "$3"
}
mkdir work; release 0.1.0 old v0.1.0; git -C origin checkout -q -b side; release 0.1.1 old v0.1.1; git -C origin checkout -q master
echo x >origin/later; git -C origin add -A; git -C origin commit -qm later
git clone -q origin clone; cp -r clone/. "$C"; rm -r clone; echo .venv >>"$C/.git/info/exclude"
station() {
    HOME=$H PATH="$T/bin:$PATH" XDG_STATE_HOME=$T/state XDG_CONFIG_HOME=$T/conf VERSO_STATION_POLL_MS=250 \
        verso-station --listen 127.0.0.1:8792 --data-dir data --tool-isolation off \
        --station-driver /src/target/debug/verso-station-driver 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8792/health >/dev/null && break; sleep 0.1; done
}
code() { local want=$1 got=0; shift; "$@" >out 2>err || got=$?; [ $got = "$want" ] || { cat err; bad "exit code $got instead of $want: $*"; }; }
engine() { verso station status --json | jq -c ".engines[0] | [$1]"; }
station
verso tools view test/image --json | jq -e '.unavailable_reason | test("has no ComfyUI")' >/dev/null || bad "form: a tool works without ComfyUI"
code 0 verso station add; grep -q "^comfyui: ComfyUI" out && grep -q "folder .*\[$C\]" out && grep -q "add it: verso station add comfyui$" out ||
    bad "form: the list does not offer the folder it found"
code 2 verso station add comfyui folder
code 1 verso station add comfyui folder="~/nope"; grep -q "folder: There is no such folder" err || bad "form: a wrong folder: $(cat err)"
code 1 verso station add comfyui folder="$T/bin"; grep -q "folder: There is no ComfyUI in this folder" err || bad "form: another folder"
code 1 verso station add comfyui options="--port 1"; grep -q "options: The port" err || bad "form: a port in the options"
touch no-torch; code 1 verso station add comfyui; grep -q "python: This Python has no PyTorch" err || bad "form: a Python of others"; rm no-torch
code 0 verso station add comfyui port=8798 options="--lowvram --fast"; [ ! -e starts ] || bad "form: started by being added"
[ "$(engine '.engine_id, .kind, .state, .address')" = '["comfyui","images","stopped",null]' ] || bad "form: $(engine .)"
verso tools view test/image --json | jq -e '.unavailable_reason == null' >/dev/null || bad "form: the tool still has no ComfyUI"
FOX=$(echo '{"prompt": "a fox"}' | verso runs create test/image --input -)
verso runs wait "$FOX" --timeout 30s >/dev/null 2>&1 || bad "form: the run did not finish"
[ "$(cat starts)" = "$C/.venv/bin/python $C/main.py --listen 127.0.0.1 --port 8798 --disable-auto-launch --lowvram --fast" ] ||
    bad "form: the start: $(cat starts)"
ok "added by its form: the folder is found, the server learns the address, a tool starts it and works"

up() { [ "$(engine '.state, .update.current, .update.available')" = "$1" ] || bad "update: $(engine '.state, .update') instead of $1"; }
code 0 verso station update comfyui --check; up '["running","0.1.0",null]'      # 0.1.1 has not the commit installed here
release 0.2.0 old v0.2.0; code 0 verso station update comfyui --check; up '["running","0.1.0","0.2.0"]'
echo '{"prompt": {"5": {"inputs": {"text": "slow"}}}, "client_id": "editor"}' | curl -fs 127.0.0.1:8798/prompt -d @- >/dev/null
code 3 verso station update comfyui; code 3 verso station update comfyui --yes; grep -q "1 job(s) in its queue" err || bad "update: a busy queue"
[ "$(wc -l <starts)" = 1 ] || bad "update: a busy ComfyUI was restarted"
curl -fs 127.0.0.1:8798/queue -d '{"delete": ["p1"]}' >/dev/null
code 0 verso station update comfyui --yes; up '["running","0.2.0",null]'
[ "$(cat pip)" = "frontend==0.2.0" ] && [ "$(cat pins)" = "torch==2.0+card" ] || bad "update: packages $(cat pip pins)"
release 0.3.0 "old mine" v0.3.0
mv up/verso-comfyui.service hand; code 5 verso station update comfyui --yes; mv hand up/verso-comfyui.service
grep -q "was not started by the station: stop it first" err || bad "update: a ComfyUI started by hand: $(cat err)"
code 5 verso station update comfyui --yes
grep -q "ComfyUI 0.3.0 does not work here, 0.2.0 is back: these nodes do not load in it: mine" err || bad "update: a broken node: $(cat err)"
up '["running","0.2.0","0.3.0"]'; [ "$(tail -1 pip)" = "frontend==0.2.0" ] || bad "update: the packages are not back"
echo '# mine' >>"$C/main.py"; code 0 verso station update comfyui --check
grep -q "nothing to install. files of ComfyUI were changed here, such as main.py" out || bad "update: changed files: $(cat out)"
code 0 verso station stop comfyui --yes; code 0 verso station remove comfyui; grep -q "^no engines yet" out || bad "form: silent about no engines"
[ -e "$C/main.py" ] || bad "form: the removal touched the folder"
kill $SERVER
ok "updates: a release that is not a step back, a busy queue, the packages without PyTorch, a return from one that breaks a node"
