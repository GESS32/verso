#!/bin/bash
# The light official packages: verso/document-text (PDF or DOCX to .txt), verso/run-python (a short program in the
# sandbox), verso/convert-media (trim, convert, take a frame) and verso/fetch-media (a video or its sound from the
# internet); the helpers below (run_tool, fetch_text, expect_failure) grow into the common scenario for them.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_TOOL_TRUST
T=$(mktemp -d); cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
export VERSO_CONFIG="$T/c.json"
PORT=8795
PKG=/src/tools/document-text
PKG2=/src/tools/run-python
PKG3=/src/tools/convert-media
PKG5=/src/tools/join-media
PKG6=/src/tools/add-audio
PKG4=/src/tools/fetch-media
bad() { echo "FAIL: tools: $1"; cat out log 2>/dev/null; exit 1; }
ok() { echo "ok  tools: $1"; }
view() { verso runs view "$1" --json >out; jq -r "$2" out; }

# Run a tool and wait for it, whether it passes or fails: sets RUN and leaves the run JSON in out.
# The file field name defaults to "document" (document-text); pass a fourth argument for another name, e.g. "file".
# The file goes as --file FIELD=PATH, any other fields as JSON on stdin (--input -); both may be used.
run_tool() {
    local tool=$1 file=$2 input=${3:-} field=${4:-document}
    local -a extra=() file_args=()
    if [ -n "$file" ]; then file_args+=(--file "$field=$file"); fi
    if [ -n "$input" ]; then extra+=(--input -); fi
    RUN=$(verso runs create "$tool" "${file_args[@]}" "${extra[@]}" <<<"$input" 2>>log) || bad "the run of $tool did not start"
    verso runs wait "$RUN" --timeout 30s >/dev/null 2>&1 || true
    view "$RUN" . >/dev/null
}
# Download the result file of the run in out and set TEXT to its content.
fetch_text() {
    local id
    id=$(jq -r '.artifacts[0].artifact_id' out) || bad "no result file in the run"
    verso artifacts download "$id" --output text.txt --force >/dev/null 2>&1 || bad "the result file could not be downloaded"
    TEXT=$(cat text.txt)
}
# Expect the run in out to have failed with a message holding $1.
expect_failure() {
    local wanted=$1 message
    [[ "$(jq -r '.status' out)" == failed ]] || bad "the run did not fail as expected"
    message=$(jq -r '.error.message // ""' out)
    [[ "$message" == *"$wanted"* ]] || bad "expected a failure saying '$wanted', got '$message'"
}

mkdir fixtures
python3 - "$T/fixtures" <<'PY'
import sys, zipfile
fixtures = sys.argv[1]

def build_pdf(texts):
    """A small PDF with the right xref offsets: one catalog, one page tree, one font, then a page and a content stream per page."""
    kids = " ".join("%d 0 R" % (4 + 2 * i) for i in range(len(texts)))
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        ("<< /Type /Pages /Kids [%s] /Count %d >>" % (kids, len(texts))).encode(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    for i, text in enumerate(texts):
        content = ("BT /F1 24 Tf 72 720 Td (%s) Tj ET" % text).encode()
        objects.append(("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents %d 0 R /Resources << /Font << /F1 3 0 R >> >> >>" % (5 + 2 * i)).encode())
        objects.append(("<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content.decode())).encode())
    out = bytearray(b"%PDF-1.4\n")
    offsets = {}
    for i, body in enumerate(objects, 1):
        offsets[i] = len(out)
        out += ("%d 0 obj\n" % i).encode() + body + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    for i in range(1, len(objects) + 1):
        out += ("%010d 00000 n \n" % offsets[i]).encode()
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    return bytes(out)

doc = build_pdf(["First page of the document", "Second page of the document"])
open(fixtures + "/doc.pdf", "wb").write(doc)
scan = build_pdf([""])
open(fixtures + "/scan.pdf", "wb").write(scan)
long = ") Tj 0 -30 Td (".join(["A page with enough text of its own"] * 8)   # eight lines: one would leave the page
open(fixtures + "/mixed.pdf", "wb").write(build_pdf([long, "", long, ""]))
open(fixtures + "/notes.txt", "w").write("Just a renamed text file\n")

W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
body = (
    '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Title</w:t></w:r></w:p>'
    "<w:p><w:r><w:t>A normal paragraph.</w:t></w:r></w:p>"
    '<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>A list item</w:t></w:r></w:p>'
    '<w:p><w:r><w:t>Kept words</w:t></w:r><w:del><w:r><w:delText> dropped words</w:delText></w:r></w:del></w:p>'
    '<w:sdt><w:sdtContent><w:p><w:r><w:t>Wrapped text</w:t></w:r></w:p></w:sdtContent></w:sdt>'
    "<w:tbl>"
    "<w:tr><w:tc><w:p><w:r><w:t>A1</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B1</w:t></w:r></w:p></w:tc></w:tr>"
    "<w:tr><w:tc><w:p><w:r><w:t>A2</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B2</w:t></w:r></w:p></w:tc></w:tr>"
    "</w:tbl>"
)
xml = ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
       '<w:document xmlns:w="%s"><w:body>%s</w:body></w:document>' % (W, body)).encode()
dtd = ('<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE w:document [<!ENTITY x "y">]>'
       '<w:document xmlns:w="%s"><w:body><w:p><w:r><w:t>Entity</w:t></w:r></w:p></w:body></w:document>' % W).encode()
with zipfile.ZipFile(fixtures + "/doc.docx", "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("word/document.xml", xml)
with zipfile.ZipFile(fixtures + "/dtd.docx", "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("word/document.xml", dtd)
PY

# convert-media needs ffmpeg to make its test media and ffprobe to measure what came out; the image has both.
command -v ffmpeg >/dev/null 2>&1 || bad "the image has no ffmpeg"
command -v ffprobe >/dev/null 2>&1 || bad "the image has no ffprobe"
# A 3 s video with an odd size and a sound, and the same video without any sound.
ffmpeg -v error -y -f lavfi -i "testsrc=size=321x241:rate=25:duration=3" -f lavfi -i "sine=frequency=440:duration=3" \
    -c:v libx264 -pix_fmt yuv444p -c:a aac fixtures/clip.mp4 || bad "the test video with sound could not be made"
ffmpeg -v error -y -f lavfi -i "testsrc=size=321x241:rate=25:duration=3" -c:v libx264 -pix_fmt yuv444p -an fixtures/silent.mp4 \
    || bad "the test video without sound could not be made"

# A chat engine that takes text and pictures only: its answer is the request it got.
cat >engine.py <<'PY'
import http.server, json
class Engine(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def answer(self, body):
        data = json.dumps(body).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(data)))
        self.end_headers(); self.wfile.write(data)
    def do_GET(self): self.answer({"data": [{"id": "m"}]})
    def do_POST(self):
        got = self.rfile.read(int(self.headers["Content-Length"])).decode()
        self.answer({"got": json.loads(got), "choices": [{"message": {"content": got}}]})
http.server.ThreadingHTTPServer(("127.0.0.1", 8796), Engine).serve_forever()
PY
python3 engine.py &
verso-station --listen "127.0.0.1:$PORT" --data-dir data --chat-url http://127.0.0.1:8796 --chat-documents verso/document-text 2>log &
for _ in $(seq 50); do curl -fs "127.0.0.1:$PORT/health" >/dev/null && break; sleep 0.1; done
curl -fs "127.0.0.1:$PORT/health" >/dev/null || bad "the server did not start"
verso profile add l --url "http://127.0.0.1:$PORT" --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use l >/dev/null

verso tools validate "$PKG" >/dev/null || bad "the package does not validate"
verso tools install "$PKG" >/dev/null 2>&1 || bad "the package does not install"
verso tools activate verso/document-text >/dev/null || bad "the package does not activate"
verso tools validate "$PKG2" >/dev/null || bad "run-python does not validate"
verso tools install "$PKG2" >/dev/null 2>&1 || bad "run-python does not install"
verso tools activate verso/run-python >/dev/null || bad "run-python does not activate"
verso tools validate "$PKG3" >/dev/null || bad "convert-media does not validate"
verso tools install "$PKG3" >/dev/null 2>&1 || bad "convert-media does not install"
verso tools activate verso/convert-media >/dev/null || bad "convert-media does not activate"
verso tools validate "$PKG5" >/dev/null || bad "join-media does not validate"
verso tools install "$PKG5" >/dev/null 2>&1 || bad "join-media does not install"
verso tools activate verso/join-media >/dev/null || bad "join-media does not activate"
verso tools validate "$PKG6" >/dev/null || bad "add-audio does not validate"
verso tools install "$PKG6" >/dev/null 2>&1 || bad "add-audio does not install"
verso tools activate verso/add-audio >/dev/null || bad "add-audio does not activate"
verso tools validate "$PKG4" >/dev/null || bad "fetch-media does not validate"
verso tools install "$PKG4" >/dev/null 2>&1 || bad "fetch-media does not install"
verso tools activate verso/fetch-media >/dev/null || bad "fetch-media does not activate"
ok "the packages validate, install and are activated"

run_tool verso/document-text fixtures/doc.pdf
fetch_text
[[ "$TEXT" == *"First page of the document"* && "$TEXT" == *"Second page of the document"* ]] || bad "the PDF text is wrong: $TEXT"
[[ "$(jq -r '.result.format' out)" == pdf && "$(jq -r '.result.pages' out)" == 2 ]] || bad "the PDF result is wrong"
ok "a PDF gives its text and a short result"

run_tool verso/document-text fixtures/doc.docx
fetch_text
for wanted in "# Title" "A normal paragraph." "- A list item" "Kept words" "Wrapped text" "$(printf 'A1\tB1')" "$(printf 'A2\tB2')"; do
    [[ "$TEXT" == *"$wanted"* ]] || bad "the DOCX text lacks '$wanted': $TEXT"
done
[[ "$TEXT" != *"dropped words"* ]] || bad "deleted text was kept"
[[ "$(jq -r '.result.format' out)" == docx && "$(jq -r '.result.pages' out)" == null ]] || bad "the DOCX result is wrong"
ok "a DOCX gives its text with headings, lists and tables"

run_tool verso/document-text fixtures/doc.pdf '{"first_page": 2, "last_page": 2}'
fetch_text
[[ "$TEXT" == *"--- page 2 ---"* && "$TEXT" == *"Second page of the document"* ]] || bad "the page range is wrong: $TEXT"
[[ "$TEXT" != *"First page"* ]] || bad "the first page was kept"
[[ "$(jq -r '.result.pages' out)" == 1 ]] || bad "the page count is wrong"
ok "first_page and last_page take only the second page and label it as page 2"

run_tool verso/document-text fixtures/scan.pdf
expect_failure "the PDF has no text layer"
ok "a PDF without a text layer fails with its message"

run_tool verso/document-text fixtures/mixed.pdf '{"page_images": true}'
fetch_text
[[ "$TEXT" == *"--- page 1 ---"* && "$TEXT" == *"--- page 2 (picture page-002.png) ---"* ]] || bad "the page labels are wrong: $TEXT"
jq -e '.result.pictures == 2 and ([.artifacts[].name] | sort) == ["mixed.txt", "page-002.png", "page-004.png"] and
    ([.artifacts[].media_type] | sort) == ["image/png", "image/png", "text/plain"]' out >/dev/null || bad "the page pictures are wrong: $(cat out)"
ok "with page_images the pages without text also come as pictures"

run_tool verso/document-text fixtures/dtd.docx
expect_failure "DTD or entity declaration"
ok "a DOCX with a DTD or entity declaration fails with its message"

run_tool verso/document-text fixtures/notes.txt
expect_failure "not a PDF or DOCX file"
ok "a wrong format fails with its message"

# --- documents in chat requests (--chat-documents) ---
# Ask PATH with the JSON of a jq program over $pdf, $docx, $text (base64) and $bad: the request the engine got is left in out.
chat() {
    jq -n --rawfile pdf mixed.b64 --rawfile docx docx.b64 --rawfile bad bad.b64 "$2" >request.json || bad "the test request"
    curl -s -o out -H "Authorization: Bearer $(cat data/token)" -H 'Content-Type: application/json' -d @request.json "127.0.0.1:$PORT/v1/$1"
}
base64 -w0 fixtures/mixed.pdf >mixed.b64; base64 -w0 fixtures/doc.docx >docx.b64; head -c 40 fixtures/dtd.docx | base64 -w0 >bad.b64
RUNS=$(verso runs list --json | jq '.runs | length')
chat messages '{model: "m", tools: [{name: "z", input_schema: {type: "object", b: 1, a: 2}}], messages: [{role: "user", content: [
    {type: "tool_result", tool_use_id: "t", content: [{type: "document", source: {type: "text", media_type: "text/plain", data: "plain words"}}]},
    {type: "document", title: "a.pdf", source: {type: "base64", media_type: "application/pdf", data: $pdf}},
    {type: "text", text: "q"}]}]}'
jq -e '.got.messages[0].content | map(.type) == ["tool_result", "text", "image", "image", "text"] and
    .[0].content[0] == {type: "text", text: "<document name=\"document\">\nplain words\n</document>"} and
    (.[1].text | startswith("<document name=\"a.pdf\">\n--- page 1 ---") and contains("A page with enough text") and
        contains("--- page 2 (picture page-002.png) ---") and endswith("</document>")) and
    (.[2].source | .media_type == "image/png" and (.data | startswith("iVBOR")))' out >/dev/null || bad "documents in messages: $(head -c 3000 out)"
jq -r '.got.tools[0].input_schema | keys_unsorted | join(",")' out | grep -qx 'type,b,a' || bad "the order of the client's fields changed"
chat chat/completions '{model: "m", messages: [{role: "user", content: [
    {type: "file", file: {filename: "l.docx", file_data: ("data:application/x;base64," + $docx)}},
    {type: "file", file: {filename: "b.docx", file_data: ("data:application/x;base64," + $bad)}},
    {type: "file", file: {file_id: "f_1"}}]}]}'
jq -e '.got.messages[0].content | map(.type) == ["text", "text", "text"] and (.[0].text | contains("# Title")) and
    (.[1].text | contains("could not read this document: not a PDF or DOCX file")) and
    (.[2].text | contains("not in the request"))' out >/dev/null || bad "documents in chat completions: $(head -c 3000 out)"
chat responses '{model: "m", input: [{role: "user", content: [
    {type: "input_file", filename: "a.pdf", file_data: ("data:application/pdf;base64," + $pdf)}]}]}'
jq -e '.got.input[0].content | map(.type) == ["input_text", "input_image", "input_image"] and
    (.[1].image_url | startswith("data:image/png;base64,iVBOR"))' out >/dev/null || bad "documents in responses: $(head -c 3000 out)"
[ "$(verso runs list --json | jq '.runs | length')" = "$RUNS" ] && [ -z "$(ls data/tmp)" ] || bad "reading a document left something behind"
ok "documents of chat requests reach the engine as text and pictures, in all three formats"
verso tools install /src/tools/ask >/dev/null 2>&1; verso tools activate verso/ask --version "$(jq -r .version /src/tools/ask/verso.json)" >/dev/null
run_tool verso/ask fixtures/mixed.pdf '{"prompt": "what is it?"}' file
jq -r '.result.answer' out | jq -e '.messages[0].content | map(.type) == ["text", "image_url", "image_url", "text"]' >/dev/null ||
    bad "verso/ask with a PDF: $(head -c 3000 out)"
ok "verso/ask gives the engine the text and the pages of a PDF"

# --- verso/run-python ---
run_tool verso/run-python "" '{"code":"print(2**100)"}' file
[[ "$(jq -r '.result.exit_code' out)" == 0 && "$(jq -r '.result.stdout' out)" == "1267650600228229401496703205376" ]] || bad "print(2**100) gave the wrong stdout"
ok "a program prints its result as stdout"

run_tool verso/run-python "" "{\"code\":\"raise ValueError('boom')\"}" file
[[ "$(jq -r '.result.exit_code' out)" == 1 && "$(jq -r '.result.stderr' out)" == *"Traceback"* && "$(jq -r '.result.stderr' out)" == *"boom"* ]] || bad "an exception should come back with exit_code 1 and a traceback"
ok "an exception comes back with exit_code 1 and the traceback"

# In a pipeline the same program fails its step, with the traceback as the error, and `resume` starts that step again.
cat >fails.json <<'JSON'
{"name": "a program that fails", "steps": [
  {"id": "calc", "tool_id": "verso/run-python", "input": {"code": "print('so far')\nraise ValueError('boom')"}},
  {"id": "next", "tool_id": "verso/run-python", "input": {"code": "print('{{calc.stdout}}')"}}]}
JSON
PIPE=$(verso pipelines create fails.json)
verso pipelines wait "$PIPE" --timeout 30s >/dev/null 2>>log && bad "a pipeline with a failed program should fail"
verso pipelines view "$PIPE" --json >out
jq -e '.nodes[0].run | .status == "failed" and .error.code == "tool_failed" and (.error.message | contains("ValueError: boom") and endswith("exit code 1"))' out >/dev/null ||
    bad "the step should fail with the traceback and the exit code"
FIRST=$(jq -r '.nodes[0].run.run_id' out)
verso pipelines resume "$PIPE" >/dev/null 2>>log || bad "the pipeline should be resumable"
verso pipelines wait "$PIPE" --timeout 30s >/dev/null 2>>log || true
verso pipelines view "$PIPE" --json >out
[ "$(jq -r '.nodes[0].run.run_id' out)" != "$FIRST" ] || bad "resume should start the failed program again"
ok "in a pipeline a failed program fails its step with the traceback, and resume starts it again"

run_tool verso/run-python "" "{\"code\":\"open('result.txt','w').write('hello from the program')\"}" file
fetch_text
[[ "$TEXT" == *"hello from the program"* ]] || bad "a file written by the program should be an artifact with the right content: $TEXT"
ok "a file written by the program is an artifact with the right content"

run_tool verso/run-python fixtures/notes.txt "{\"code\":\"print(open('notes.txt').read())\"}" files
[[ "$(jq -r '.result.stdout' out)" == *"Just a renamed text file"* ]] || bad "the input file should be readable by its name"
ok "the input file is readable by its name"

# Several files, two of one name; a program that expects a file it was not given is told what the directory had.
UP=$(verso runs create verso/run-python --file files=fixtures/notes.txt --file files=fixtures/notes.txt --input - \
    <<<"{\"code\":\"import os\nprint(sorted(os.listdir('.')))\nopen('empty.mp4','w').close()\nopen('gone.png')\"}" 2>>log) || bad "a run with two files did not start"
verso runs wait "$UP" --timeout 30s >/dev/null 2>&1 || true
view "$UP" . >/dev/null
jq -e '(.result.stdout | contains("notes-2.txt") and contains("notes.txt")) and .artifacts == [] and
    (.result.note | contains("had only: notes-2.txt, notes.txt") and contains("empty.mp4"))' out >/dev/null ||
    bad "two files of one name, a missing and an empty one: $(cat out)"
ok "several files get their own names, a missing file is explained and an empty one is no result"

# x264 starts a thread for every processor and more: with 48 of them it must still fit the memory limit.
run_tool verso/run-python "" "{\"code\":\"import os, subprocess\nsubprocess.run('ffmpeg -nostdin -loglevel error -f lavfi -i testsrc=s=512x512:r=15:d=1 -c:v libx264 -threads 48 -pix_fmt yuv420p o.mp4', shell=True, check=True)\nprint(os.path.getsize('o.mp4') > 0)\"}" files
[[ "$(jq -r '.result.stdout' out)" == True ]] || bad "a video by x264 in the sandbox: $(cat out)"
ok "a program makes a video with x264 on many threads"

run_tool verso/run-python "" "{\"code\":\"import socket\ntry:\n    socket.create_connection(('1.1.1.1', 443), timeout=3)\n    print('connected')\nexcept OSError:\n    print('no network')\"}" file
[[ "$(jq -r '.result.stdout' out)" == *"no network"* ]] || bad "a socket connection to 1.1.1.1 should fail in the sandbox"
ok "a socket connection to 1.1.1.1 fails in the sandbox"

run_tool verso/run-python "" "{\"code\":\"try:\n    open('/etc/verso-run-python-write-test','w').write('x')\n    print('write succeeded')\nexcept OSError:\n    print('write failed')\"}" file
[[ "$(jq -r '.result.stdout' out)" == *"write failed"* ]] || bad "a write to /etc should fail in the sandbox"
ok "a write to /etc fails in the sandbox"

run_tool verso/run-python "" "{\"code\":\"print('x' * 5000)\\nprint('END-MARKER')\"}" file
STDOUT=$(jq -r '.result.stdout' out)
[[ "$STDOUT" == *"bytes left out"* ]] || bad "a flood of output should be cut with a note"
[[ "$STDOUT" == *"END-MARKER"* ]] || bad "a flood of output should keep the last lines: $STDOUT"
ok "a flood of output is cut with a note and keeps its tail"

# An endless CPU-burning loop is stopped by RLIMIT_CPU; a low limit via env keeps the scenario fast (no 45 s wait).
if command -v unshare >/dev/null 2>&1; then
    printf '{"input":{"code":"while True: pass"},"files":{}}' | timeout 25 env VERSO_RUN_PYTHON_CPU=2 unshare -rn python3 "$PKG2/run_python.py" "$T/cpu-out" >out 2>>log || true
    [[ "$(jq -r '.value.exit_code' out 2>/dev/null)" =~ ^- ]] || bad "the endless loop was not stopped by the CPU limit"
    ok "an endless CPU-burning loop is stopped by the CPU limit"
else
    ok "unshare not available: the CPU-limit timing check is left out"
fi

# Run directly outside the sandbox it refuses.
printf '{"input":{"code":"print(1)"},"files":{}}' | python3 "$PKG2/run_python.py" "$T/direct-out" >/dev/null 2>err || true
grep -q "works only in the sandbox" err || bad "running outside the sandbox should be refused"
ok "running the program directly outside the sandbox is refused"

# --- verso/convert-media ---
# Download the result file of the run in out under the given name.
fetch_file() {
    local id
    id=$(jq -r '.artifacts[0].artifact_id' out) || bad "no result file in the run"
    verso artifacts download "$id" --output "$1" --force >/dev/null 2>&1 || bad "the result file could not be downloaded"
}

run_tool verso/convert-media fixtures/clip.mp4 '{"format":"mp4","start":0,"duration":1}' media
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "the video did not convert to mp4"
fetch_file cut.mp4
LEN=$(ffprobe -v error -show_entries format=duration -of csv=p=0 cut.mp4)
awk -v d="$LEN" 'BEGIN { exit !(d > 0.7 && d < 1.3) }' || bad "the mp4 should be about 1 s long, got $LEN"
W=$(ffprobe -v error -select_streams v:0 -show_entries stream=width -of csv=p=0 cut.mp4)
(( W % 2 == 0 )) || bad "the mp4 width should be even, got $W"
ok "a video is trimmed to 1 s of mp4 and keeps an even width"

run_tool verso/convert-media fixtures/clip.mp4 '{"format":"gif","start":1,"duration":1}' media
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "the gif was not made"
[[ "$(jq -r '.artifacts[0].name' out)" == *.gif ]] || bad "the gif result has the wrong name"
fetch_file cut.gif
GW=$(ffprobe -v error -select_streams v:0 -show_entries stream=width -of csv=p=0 cut.gif)
(( GW == 320 )) || bad "the gif should be 320 wide for the 321 wide source, got $GW"
ok "a video gives a gif no wider than 480"

run_tool verso/convert-media fixtures/clip.mp4 '{"format":"gif","width":200}' media
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "the gif with a width was not made"
fetch_file cut200.gif
GW=$(ffprobe -v error -select_streams v:0 -show_entries stream=width -of csv=p=0 cut200.gif)
(( GW == 200 )) || bad "the gif should be 200 wide when width is given, got $GW"
ok "width is used as it is for a gif"

run_tool verso/convert-media fixtures/clip.mp4 '{"format":"png","start":2}' media
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "the frame was not taken"
ok "png takes one frame at the second given by start"

run_tool verso/convert-media fixtures/clip.mp4 '{"format":"mp3","start":0.5,"duration":1}' media
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "the sound was not taken"
ok "the first audio track of a video becomes mp3"

run_tool verso/convert-media fixtures/silent.mp4 '{"format":"mp4"}' media
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "a video without sound should still convert to mp4"
ok "a video without sound converts to mp4"

run_tool verso/convert-media fixtures/silent.mp4 '{"format":"mp3"}' media
expect_failure "matches no streams"
ok "mp3 from a video without sound fails with ffmpeg's message"

# --- verso/join-media ---
ffmpeg -v error -y -f lavfi -i "testsrc=size=120x200:rate=30:duration=1" -c:v libx264 -pix_fmt yuv420p -an fixtures/tall.mp4
ffmpeg -v error -y -f lavfi -i "sine=frequency=300:duration=2" fixtures/tone.wav
length() { ffprobe -v error -show_entries format=duration -of csv=p=0 "$1"; }
join() { # OUT_DIR FIELD=VALUE...: the path of the joined file
    local dir=$1; shift; verso run verso/join-media "$@" -o "$dir" --timeout 60s 2>err
}
FILE=$(join j1 clips=fixtures/clip.mp4 clips=fixtures/tall.mp4 clips=fixtures/silent.mp4) || bad "clips of different shapes do not join: $(cat err)"
awk -v d="$(length "$FILE")" 'BEGIN { exit !(d > 6.7 && d < 7.3) }' || bad "3 + 1 + 3 s should give 7 s, got $(length "$FILE")"
[[ "$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$FILE")" == 320,240 ]] || bad "the first clip should set the size"
[[ -n "$(ffprobe -v error -select_streams a -show_entries stream=codec_name -of csv=p=0 "$FILE")" ]] || bad "the sound was lost"
ok "clips of different size, frame rate and sound join into one video"
FILE=$(join j2 clips=fixtures/tone.wav clips=fixtures/clip.mp4 format=mp3) || bad "sound does not join: $(cat err)"
awk -v d="$(length "$FILE")" 'BEGIN { exit !(d > 4.7 && d < 5.4) }' || bad "2 + 3 s of sound should give 5 s, got $(length "$FILE")"
ok "a sound file and the sound of a video join into an mp3"
join j3 clips=fixtures/clip.mp4 clips=fixtures/tone.wav >/dev/null && bad "a sound file joined a video"
grep -q "no picture in file 2" err || bad "the clip without a picture is not named: $(cat err)"
join j4 clips=fixtures/clip.mp4 >/dev/null && bad "one clip was joined"
grep -q "from 2 to 100 files, not 1" err || bad "one clip is not explained: $(cat err)"
ok "a clip without a picture and a single clip are refused with the reason"

# --- verso/add-audio ---
add() { # OUT_DIR FIELD=VALUE...: the path of the video with the sound
    local dir=$1; shift; verso run verso/add-audio "$@" -o "$dir" --timeout 60s 2>err
}
loud() { # FILE FROM SECONDS [FILTER]: the mean volume of a part, in whole dB
    ffmpeg -nostdin -v info -ss "$2" -t "$3" -i "$1" -vn -af "${4:-anull},volumedetect" -f null - 2>&1 | sed -n 's/.*mean_volume: \(-*[0-9]*\).*/\1/p'
}
picture() { ffmpeg -nostdin -v error -i "$1" -map 0:v -c copy -f md5 -; }
FILE=$(add a1 video=fixtures/silent.mp4 audio=fixtures/tone.wav) || bad "a sound does not go on a silent video: $(cat err)"
awk -v d="$(length "$FILE")" 'BEGIN { exit !(d > 2.9 && d < 3.1) }' || bad "the video should stay 3 s long, got $(length "$FILE")"
[[ "$(picture "$FILE")" == "$(picture fixtures/silent.mp4)" ]] || bad "the picture should be copied as it is"
(( $(loud "$FILE" 0.5 1) > -40 && $(loud "$FILE" 2.4 0.5) < -60 )) || bad "2 s of sound should be followed by silence"
ok "a sound goes on a silent video, the picture and the length stay"
FILE=$(add a2 video=fixtures/silent.mp4 audio=fixtures/tone.wav start=1 loop=true) || bad "start and loop do not work: $(cat err)"
(( $(loud "$FILE" 0.1 0.7) < -60 && $(loud "$FILE" 1.2 1) > -40 )) || bad "the sound should start at 1 s"
FILE=$(add a3 video=fixtures/silent.mp4 audio=fixtures/tone.wav loop=true) || bad "loop does not work: $(cat err)"
(( $(loud "$FILE" 2.1 0.3) > -40 )) || bad "the sound should repeat to the end"
ok "the sound starts where asked and repeats to the end"
ffmpeg -v error -y -f lavfi -i "testsrc=size=160x120:rate=10:duration=2" -f lavfi -i "sine=frequency=3000:duration=2" -c:v libvpx -c:a libopus fixtures/high.webm
own() { loud "$1" 0.2 1 "highpass=f=1500,highpass=f=1500"; }
MIXED=$(add a4 video=fixtures/high.webm audio=fixtures/tone.wav volume=0.3) || bad "a webm does not take a sound: $(cat err)"
ALONE=$(add a5 video=fixtures/high.webm audio=fixtures/tone.wav original_volume=0) || bad "the own sound is not replaced: $(cat err)"
[[ "$(ffprobe -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 "$MIXED")" == h264 ]] || bad "vp8 should become h264"
(( $(own "$MIXED") > $(own "$ALONE") + 15 )) || bad "the own sound should stay in the mix ($(own "$MIXED") dB) and go with original_volume 0 ($(own "$ALONE") dB)"
ok "the new sound mixes with the video's own or replaces it"
add a6 video=fixtures/tone.wav audio=fixtures/tone.wav >/dev/null && bad "a sound was taken for a video"
grep -q "the video has no picture" err || bad "a video without a picture is not explained: $(cat err)"
add a7 video=fixtures/clip.mp4 audio=fixtures/silent.mp4 >/dev/null && bad "a silent file was taken for a sound"
grep -q "the sound file has no sound" err || bad "a silent file is not explained: $(cat err)"
add a8 video=fixtures/clip.mp4 audio=fixtures/tone.wav start=9 >/dev/null && bad "a start after the end was taken"
grep -q "the video ends at" err || bad "a late start is not explained: $(cat err)"
ok "a file without a picture or sound and a late start are refused with the reason"

# --- verso/fetch-media ---
# It reads from the internet, which the check has none of: as dev/core.sh does for web-read, the package is copied
# twice - the open one adds --allow-private-addresses, both keep network: true and lose "$schema" of the repository.
for mode in open closed; do
    pkg="fetch-$mode"
    mkdir -p "$pkg"
    cp "$PKG4/fetch_media.py" "$pkg/fetch_media.py"
    jq --arg mode "$mode" '.id = "test/fetch-\($mode)" | del(."$schema") | if $mode == "open" then .executor.args |= (.[:2] + ["--allow-private-addresses"] + .[2:]) else . end' \
        "$PKG4/verso.json" >"$pkg/verso.json"
    verso tools validate "$pkg" >/dev/null || bad "the $mode copy of fetch-media does not validate"
    verso tools install "$pkg" >/dev/null 2>&1 || bad "the $mode copy of fetch-media does not install"
    verso tools activate "test/fetch-$mode" >/dev/null || bad "the $mode copy of fetch-media does not activate"
done
ok "fetch-media validates, and so do its open and closed test copies"

# One small local site: the open copy takes the video from it, the closed copy must refuse the address.
mkdir site
cp fixtures/clip.mp4 site/clip.mp4
python3 -m http.server 8812 --bind 0.0.0.0 --directory site 2>>log &
IP=$(hostname -I | awk '{print $1}')
for _ in $(seq 50); do curl -fs "http://$IP:8812/" >/dev/null 2>&1 && break; sleep 0.1; done
curl -fs "http://$IP:8812/" >/dev/null 2>&1 || bad "the local site did not start"

SIZE=$(stat -c %s fixtures/clip.mp4)
run_tool test/fetch-open "" "{\"url\":\"http://$IP:8812/clip.mp4\"}"
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "the video from the local site was not downloaded"
[[ "$(jq -r '.artifacts | length' out)" == 1 && "$(jq -r '.artifacts[0].name' out)" == *.mp4 ]] || bad "the download should give one mp4 artifact"
fetch_file clip.mp4
(( $(stat -c %s clip.mp4) == SIZE )) || bad "the downloaded video should have the size of the source file"
[[ "$(jq -r '.result.kind' out)" == video ]] || bad "the result should say the kind video, got $(jq -r '.result.kind' out)"
TITLE=$(jq -r '.result.title // ""' out)
[[ -n "$TITLE" ]] || bad "the result should carry a title"
ok "a direct link gives the video as it is, with the right size, kind and title"

run_tool test/fetch-open "" "{\"url\":\"http://$IP:8812/clip.mp4\",\"kind\":\"audio\"}"
[[ "$(jq -r '.status' out)" == succeeded ]] || bad "the sound was not taken from the local site"
[[ "$(jq -r '.artifacts[0].name' out)" == *.m4a ]] || bad "kind audio should give an m4a artifact, got $(jq -r '.artifacts[0].name' out)"
ok "kind audio takes only the sound as m4a"

run_tool test/fetch-open "" "{\"url\":\"http://$IP:8812/missing.mp4\"}"
MSG=$(jq -r '.error.message // ""' out)
expect_failure "404"
[[ "$MSG" != *"$T"* && "$MSG" != */tmp/* && "$MSG" != */src/* ]] || bad "the failure should not name a sandbox path: $MSG"
ok "a missing file fails with 404 and without a sandbox path"

run_tool test/fetch-closed "" "{\"url\":\"http://$IP:8812/clip.mp4\"}"
expect_failure "the address is not public"
run_tool test/fetch-closed "" '{"url":"http://localhost/clip.mp4"}'
expect_failure "the address is not public"
run_tool test/fetch-closed "" '{"url":"file:///etc/passwd"}'
expect_failure "only http and https"
ok "the package itself refuses private addresses and other schemes"

TOKEN=$(cat data/token)
curl -s -X POST "http://127.0.0.1:$PORT/mcp?groups=documents,-run_status" -H "Content-Type: application/json" -H "Authorization: Bearer $TOKEN" \
    -d '{"jsonrpc": "2.0", "id": 1, "method": "tools/list"}' >out
[[ "$(jq -c '[.result.tools[].name]' out)" == '["document_text"]' ]] || bad "the tools offered on /mcp in group documents are not just document_text"
ok "the tool is offered on /mcp in the documents group"

curl -s -X POST "http://127.0.0.1:$PORT/mcp?groups=code,-run_status" -H "Content-Type: application/json" -H "Authorization: Bearer $TOKEN" \
    -d '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}' >out
[[ "$(jq -c '[.result.tools[].name]' out)" == '["run_python"]' ]] || bad "the tools offered on /mcp in group code are not just run_python"
ok "the tool is offered on /mcp in the code group"

curl -s -X POST "http://127.0.0.1:$PORT/mcp?groups=media,-run_status" -H "Content-Type: application/json" -H "Authorization: Bearer $TOKEN" \
    -d '{"jsonrpc": "2.0", "id": 3, "method": "tools/list"}' >out
[[ "$(jq -c '[.result.tools[].name]' out)" == '["add_audio","convert_media","join_media"]' ]] || bad "the tools offered on /mcp in group media are not add_audio, convert_media and join_media: $(cat out)"
ok "the tools are offered on /mcp in the media group"
