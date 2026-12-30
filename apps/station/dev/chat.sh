#!/bin/bash
# Chat on /v1 (chat completions, messages, responses) in front of a fake engine: the engine's own key, streaming, cancellation, failures.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_CHAT_URL VERSO_CHAT_KEY_FILE; T=$(mktemp -d); cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
bad() { echo "FAIL: chat: $1"; cat out log engine.log 2>/dev/null; exit 1; }
ok() { echo "ok  chat: $1"; }
V=http://127.0.0.1:8793

cat >engine.py <<'PY'
import http.server, json, sys, time
log = open(sys.argv[2], "a", buffering=1)
class Engine(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def answer(self, status, body, kind="application/json"):
        data = json.dumps(body).encode()
        self.send_response(status); self.send_header("Content-Type", kind); self.send_header("Content-Length", str(len(data)))
        self.end_headers(); self.wfile.write(data)
    def begin_stream(self):
        self.send_response(200); self.send_header("Content-Type", "text/event-stream"); self.send_header("Cache-Control", "no-cache")
        self.send_header("Transfer-Encoding", "chunked"); self.end_headers()
    def piece(self, value):
        chunk = f"data: {json.dumps(value)}\n\n".encode()
        self.wfile.write(b"%x\r\n%s\r\n" % (len(chunk), chunk)); self.wfile.flush()
    def slow_pieces(self, count):
        for i in range(count):
            self.piece({"choices": [{"delta": {"content": str(i)}}]}); time.sleep(0.2)
    def end_stream(self):
        done = b"data: [DONE]\n\n"
        self.wfile.write(b"%x\r\n%s\r\n0\r\n\r\n" % (len(done), done))
        log.write("finished\n")
    def allowed(self):
        auth = self.headers.get("Authorization")
        log.write(f"auth {auth}\n")
        if auth != "Bearer engine-key":
            self.answer(401, {"error": {"message": "bad key"}}); return False
        return True
    def do_GET(self):
        if self.allowed():
            self.answer(200, {"object": "list", "data": [{"id": "test-model", "object": "model"}], "path": self.path})
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if not self.allowed():
            return
        if body.get("bad"):
            return self.answer(400, {"error": {"message": "bad request"}})
        if body.get("model") == "gone":
            return self.answer(404, {"error": {"message": "the model 'gone' is not loaded"}})
        path = self.path.split("?")[0]
        if path != "/v1/chat/completions":
            log.write(f"post {self.path} version={self.headers.get('anthropic-version')} beta={self.headers.get('anthropic-beta')} tools={self.headers.get('x-verso-tools')}\n")
            if path == "/v1/messages/count_tokens":
                return self.answer(200, {"input_tokens": 5})
            self.begin_stream()
            if path == "/v1/messages":   # the prompt's tokens come first, the answer's last
                self.piece({"type": "message_start", "message": {"usage": {"input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 1}}})
                self.piece({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 25}})
            else:
                self.piece({"type": "response.created", "response": {"usage": None}})
                self.piece({"type": "response.completed", "response": {"usage": {"input_tokens": 7, "input_tokens_details": {"cached_tokens": 5}, "output_tokens": 8}}})
            return self.end_stream()
        msgs = body.get("messages") or []
        def text_of(m):
            c = m.get("content")
            if isinstance(c, str):
                return c
            if isinstance(c, list):
                return " ".join(p.get("text", "") for p in c if isinstance(p, dict) and p.get("type") == "text")
            return ""
        first = next((text_of(m) for m in msgs if m["role"] == "user"), "")
        # The tool loop: the model's first step asks for a tool, its second step answers from the result.
        if isinstance(first, str) and first.startswith("use "):
            words = first.split()
            name = words[1] if len(words) > 1 else ""
            # "use NAME {json}" gives the tool call its arguments; without them they are empty.
            args = "{}"
            cut = first.find("{")
            if cut >= 0:
                try:
                    args = first[cut:json.JSONDecoder().raw_decode(first, cut)[1]]
                except ValueError:   # no JSON object here: the text goes on as it is
                    args = first[cut:]
            tools = body.get("tools") or []
            log.write("tools " + ",".join(t["function"]["name"] for t in tools) + "\n")
            log.write("loop-system " + (msgs[0]["content"].split("\n")[0] if msgs[0]["role"] == "system" else "") + "\n")
            said = json.dumps(msgs[0].get("content")) if msgs and msgs[0]["role"] == "system" else ""
            if "attachment:1" in said:
                log.write("loop-has-attachment\n")
            if "my note.txt" in said:
                log.write("loop-names-file\n")
            if any(p.get("type") == "file" for m in msgs for p in (m.get("content") or []) if isinstance(p, dict)):
                log.write("loop-has-file-part\n")
            self.begin_stream()
            try:
                if not tools:
                    self.piece({"choices": [{"delta": {"content": "no tools"}}]})
                elif msgs[-1]["role"] == "tool":
                    if "slow" in first:
                        self.slow_pieces(20)
                    elif "breaks" in first:   # llama.cpp tells of a failure inside the answer it has begun
                        self.piece({"choices": [{"delta": {"content": "half"}}]})
                        self.piece({"error": {"message": "the context is full"}})
                    else:
                        self.piece({"choices": [{"delta": {"content": "saw: " + msgs[-1]["content"][:60]}}]})
                        self.piece({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 2},
                        "timings": {"prompt_n": 4, "prompt_ms": 2.5, "predicted_n": 2, "predicted_ms": 10}})
                else:
                    self.piece({"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [
                        {"index": 0, "id": "c1", "type": "function", "function": {"name": name, "arguments": args}}]},
                        "finish_reason": None}]})
                    self.piece({"choices": [{"index": 0, "delta": {"tool_calls": [
                        {"index": 0, "function": {"arguments": ""}}]}, "finish_reason": None}]})
                    self.piece({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]})
                    self.piece({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 2},
                        "timings": {"prompt_n": 4, "prompt_ms": 2.5, "predicted_n": 2, "predicted_ms": 10}})
                self.end_stream()
            except (BrokenPipeError, ConnectionResetError):
                log.write("cancelled\n")
            return
        if not body.get("stream"):   # a chat tool: the parts of the question come back as the answer
            msgs = body["messages"]
            log.write("".join(f"system {m['content']}\n" for m in msgs if m["role"] == "system"))
            content = msgs[-1]["content"]
            if isinstance(content, str):   # a plain string is valid OpenAI too
                content = [{"type": "text", "text": content}]
            kinds = [p["type"] if p["type"] != "text" else "document" if p["text"].startswith("<document") else "text:" + p["text"]
                     for p in content]
            text = "parts: " + " ".join(kinds)
            if "think long" in text:   # the tokens ended before the answer began
                return self.answer(200, {"choices": [{"finish_reason": "length",
                    "message": {"role": "assistant", "content": "<think>hmm, and"}}]})
            if "plan" in text:
                text = 'Here it is: {"steps": [{"like": "post"}], "answer": "plan"}'
            return self.answer(200, {"choices": [{"message": {"role": "assistant", "content": "<think>hmm</think>\n" + text}}],
                "usage": {"prompt_tokens": 7, "completion_tokens": 3, "prompt_tokens_details": {"cached_tokens": 0}},
                "timings": {"cache_n": 0, "prompt_n": 7, "prompt_ms": 3.5, "predicted_n": 3, "predicted_ms": 30}})
        self.begin_stream()
        try:
            self.slow_pieces(20)
            self.end_stream()
        except (BrokenPipeError, ConnectionResetError):
            log.write("cancelled\n")
http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Engine).serve_forever()
PY
python3 engine.py 8794 engine.log & ENGINE=$!
python3 engine.py 8795 /dev/null &
echo engine-key >key; echo wrong-key >wrong
start() {
    verso-station --listen 127.0.0.1:8793 --data-dir data --tool-isolation off "$@" 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs $V/health >/dev/null && return; sleep 0.1; done; bad "the server did not start"
}
stop() { kill $SERVER; wait $SERVER 2>/dev/null || true; }
call() { curl -s -o out -w '%{http_code}' -H "Authorization: Bearer $(cat data/token)" "$@"; }
ask='{"model": "test-model", "stream": true, "messages": [{"role": "user", "content": "hi"}]}'

start
[ "$(call $V/v1/models)" = 404 ] && grep -q chat_disabled out || bad "chat without an engine"
call $V/api/v1/capabilities >/dev/null; ! grep -q '"chat"' out || bad "chat in capabilities without an engine"
stop

start --chat-url http://127.0.0.1:8794/v1/ --chat-key-file key
call $V/api/v1/capabilities >/dev/null; grep -q '"chat"' out || bad "no chat in capabilities"
[ "$(curl -s -o /dev/null -w '%{http_code}' $V/v1/models)" = 401 ] || bad "chat without a token"
[ "$(call "$V/v1/models?x=1")" = 200 ] && grep -q '"path": "/v1/models?x=1"' out || bad "models"
! grep -q "$(cat data/token)" engine.log && grep -q "auth Bearer engine-key" engine.log || bad "the engine got the client's token"
[ "$(call $V/v1/chat/completions -H 'Content-Type: application/json' -d '{"bad": true}')" = 400 ] && grep -q "bad request" out \
    || bad "an engine error is passed on"
ok "the engine gets its own key and never the client's token; its answers and errors are passed on"

# A request that declares itself over the limit is refused at once, before its body is sent.
python3 - "$V" <<'PY' && ok "an oversized request is refused at once" || bad "an oversized request was not refused"
import socket, sys
token = open("data/token").read().strip()
port = sys.argv[1].rsplit(":", 1)[1]
s = socket.create_connection(("127.0.0.1", int(port)))
s.settimeout(5)  # no answer in time is a failure, not a hang
s.sendall(
    b"POST /v1/chat/completions HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer "
    + token.encode()
    + b"\r\nContent-Length: 99999999999\r\n\r\n"
)
head = s.recv(4096).decode(errors="replace")
raise SystemExit(0 if head.startswith("HTTP/1.1 413") and "request_too_large" in head else 1)
PY

# The first piece comes long before the 4 s answer ends.
call -N --max-time 1 $V/v1/chat/completions -H 'Content-Type: application/json' -d "$ask" >/dev/null || true
grep -q '"content": "0"' out || bad "the answer is not streamed"
for _ in $(seq 30); do grep -q cancelled engine.log && break; sleep 0.1; done
grep -q cancelled engine.log || bad "a client that went away did not stop the engine"
call -N $V/v1/chat/completions -A 'pi/1.11.0 (linux; x64)' -H 'Content-Type: application/json' -d "$ask" >/dev/null
[ "$(grep -c '^data: ' out)" = 21 ] && grep -q '\[DONE\]' out || bad "the whole stream"
ok "the answer is streamed, and a client that goes away stops the engine"

# The journal of chat requests: the fields the scan found, the outcome, and the client that went away as cancelled.
call $V/api/v1/requests >/dev/null
jq -e '(.requests | length) >= 2 and .requests[0].model == "test-model" and .requests[0].stream == true and
    .requests[0].outcome == "ok" and (.requests[0].duration_ms > 0) and
    .requests[0].client == "pi" and .requests[1].client == "curl" and
    ([.requests[] | select(.outcome == "cancelled")] | length) >= 1' out >/dev/null || bad "the journal: $(cat out)"
! grep -q "$ask" out || bad "the journal keeps the question"
# A plain answer as Strata and OpenAI give it: `usage` holds objects of its own and is not the last field.
call $V/v1/chat/completions -H 'Content-Type: application/json' -d '{"model": "test-model", "messages": [{"role": "user", "content": "hi"}]}' >/dev/null
for _ in $(seq 20); do call "$V/api/v1/requests?limit=1" >/dev/null; jq -e '.requests[0].prompt_tokens == 7' out >/dev/null && break; sleep 0.1; done
jq -e '.requests[0] | .prompt_tokens == 7 and .completion_tokens == 3 and
    .read_tokens == 7 and .read_ms == 3.5 and .generated_tokens == 3 and .generated_ms == 30' out >/dev/null || bad "the tokens of a plain answer: $(cat out)"
call "$V/api/v1/requests?device=nope" >/dev/null
jq -e '.requests == []' out >/dev/null || bad "the journal did not narrow by device"
ok "the request journal: model, stream and the outcome; the question is not kept"

# The formats of Claude Code and Codex go to the engine as they are, with their headers and query. The journal reads the
# tokens of each, and the `model` in the schema of a tool is not the model of the request.
agent='"stream": true, "tools": [{"name": "Agent", "input_schema": {"properties": {"model": {"type": "string"}, "image_url": {"type": "string"}}}}]'
picture='[{"role": "user", "content": [{"type": "image", "source": {"type": "base64", "data": "aQ=="}}]}]'
newest() { for _ in $(seq 20); do call "$V/api/v1/requests?limit=1" >/dev/null; jq -e "$1" out >/dev/null && return; sleep 0.1; done; return 1; }
[ "$(call -N "$V/v1/messages?beta=true" -A 'claude-cli/2.1.0 (external)' -H 'anthropic-version: 2023-06-01' -H 'anthropic-beta: b1' \
    -H 'Content-Type: application/json' -d "{\"model\": \"m1\", \"messages\": $picture, $agent}")" = 200 ] || bad "messages: $(cat out)"
grep -q message_start out && grep -q '^post /v1/messages?beta=true version=2023-06-01 beta=b1 tools=None$' engine.log || bad "messages: what the engine got"
newest '.requests[0] | .client == "claude-cli" and .model == "m1" and .stream == true and .images == 1 and
    .prompt_tokens == 100 and .completion_tokens == 25 and .outcome == "ok"' || bad "the journal of messages: $(cat out)"
[ "$(call $V/v1/responses -A codex_exec/1.0 -H 'Content-Type: application/json' -d "{\"model\": \"m2\", \"input\": \"hi\", $agent}")" = 200 ] &&
    grep -q response.completed out || bad "responses: $(cat out)"
newest '.requests[0] | .client == "codex_exec" and .model == "m2" and .images == 0 and .prompt_tokens == 7 and .completion_tokens == 8' ||
    bad "the journal of responses: $(cat out)"
[ "$(call $V/v1/messages/count_tokens -H 'Content-Type: application/json' -d '{"model": "m3", "messages": []}')" = 200 ] &&
    grep -q '"input_tokens": 5' out || bad "count_tokens: $(cat out)"
sleep 0.3; newest '.requests[0].model == "m2"' || bad "counting tokens is not an answer, yet it is in the journal: $(cat out)"
[ "$(call $V/v1/messages -H 'Content-Type: application/json' -d '{"bad": true}')" = 400 ] && grep -q "bad request" out || bad "an engine error in messages"
for path in messages responses; do
    [ "$(call $V/v1/$path -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' -d '{}')" = 422 ] && grep -q invalid_input out ||
        bad "the tool loop in $path: $(cat out)"
    [ "$(curl -s -o /dev/null -w '%{http_code}' -X POST $V/v1/$path -d '{}')" = 401 ] || bad "$path without a token"
done
ok "messages and responses pass through as they are, the journal knows their model and tokens"

# The time window of the journal: `since` is inclusive, `until` exclusive, a window outside the journal is empty and
# a value that is no timestamp is refused.
FUTURE=$(date -u -d '+1 day' +%Y-%m-%dT%H:%M:%SZ)
call "$V/api/v1/requests?since=$FUTURE" >/dev/null
jq -e '.requests == []' out >/dev/null || bad "a window after every request: $(cat out)"
call "$V/api/v1/requests?until=2000-01-01T00:00:00Z" >/dev/null
jq -e '.requests == []' out >/dev/null || bad "a window before every request: $(cat out)"
call $V/api/v1/requests >/dev/null
ALL=$(jq -r '.requests | length' out)
call "$V/api/v1/requests?since=2000-01-01T00:00:00Z" >/dev/null
jq -e --arg n "$ALL" '(.requests | length) == ($n | tonumber)' out >/dev/null ||
    bad "a window from long ago holds fewer requests: $(cat out)"
[ "$(call "$V/api/v1/requests?since=garbage")" = 422 ] && grep -q '"invalid_input"' out ||
    bad "a since that is no timestamp: $(cat out)"
[ "$(call "$V/api/v1/requests?since=$FUTURE&until=2000-01-01T00:00:00Z")" = 422 ] ||
    bad "a since after the until"
verso profile add window --url $V --token-file data/token >/dev/null
verso --profile window requests --since 1h --json >out || bad "verso requests --since failed: $(cat out)"
jq -e '(.requests | length) >= 1' out >/dev/null || bad "the CLI did not return the recent requests: $(cat out)"
code=0; verso --profile window requests --since 30m --until 1h --json >out 2>err || code=$?
[ $code = 2 ] || bad "a since after the until on the command line: $code $(cat err)"
ok "the journal narrows with since and until, from the API and from the command line"

# The tool loop behind X-Verso-Tools: the calls are made here, and the client is told of them as events.
loopask='{"model": "test-model", "stream": true, "messages": [{"role": "user", "content": "use my_runs"}]}'
events() { grep '^data: {' out | sed 's/^data: //' | jq -s -e "$1"; }
call -N --max-time 20 $V/v1/chat/completions -A opencode/2.5.1 -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' -d "$loopask" >/dev/null
[ "$(grep '^data: ' out | tail -n1)" = 'data: [DONE]' ] || bad "the answer does not end with [DONE]"
cp out loop.out; for _ in $(seq 20); do call "$V/api/v1/requests?limit=1" >/dev/null; grep -q '"client":"opencode"' out && break; sleep 0.1; done
grep -q '"client":"opencode"' out || bad "the tool loop does not journal the program: $(cat out)"; mv loop.out out
events '[.[] | select(.verso.event) | .verso] as $e |
    [$e[].event] == ["tool_call", "tool_result", "summary"] and $e[0].name == "my_runs" and
    $e[1].failed == false and ($e[1] | has("files") | not) and ($e[2].text | length > 0)' >/dev/null ||
    bad "the events of the tool loop: $(cat out)"
events '[.[] | .choices[0].delta.content? // empty | select(startswith("saw: "))] as $saw |
    ($saw | length) > 0 and ($saw[0] | contains("runs"))' >/dev/null || bad "no answer after the tool: $(cat out)"
! grep -q tool_calls out || bad "a tool call reached the client"
grep '^tools ' engine.log | tail -n1 >tools.line
grep -q my_runs tools.line && grep -q station_status tools.line && ! grep -q web_search tools.line ||
    bad "the tools the engine got: $(cat tools.line)"
grep -q '^loop-system You are the chat model of a Verso station' engine.log || bad "the instructions of the loop"
call $V/v1/chat/completions -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' \
    -d '{"model": "test-model", "stream": false, "messages": [{"role": "user", "content": "use my_runs"}]}' >/dev/null
jq -e '.choices[0].message.content | startswith("saw: ")' out >/dev/null || bad "a plain answer of the loop: $(cat out)"
jq -e '[.verso.events[].verso.event] == ["tool_call", "tool_result", "summary"]' out >/dev/null ||
    bad "the events of a plain answer: $(cat out)"
# Two steps, each with its own usage: the journal counts them together.
call $V/api/v1/requests >/dev/null
jq -e '.requests[0].outcome == "ok" and .requests[0].prompt_tokens == 20 and .requests[0].completion_tokens == 4 and
    .requests[0].read_ms == 5 and .requests[0].generated_tokens == 4' out >/dev/null ||
    bad "the journal of the loop: $(cat out)"
[ "$(call $V/v1/chat/completions -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' -d '{"model": "test-model", "stream": true, "tools": [], "messages": [{"role": "user", "content": "use my_runs"}]}')" = 422 ] &&
    grep -q 'its own tools' out || bad "a request with its own tools"
call -N --max-time 20 $V/v1/chat/completions -H 'X-Verso-Tools: web' -H 'Content-Type: application/json' -d "$loopask" >/dev/null
grep -q 'no tools' out && ! grep -q '"tool_call"' out || bad "a group of tools the station has none of"
# A failure told inside the answer is a failure for both kinds of client, and in the journal.
breaks='"messages": [{"role": "user", "content": "use my_runs breaks"}]'
call -N --max-time 20 $V/v1/chat/completions -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' -d "{\"model\": \"test-model\", \"stream\": true, $breaks}" >/dev/null
events '[.[] | .verso // empty] | .[-1].event == "error" and (.[-1].message | contains("the context is full"))' >/dev/null ||
    bad "a failure inside the answer: $(cat out)"
[ "$(call $V/v1/chat/completions -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' -d "{\"model\": \"test-model\", $breaks}")" = 502 ] &&
    grep -q 'the context is full' out || bad "a failure inside a plain answer: $(cat out)"
call $V/api/v1/requests >/dev/null
jq -e '.requests[0].outcome != "ok"' out >/dev/null || bad "a failure inside the answer is journalled as done: $(cat out)"
BEFORE=$(grep -c '^cancelled$' engine.log || true)
call -N --max-time 1 $V/v1/chat/completions -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' -d '{"model": "test-model", "stream": true, "messages": [{"role": "user", "content": "use my_runs slow"}]}' >/dev/null || true
for _ in $(seq 30); do if [ "$(grep -c '^cancelled$' engine.log || true)" -gt "$BEFORE" ]; then break; fi; sleep 0.1; done
[ "$(grep -c '^cancelled$' engine.log || true)" -gt "$BEFORE" ] || bad "a client that left mid-loop did not stop the engine"
ok "the tool loop: the calls stay here, the client sees events, and it can leave in the middle"

# A pipeline by the model reaches the client as an event of its own; a wrong one only goes back to the model.
draftask() { jq -n --arg c "use draft_pipeline $1" '{model: "test-model", stream: false, messages: [{role: "user", content: $c}]}'; }
call $V/v1/chat/completions -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' \
    -d "$(draftask '{"name": "d", "steps": [{"id": "a", "tool_id": "no/tool", "input": {}}]}')" >/dev/null
jq -e '[.verso.events[].verso.event] == ["tool_call", "tool_result", "summary"] and
    (.verso.events[1].verso | (.failed | not) and (.text | contains("no/tool is not available")))' out >/dev/null ||
    bad "a wrong draft: $(cat out)"

# An agent started before a change of the preset still names the old model: the engine's 404 brings the loaded one.
call $V/v1/chat/completions -H 'Content-Type: application/json' -d '{"model": "gone", "messages": [{"role": "user", "content": "hi"}]}' >/dev/null
grep -q 'parts: text:hi' out || bad "a request for a model that is gone: $(cat out)"
for _ in $(seq 20); do call "$V/api/v1/requests?limit=1" >/dev/null; jq -e '.requests[0].model == "test-model"' out >/dev/null && break; sleep 0.1; done
jq -e '.requests[0] | .model == "test-model" and .outcome == "ok"' out >/dev/null || bad "the journal names the model that answered: $(cat out)"
ok "a request for a model that is not loaded goes to the loaded one"

# The official verso/ask: one request to the chat engine with files, the answer as a file and a result.
verso profile add chat --url $V --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use chat >/dev/null
verso chat hello >out || bad "verso chat failed"
grep -q 'parts: text:hello' out || bad "verso chat did not print the answer"

# The files the user put into the request reach a tool as attachment:N, and a missing one fails the call.
mkdir -p ts; cp -r /src/examples/text-stats/. ts/
jq '.id = "test/text-stats-llm" | .llm = {"name": "text_stats", "group": "files"}' ts/verso.json >m && mv m ts/verso.json
verso tools install ts >/dev/null 2>&1; verso tools activate test/text-stats-llm --version 1.0.0 >/dev/null
B64=$(printf 'one two two' | base64 -w0)
attask() {
    jq -nc --arg t "$1" --arg u "data:text/plain;base64,$B64" '{model: "test-model", stream: true,
        messages: [{role: "user", content: [
            {type: "text", text: ("use text_stats " + ({text: {upload_id: $t}} | tojson))},
            {type: "image_url", image_url: {url: $u}}]}]}' >req.json
}
attask attachment:1
call -N --max-time 20 $V/v1/chat/completions -H 'X-Verso-Tools: files' -H 'Content-Type: application/json' -d @req.json >/dev/null
events '[.[] | select(.verso.event == "tool_result")] | length == 1 and .[0].verso.failed == false and
    (.[0].verso.text | contains("\"files\"")) and (.[0].verso.files | length == 1 and
    (.[0] | (.artifact_id | startswith("art_")) and .name != "" and .size > 0 and .media_type != "" and .run_id != ""))' \
    >/dev/null || bad "an attachment did not reach the tool, or its files the client: $(cat out)"
grep -q loop-has-attachment engine.log || bad "the loop did not tell the model of the attachment"
attask attachment:2
call -N --max-time 20 $V/v1/chat/completions -H 'X-Verso-Tools: files' -H 'Content-Type: application/json' -d @req.json >/dev/null
events '[.[] | select(.verso.event == "tool_result")] | length == 1 and .[0].verso.failed == true and
    (.[0].verso.text | contains("No attachment:2"))' >/dev/null || bad "a missing attachment: $(cat out)"
ok "chat: the user's attachments reach a tool as attachment:N"

# A document of a `file` part is an attachment too, and the engine is told of it as text: it reads no `file` parts.
jq -nc --arg u "data:text/plain;base64,$B64" '{model: "test-model", stream: true,
    messages: [{role: "user", content: [
        {type: "text", text: "use text_stats {\"text\": {\"upload_id\": \"attachment:1\"}}"},
        {type: "file", file: {filename: "../../my note.txt", file_data: $u}}]}]}' >req.json
call -N --max-time 20 $V/v1/chat/completions -H 'X-Verso-Tools: files' -H 'Content-Type: application/json' -d @req.json >/dev/null
events '[.[] | select(.verso.event == "tool_result")] | length == 1 and .[0].verso.failed == false and
    (.[0].verso.text | contains("\"files\""))' >/dev/null || bad "a file part did not reach the tool: $(cat out)"
grep -q '^loop-names-file$' engine.log || bad "the model was not told of the name of the file"
! grep -q '^loop-has-file-part$' engine.log || bad "the engine got a file part"
# A `file` part with no `data:` URL is refused before anything goes to the engine.
jq -nc '{model: "test-model", stream: true,
    messages: [{role: "user", content: [{type: "file", file: {filename: "x.txt", file_data: "http://x/y.txt"}}]}]}' >req.json
[ "$(call $V/v1/chat/completions -H 'X-Verso-Tools: files' -H 'Content-Type: application/json' -d @req.json)" = 422 ] &&
    grep -q 'attachment 1 is not a file' out || bad "a file part with no data: URL: $(cat out)"
ok "chat: a document is an attachment too, and the engine never sees a file part"
verso chat hello --system be-brief --json | jq -e '.choices[0].message.content | type == "string"' >/dev/null ||
    bad "verso chat --json: $(cat out)"
grep -q '^system be-brief' engine.log || bad "verso chat --system"
ok "verso chat: one question through /v1, the model from /v1/models"

# The same loop from the command line: the answer to stdout, the calls and their results as lines on stderr.
verso chat "use my_runs" --tools >out 2>err || bad "verso chat --tools failed"
grep -q 'saw: ' out && grep -q runs out || bad "the answer of the loop: $(cat out)"
grep -q '^→ my_runs' err && grep -q '^← my_runs' err || bad "the events of the loop on stderr: $(cat err)"
verso chat "use my_runs" --tools --json >out 2>err || bad "verso chat --tools --json failed"
jq -e '.verso.events | map(.verso.event) == ["tool_call", "tool_result", "summary"]' out >/dev/null ||
    bad "verso chat --tools --json: $(cat out)"
code=0; verso chat hi --tools 'Bad!' >out 2>err || code=$?
[ $code = 2 ] || bad "a group name that is not allowed: $code $(cat err)"
ok "verso chat --tools: the station's tools through the loop, events on stderr"
verso tools install /src/tools/ask >/dev/null 2>&1; verso tools activate verso/ask --version "$(jq -r .version /src/tools/ask/verso.json)" >/dev/null
printf 'png' >pic.png; printf 'Ένα κείμενο\n' >note.txt   # a non-ASCII document
echo '{"prompt": "describe", "system": "be brief"}' >q.json
R=$(verso runs create verso/ask --input q.json --file image=pic.png --file file=note.txt 2>/dev/null)
verso runs wait "$R" --timeout 20s --json >out 2>/dev/null
jq -e '.result.answer == "parts: document image_url text:describe" and .artifacts[0].name == "answer.txt"' out >/dev/null ||
    bad "ask: $(cat out)"
grep -q '^system be brief$' engine.log || bad "the system instruction"
echo '{"prompt": "plan", "json": true}' >p.json; R=$(verso runs create verso/ask --input p.json)
verso runs wait "$R" --timeout 20s --json >out 2>/dev/null
jq -e '.result.steps == [{"like": "post"}] and .result.answer == "plan"' out >/dev/null || bad "a JSON answer: $(cat out)"
echo '{"prompt": "think long"}' >l.json; R=$(verso runs create verso/ask --input l.json)
code=0; verso runs wait "$R" --timeout 20s --json >out 2>/dev/null || code=$?
[ "$code" != 0 ] && grep -q 'tokens on reasoning' out || bad "a question that ended in reasoning passes for an answer: $(cat out)"
echo '{"prompt": "no", "json": true}' >n.json; R=$(verso runs create verso/ask --input n.json)
code=0; verso runs wait "$R" --timeout 20s --json >out 2>/dev/null || code=$?
[ $code = 1 ] && jq -e '.error.code == "tool_failed" and (.error.message | test("not a JSON object"))' out >/dev/null ||
    bad "an answer that is not JSON: $(cat out)"
ok "verso/ask: files and the instruction reach the engine, reasoning is cut, a JSON answer becomes the result"
stop

# A station started without tools: the loop says so and still answers.
start --chat-url http://127.0.0.1:8794/v1/ --chat-key-file key --chat-tools off
call -N --max-time 20 $V/v1/chat/completions -H 'X-Verso-Tools: default' -H 'Content-Type: application/json' -d "$loopask" >/dev/null
events '[.[] | select(.verso.event) | .verso.event] == ["tools_unavailable"]' >/dev/null || bad "the first event of a station without tools: $(cat out)"
grep -q 'no tools' out || bad "the answer of a station without tools"
[ "$(grep '^data: ' out | tail -n1)" = 'data: [DONE]' ] || bad "the answer without tools does not end"
ok "a station without tools says so and still answers"
stop

start --chat-url http://127.0.0.1:8795 --chat-key-file wrong
[ "$(call $V/v1/models)" = 502 ] && grep -q "refused the server's key" out || bad "a wrong engine key"
stop
kill $ENGINE; wait $ENGINE 2>/dev/null || true
start --chat-url http://127.0.0.1:8794
[ "$(call $V/v1/chat/completions -d "$ask")" = 502 ] && grep -q engine_unavailable out || bad "a stopped engine"
stop
ok "a stopped engine and a wrong engine key are explained"
