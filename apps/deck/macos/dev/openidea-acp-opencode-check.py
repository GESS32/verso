#!/usr/bin/env python3
"""Regression check for the opencode backend of apps/deck/macos/Resources/openidea-acp.py."""

import json
import os
import queue
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading

WRAPPER = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                      "..", "Resources", "openidea-acp.py")

FAKE_OPENCODE = '''
import json, sys

if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.stderr.write("fake opencode: expected 'acp'\\n")
    sys.exit(2)
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    try:
        msg = json.loads(raw)
    except ValueError:
        continue
    if not isinstance(msg, dict) or "id" not in msg:
        continue
    method = msg.get("method")
    if method == "initialize":
        result = {"protocolVersion": 1,
                  "agentCapabilities": {"loadSession": True}}
    elif method == "session/new":
        note = {"jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "ses_a",
                           "update": {"sessionUpdate": "usage_update",
                                      "used": 9000, "size": 200000}}}
        print(json.dumps(note))
        sys.stdout.flush()
        result = {"sessionId": "ses_a"}
    else:
        result = {"echo": method}
    print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}))
    sys.stdout.flush()
'''


def estimate(text):
    return len(text) // 4


# The tool part of ses_a: its input estimate is derived, never hardcoded.
TOOL_RESULT_TOKENS = estimate(json.dumps({"p": "x"})) + estimate("r" * 2000)
SA_TOTAL = 6350  # base 6150 from the assistant usage + 200 synthetic tail
SA_CATEGORIES = {"System prompt": estimate("d" * 400),
                 "Project instructions": estimate("p" * 1200) + estimate("i" * 800),
                 "Messages": 2 * estimate("u" * 400),
                 "Tool results": TOOL_RESULT_TOKENS}
SA_CATEGORIES["Tools and other"] = SA_TOTAL - sum(SA_CATEGORIES.values())
SB_CATEGORIES = {"Compacted summary": estimate("s" * 1200),
                 "Messages": 2 * estimate("u" * 400)}


def fail(what, expected, got):
    sys.stderr.write("openidea-acp-opencode-check: FAIL: %s (expected %r, got %r)\n"
                     % (what, expected, got))
    sys.stderr.flush()
    sys.exit(1)


def check(what, expected, got):
    if got != expected:
        fail(what, expected, got)


def write_json(path, value):
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(value, fh)


def add_message(conn, sid, mid, kind, seq, data, parts=()):
    conn.execute("insert into session_message values (?, ?, ?, ?, ?)",
                 (mid, sid, kind, seq, json.dumps(data)))
    for ordinal, (ptype, pdata) in enumerate(parts):
        conn.execute("insert into session_part values (?, ?, ?, ?, ?, ?)",
                     (mid, sid, ordinal, ptype, seq * 100 + ordinal,
                      json.dumps(pdata)))


def write_db(root):
    path = os.path.join(root, "opencode.db")
    conn = sqlite3.connect(path)
    conn.executescript(
        "create table session_v2 (id text);"
        "create table session_message (id text, session_id text, type text,"
        " seq integer, data text);"
        "create table session_part (message_id text, session_id text,"
        " ordinal integer, type text, time_created integer, data text);"
        "create table instruction_state (session_id text, current_values text);"
        "create table instruction_blob (hash text, value text);")
    conn.execute("insert into session_v2 values ('ses_a')")
    conn.execute("insert into session_v2 values ('ses_b')")
    add_message(conn, "ses_a", "m1", "user", 0, {"text": "u" * 400})
    add_message(conn, "ses_a", "m2", "assistant", 1, {
        "model": {"id": "chat", "providerID": "verso"},
        "tokens": {"input": 5000, "output": 100, "reasoning": 50,
                   "cache": {"read": 1000, "write": 0}}},
        [("text", {"type": "text", "text": "a" * 400}),
         ("reasoning", {"type": "reasoning", "text": "z" * 4000}),
         ("tool", {"type": "tool", "state": {
             "input": {"p": "x"},
             "content": [{"type": "text", "text": "r" * 2000}]}})])
    add_message(conn, "ses_a", "m3", "synthetic", 2,
                {"text": "i" * 800,
                 "metadata": {"instruction": {"paths": ["/x/AGENTS.md"]}}})
    add_message(conn, "ses_a", "m4", "idle", 3, {})
    conn.execute("insert into instruction_state values (?, ?)", ("ses_a", json.dumps(
        {"core/instructions": "h1", "core/date": "h2"})))
    conn.execute("insert into instruction_blob values (?, ?)", ("h1", "p" * 1200))
    conn.execute("insert into instruction_blob values (?, ?)", ("h2", "d" * 400))
    add_message(conn, "ses_b", "m1", "user", 0, {"text": "u" * 400})
    add_message(conn, "ses_b", "m2", "assistant", 1, {
        "tokens": {"input": 3000, "output": 0, "reasoning": 0,
                   "cache": {"read": 0, "write": 0}}},
        [("text", {"type": "text", "text": "a" * 400})])
    add_message(conn, "ses_b", "m3", "user", 2, {"text": "v" * 400})
    add_message(conn, "ses_b", "m4", "compaction", 3,
                {"metadata": {"keepID": "m3"}, "summary": "s" * 1200})
    add_message(conn, "ses_b", "m5", "user", 4, {"text": "w" * 400})
    conn.commit()
    conn.close()
    return path


def write_config(root):
    path = os.path.join(root, "opencode.json")
    write_json(path, {"model": "verso/chat#high",
                      "providers": {"verso": {"models": {"chat": {
                          "limit": {"context": 200000, "output": 16000}}}}},
                      "compaction": {"auto": True, "buffer": 50000}})
    return path


def write_fake(root):
    # sys.executable may contain spaces, so launch the fake through /bin/sh.
    code_path = os.path.join(root, "fake_opencode.py")
    with open(code_path, "w", encoding="utf-8") as fh:
        fh.write(FAKE_OPENCODE)
    path = os.path.join(root, "fake-opencode")
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("#!/bin/sh\nexec %s %s \"$@\"\n"
                 % (shlex.quote(sys.executable), shlex.quote(code_path)))
    os.chmod(path, 0o755)
    return path


def make_env(root, db, config):
    env = dict(os.environ)
    env["HOME"] = root
    env["OPENCODE_DB"] = db
    env["OPENCODE_CONFIG"] = config
    env.pop("OPENCODE_BIN", None)
    return env


def run_wrapper(env, args):
    proc = subprocess.Popen([sys.executable, "-I", os.path.normpath(WRAPPER)] + args,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, env=env)
    proc.communicate(b"")
    return proc.returncode


class Wrapper(object):
    """Talks JSON-RPC to the wrapper subprocess."""

    def __init__(self, env, args):
        self.proc = subprocess.Popen(
            [sys.executable, "-I", os.path.normpath(WRAPPER)] + args,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, env=env)
        self.lines = queue.Queue()
        self.stderr = []
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=self._read_stderr, daemon=True).start()

    def _read(self):
        try:
            for line in self.proc.stdout:
                self.lines.put(line)
        finally:
            self.lines.put(None)

    def _read_stderr(self):
        try:
            for chunk in self.proc.stderr:
                self.stderr.append(chunk)
        except Exception:
            pass

    def stderr_text(self):
        text = b"".join(self.stderr).decode("utf-8", "replace").strip()
        return text[-2000:] if text else "<no stderr>"

    def recv(self, timeout=10):
        try:
            line = self.lines.get(timeout=timeout)
        except queue.Empty:
            fail("reading a response line", "a JSON-RPC message",
                 "timeout after %ss; stderr: %s" % (timeout, self.stderr_text()))
        if line is None:
            fail("reading a response line", "a JSON-RPC message",
                 "wrapper stdout closed; stderr: %s" % self.stderr_text())
        return json.loads(line.decode("utf-8", "replace"))

    def request(self, request_id, method, params=None):
        self.proc.stdin.write((json.dumps(
            {"jsonrpc": "2.0", "id": request_id, "method": method,
             "params": params or {}}) + "\n").encode("utf-8"))
        self.proc.stdin.flush()
        notes = []
        while True:
            msg = self.recv()
            if msg.get("id") == request_id:
                return msg, notes
            notes.append(msg)

    def close(self):
        try:
            self.proc.stdin.close()
        except Exception:
            pass
        try:
            code = self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            fail("wrapper exit code", 0, "still running after 10s, killed")
        if code:
            fail("wrapper exit code", 0,
                 "%s; stderr: %s" % (code, self.stderr_text()))
        check("wrapper exit code", 0, code)


def categories(result):
    return dict((item.get("name"), item.get("tokens"))
                for item in result.get("categories") or [])


def check_usage(wrapper, request_id, session_id, expected_total, expected):
    msg, _ = wrapper.request(request_id, "_openidea/context_usage",
                             {"sessionId": session_id})
    result = msg.get("result") or {}
    check("context_usage %s totalTokens" % session_id, expected_total,
          result.get("totalTokens"))
    found = categories(result)
    check("context_usage %s categories" % session_id, expected, found)
    for item in result.get("categories") or []:
        if item.get("group") not in ("System", "User Context"):
            fail("context_usage %s category group" % session_id,
                 "System or User Context", item.get("group"))
        if "kind" not in item:
            fail("context_usage %s category kind" % session_id,
                 "a 'kind' key", item)
    return result


def run_checks(wrapper):
    msg, _ = wrapper.request(1, "initialize")
    caps = (msg.get("result") or {}).get("agentCapabilities") or {}
    check("initialize loadSession", True, caps.get("loadSession"))
    openidea = (caps.get("_meta") or {}).get("openidea") or {}
    check("initialize contextUsage capability", True, openidea.get("contextUsage"))

    msg, notes = wrapper.request(2, "session/new")
    check("session/new ses_a id", "ses_a", (msg.get("result") or {}).get("sessionId"))
    seen = [note.get("params") for note in notes if note.get("method") == "session/update"]
    check("session/new usage notification",
          {"sessionId": "ses_a",
           "update": {"sessionUpdate": "usage_update", "used": 9000,
                      "size": 200000}},
          seen[0] if seen else None)

    first = check_usage(wrapper, 3, "ses_a", SA_TOTAL, SA_CATEGORIES)
    check("context_usage ses_a maxTokens", 200000, first.get("maxTokens"))
    check("context_usage ses_a model", "verso/chat", first.get("model"))
    check("context_usage ses_a autoCompactThreshold", 150000,
          first.get("autoCompactThreshold"))
    check("context_usage ses_a reservedTokens", 16000, first.get("reservedTokens"))
    check("context_usage ses_a isAutoCompactEnabled", True,
          first.get("isAutoCompactEnabled"))

    second = check_usage(wrapper, 4, "ses_b", 500, SB_CATEGORIES)
    check("context_usage ses_b model", "verso/chat", second.get("model"))
    check("context_usage ses_b maxTokens", 200000, second.get("maxTokens"))

    check_usage(wrapper, 5, "ses_nope", 0, {})

    msg, _ = wrapper.request(6, "foo/bar")
    check("forwarded request result", {"echo": "foo/bar"}, msg.get("result"))
    wrapper.close()


def main():
    root = tempfile.mkdtemp(prefix="openidea-acp-opencode-check-")
    try:
        fake = write_fake(root)
        env = make_env(root, write_db(root), write_config(root))
        run_checks(Wrapper(env, ["opencode", "--opencode", fake]))
        check("unknown agent exit code", 2, run_wrapper(env, ["foo"]))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    print("openidea-acp-opencode-check: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
