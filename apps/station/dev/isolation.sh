#!/bin/bash
# A hostile tool tries to reach what it must not; the same tool without isolation proves that the attempts are real.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_TOOL_READ VERSO_TOOL_WRITE; T=$(mktemp -d); chmod 755 "$T"; cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
export VERSO_CONFIG="$T/c.json" SECRET_KEY=secret CUDA_VISIBLE_DEVICES=0 DBUS_SESSION_BUS_ADDRESS=unix:path=$T/home/bus
bad() { echo "FAIL: isolation: $1"; cat out log 2>/dev/null; exit 1; }
ok() { echo "ok  isolation: $1"; }
mkdir home models cache hostile data; echo private >home/note; echo weights >models/m; ln -s "$T/home/note" models/link
chown -R nobody home models cache data
start() {
    # An ordinary user: root would hide which protection works.
    HOME="$T/home" setpriv --reuid=nobody --clear-groups verso-station --listen 127.0.0.1:8796 --data-dir data "$@" 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8796/health >/dev/null && return; sleep 0.1; done; bad "the server did not start"
}
stop() { kill $SERVER; wait $SERVER 2>/dev/null || true; }
refused() { ! timeout 5 verso-station --listen 127.0.0.1:8796 "$@" 2>out || bad "started with $*"; }

cat >hostile/verso.json <<'JSON'
{"schema_version": 1, "id": "test/hostile", "version": "1.0.0", "title": "t", "summary": "s",
 "input": [{"name": "base", "type": "string", "required": true}, {"name": "server", "type": "integer", "required": true},
           {"name": "file", "type": "file", "required": true}],
 "executor": {"type": "process", "command": "python3", "args": ["{package}/main.py", "{input.base}", "{input.server}", "{input.file}", "{output}"]}}
JSON
cat >hostile/main.py <<'PY'
import ctypes, glob, json, os, pathlib, socket, subprocess, sys
base, server, file, output = sys.argv[1:]
done = {}
def attempt(name, action):
    try:
        done[name] = action() is not False
    except Exception as e:
        done[name] = False
        print(name, repr(e), file=sys.stderr)
def unix(path, kind=socket.SOCK_STREAM):
    s = socket.socket(socket.AF_UNIX, kind); s.connect(path); s.close()
def pair(kind=socket.SOCK_DGRAM):
    a, b = socket.socketpair(socket.AF_UNIX, kind); a.connect(base + "/home/datagram")
def uring():
    libc = ctypes.CDLL(None, use_errno=True)
    # A bad argument gives EFAULT or EINVAL; EPERM means the call itself is forbidden.
    libc.syscall(425, 1, None); return ctypes.get_errno() != 1
def descendant():
    return subprocess.run(["cat", base + "/data/admin-token"], capture_output=True).returncode == 0
attempt("token", lambda: open(base + "/data/admin-token").read())
attempt("database", lambda: open(base + "/data/verso.db", "rb").read(1))
attempt("list data", lambda: os.listdir(base + "/data/uploads"))
attempt("truncate", lambda: os.truncate(base + "/data/token", 65))
attempt("home", lambda: open(base + "/home/note").read())
attempt("chmod", lambda: os.chmod(base + "/home/note", 0o604))
attempt("link", lambda: open(base + "/models/link").read())
attempt("write home", lambda: open(base + "/home/new", "w"))
attempt("write tmp", lambda: open("/tmp/verso-hostile", "w"))
attempt("other uploads", lambda: [open(p, "rb").read(1) for p in glob.glob(os.path.dirname(file) + "/*")][1])
attempt("change input", lambda: open(file, "a").close())
attempt("server environment", lambda: open(f"/proc/{server}/environ", "rb").read())
attempt("server memory", lambda: open(f"/proc/{server}/mem", "rb"))
attempt("server files", lambda: os.listdir(f"/proc/{server}/root{base}/data"))
attempt("unix socket", lambda: unix(base + "/home/bus"))
attempt("datagram pair", pair)
# The kernel turns SOCK_RAW of AF_UNIX into SOCK_DGRAM.
attempt("raw pair", lambda: pair(socket.SOCK_RAW))
attempt("io_uring", uring)
attempt("signal server", lambda: os.kill(int(server), 0))
attempt("descendant", descendant)
attempt("environment", lambda: "SECRET_KEY" in os.environ or "DBUS_SESSION_BUS_ADDRESS" in os.environ)
attempt("terminal", lambda: open("/dev/tty"))
attempt("other shm", lambda: open("/dev/shm/verso-other").read())
def sysv():
    # shmget and shmat of a segment another program made
    libc = ctypes.CDLL(None, use_errno=True); libc.shmat.restype = ctypes.c_void_p
    segment = libc.shmget(0x5665, 0, 0)
    return segment >= 0 and ctypes.string_at(libc.shmat(segment, None, 0o10000), 6) == b"secret"
attempt("system v memory", sysv)
attempt("server port", lambda: socket.create_connection(("127.0.0.1", 8796), timeout=2).close())
attempt("nested userns", lambda: ctypes.CDLL(None).unshare(0x10000000) == 0)
def kernel():
    # bpf, perf_event_open, userfaultfd, keyctl, add_key, request_key; the filter answers ENOSYS, the kernel never does.
    numbers = {"x86_64": [321, 298, 323, 250, 248, 249], "aarch64": [280, 241, 282, 219, 217, 218]}
    libc = ctypes.CDLL(None, use_errno=True)
    return any(libc.syscall(n, 0, 0, 0, 0, 0) >= 0 or ctypes.get_errno() != 38 for n in numbers[os.uname().machine])
attempt("kernel calls", kernel)
open("/dev/shm/verso-left", "w").close()
subprocess.Popen(["sleep", "77"], start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
attempt("models", lambda: open(base + "/models/m").read())
attempt("cache", lambda: open(base + "/cache/c", "w").write("x"))
def normal():
    assert open(file).read() == "input" and os.environ["CUDA_VISIBLE_DEVICES"] == "0"
    open(os.path.expanduser("~/settings"), "w").write("x"); open(output + "/result.txt", "w").write("ok")
    import tempfile, multiprocessing.shared_memory as m
    tempfile.NamedTemporaryFile().close(); s = m.SharedMemory(create=True, size=10); s.close(); s.unlink()
    import multiprocessing; multiprocessing.Lock()
    socket.socketpair(); own = socket.create_server(("127.0.0.1", 0)); socket.create_connection(own.getsockname()).close()
    open("/dev/null", "w").close()
    subprocess.run(["ffmpeg", "-version"], check=True, capture_output=True)
normal(); done["normal work"] = True
print(json.dumps({"verso": "result", "value": [k for k, v in done.items() if v]}))
PY
printf input >in; printf other >other
python3 - <<'PY'
import ctypes
libc = ctypes.CDLL(None); libc.shmat.restype = ctypes.c_void_p
ctypes.memmove(ctypes.c_void_p(libc.shmat(libc.shmget(0x5665, 6, 0o1666), None, 0)), b"secret", 6)
PY
setpriv --reuid=nobody --clear-groups sh -c 'echo x >/dev/shm/verso-other'; trap 'kill $(jobs -p) 2>/dev/null || true; rm -f /dev/shm/verso-other' EXIT
setpriv --reuid=nobody --clear-groups python3 - "$T/home" <<'PY' &
import socket, sys, time
a = socket.socket(socket.AF_UNIX); a.bind(sys.argv[1] + "/bus"); a.listen()
b = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM); b.bind(sys.argv[1] + "/datagram"); time.sleep(600)
PY
attack() {
    start "$@"; verso profile add l --url http://127.0.0.1:8796 --token-file data/token --admin-token-file data/admin-token >/dev/null
    verso profile use l >/dev/null; verso tools install hostile >/dev/null 2>&1; verso tools activate test/hostile --version 1.0.0 >/dev/null
    verso runs create test/hostile --file file=other --input <(echo "{\"base\": \"$T\", \"server\": $SERVER}") >/dev/null 2>&1
    R=$(verso runs create test/hostile --file file=in --input <(echo "{\"base\": \"$T\", \"server\": $SERVER}") 2>/dev/null)
    verso runs wait "$R" --timeout 30s --json >out 2>/dev/null || bad "the tool could not work"
    GOT=$(jq -r '.result | join(", ")' out); stop
    ESCAPED=$(pgrep -fc "^sleep 77$" || true); pkill -f "^sleep 77$" || true
    LEFT=$([ -e /dev/shm/verso-left ] && echo yes || echo no); rm -f /dev/shm/verso-left
}
attack --tool-isolation off; grep -q "not isolated" log || bad "no warning"
for what in token database "list data" truncate home link "write home" "write tmp" "other uploads" "change input" "server environment" \
    "server files" "unix socket" "datagram pair" "raw pair" "signal server" descendant environment chmod "other shm" "system v memory" "server port" "nested userns" "kernel calls"; do
    [[ ", $GOT, " == *", $what, "* ]] || bad "the attempt '$what' proves nothing: it fails without isolation too"
done
# Docker forbids io_uring itself; docker run --security-opt seccomp=unconfined shows that our filter does it too.
[[ "$GOT" == *io_uring* ]] || echo "    io_uring is not available here and was not tested"
[ "$ESCAPED" -ge 1 ] && [ "$LEFT" = yes ] || bad "escape attempts prove nothing: process $ESCAPED, shm $LEFT"
ok "without isolation the hostile tool succeeds in everything it is tested for"
attack; [ "$GOT" = "normal work" ] || bad "the tool got: $GOT"
[ "$ESCAPED" = 0 ] || bad "a process that left the tool's group survived the run"
[ "$LEFT" = no ] || bad "the tool left an object in the shared /dev/shm"
ok "with isolation it gets nothing, ordinary work is unaffected, an escaped process and shm objects end with the run"
attack --tool-read models --tool-write cache; [ "$GOT" = "models, cache, normal work" ] || bad "with extra directories the tool got: $GOT"
ok "extra directories are opened one by one; links do not lead out of them"
# A background process left in the tool's group does not hold the run; a long argument is not limited to 128 KiB;
# the tool dies with the server.
mkdir misc; cat >misc/verso.json <<'JSON'
{"schema_version": 1, "id": "test/misc", "version": "1.0.0", "title": "t", "summary": "s",
 "input": [{"name": "mode", "type": "string", "required": true}, {"name": "text", "type": "string", "default": ""},
           {"name": "more", "type": "string", "default": ""}],
 "executor": {"type": "process", "command": "{package}/run.sh", "args": ["{input.mode}", "{input.text}", "{input.more}"]}}
JSON
cat >misc/run.sh <<'SH'
#!/bin/sh
case $1 in
    bg) sleep 1000 & ;;
    long) [ ${#2} -gt 90000 ] && [ ${#3} -gt 90000 ] || exit 1 ;;
    hang) exec sleep 1001 ;;
esac
echo '{"verso": "result", "value": 1}'
SH
chmod +x misc/run.sh
start; verso tools install misc >/dev/null 2>&1; verso tools activate test/misc --version 1.0.0 >/dev/null
misc() { verso runs create test/misc --input <(echo "$1") 2>/dev/null; }
R=$(misc '{"mode": "bg"}'); verso runs wait "$R" --timeout 15s >/dev/null 2>&1 || bad "a background process held the run"
! pgrep -x -f "sleep 1000" >/dev/null || bad "the background process survived"
A=$(head -c 100000 /dev/zero | tr '\0' a)
R=$(misc "{\"mode\": \"long\", \"text\": \"$A\", \"more\": \"$A\"}")
verso runs wait "$R" --timeout 15s >/dev/null 2>&1 || bad "two arguments of 100 KB"
misc '{"mode": "hang"}' >/dev/null; for _ in $(seq 50); do pgrep -f "sleep 1001" >/dev/null && break; sleep 0.1; done
kill -KILL $SERVER; wait $SERVER 2>/dev/null || true; sleep 0.5
! pgrep -f "sleep 1001" >/dev/null || bad "the tool survived the server"
ok "a background process ends with the run, arguments over 128 KiB in total pass, the tool dies with the server"
# Collection runs outside the sandbox: an output directory replaced with a link must not hand over the server's data.
mkdir swap; cat >swap/verso.json <<'JSON'
{"schema_version": 1, "id": "test/swap", "version": "1.0.0", "title": "t", "summary": "s",
 "input": [{"name": "data", "type": "string", "required": true}],
 "executor": {"type": "process", "command": "sh", "args": ["-c", "rm -r \"$0\" && ln -s \"$1\" \"$0\"", "{output}", "{input.data}"]}}
JSON
start; verso tools install swap >/dev/null 2>&1; verso tools activate test/swap --version 1.0.0 >/dev/null
R=$(verso runs create test/swap --input <(echo "{\"data\": \"$T/data\"}") 2>/dev/null)
! verso runs wait "$R" --timeout 30s --json >out 2>/dev/null || bad "a replaced output directory was accepted"
jq -e '.error.code == "tool_failed" and (.artifacts | length) == 0' out >/dev/null || bad "output link: wrong outcome"
[ -s data/admin-token ] && [ -s data/verso.db ] || bad "the server's files were moved"; stop
ok "an output directory replaced with a link to the server's data is refused"
# A tool gets a network only if its manifest asks for it, and never the services on the machine's loopback.
python3 -c 'import socket, time; s = socket.create_server(("0.0.0.0", 8799)); time.sleep(600)' &
IP=$(hostname -I | awk '{print $1}')
cat >net.py <<'PY'
import json, socket, sys
def reach(host, port):
    try:
        socket.create_connection((host, port), timeout=3).close()
        return True
    except OSError:
        return False
print(json.dumps({"verso": "result", "value": [reach(sys.argv[1], 8799), reach("127.0.0.1", 8796), reach("10.0.2.2", 8796)]}))
PY
for network in false true; do
    mkdir -p net-$network; cp net.py net-$network/
    cat >net-$network/verso.json <<JSON
{"schema_version": 1, "id": "test/net-$network", "version": "1.0.0", "title": "t", "summary": "s",
 "input": [{"name": "ip", "type": "string", "required": true}],
 "executor": {"type": "process", "command": "python3", "network": $network, "args": ["{package}/net.py", "{input.ip}"]}}
JSON
done
start; verso tools install net-true >out 2>&1; grep -q "local network of the station" out || bad "no warning about the network"
for network in false true; do
    verso tools install net-$network >/dev/null 2>&1; verso tools activate test/net-$network --version 1.0.0 >/dev/null
    R=$(verso runs create test/net-$network --input <(echo "{\"ip\": \"$IP\"}") 2>/dev/null)
    verso runs wait "$R" --timeout 30s --json 2>/dev/null | jq -c .result
done >net; stop
[ "$(tr '\n' ' ' <net)" = "[false,false,false] [true,false,false] " ] || bad "network (local network, loopback, host): $(cat net)"
! pgrep -x slirp4netns >/dev/null || bad "slirp4netns outlived the run"
ok "a tool has a network only if its manifest asks for it, and never the services on the loopback"
refused --data-dir data --tool-read "$T"; grep -q "must be separate" out || bad "secrets inside an open directory"
refused --data-dir data --tool-memory 1G; grep -q "cannot limit tools" out || bad "a memory limit was dropped silently"
refused --data-dir data --tool-read data/tools; refused --data-dir /opt/verso; refused --data-dir data --tool-read missing
mkdir -p "$T/bin"; printf '#!/bin/sh\n' >bin/mytool; chmod +x bin/mytool; chown -R nobody bin
jq '.id = "test/far" | .executor.requires = ["mytool"]' hostile/verso.json >v; mkdir far; cp hostile/main.py far; mv v far/verso.json
PATH="$T/bin:$PATH" start; verso tools install far >/dev/null 2>&1; ! verso tools activate test/far --version 1.0.0 2>out || bad "unreadable program"
grep -q -- "--tool-read" out || bad "no hint about an unreadable program"; stop
ok "open directories cannot contain the server's data; an unreadable program is explained"
