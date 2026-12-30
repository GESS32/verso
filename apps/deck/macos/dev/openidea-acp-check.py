#!/usr/bin/env python3
"""Regression check for the ACP wrapper apps/deck/macos/Resources/openidea-acp.py."""

import json
import os
import queue
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading

WRAPPER = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                      "..", "Resources", "openidea-acp.py")

FAKE_PI_ACP = '''
import json, sys

SESSIONS = ["s1", "s2", "s3"]
count = 0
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
        session_id = SESSIONS[count] if count < len(SESSIONS) else "s9"
        count += 1
        note = {"jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": session_id,
                           "update": {"sessionUpdate": "usage_update",
                                      "used": 1000 if session_id == "s3" else 5000,
                                      "size": 100000}}}
        print(json.dumps(note))
        sys.stdout.flush()
        result = {"sessionId": session_id}
    else:
        result = {"echo": method}
    print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}))
    sys.stdout.flush()
'''

S1_CATEGORIES = {"System prompt": 1000, "Project instructions": 200,
                 "Messages": 200, "Tool results": 500, "Tools and other": 3100}
S2_CATEGORIES = {"System prompt": 1000, "Project instructions": 200,
                 "Compacted summary": 300, "Messages": 200,
                 "Tools and other": 3300}
S4_CATEGORIES = {"System prompt": 1000, "Project instructions": 200,
                 "Messages": 200, "Tool results": 500, "Tools and other": 1600}
S5_CATEGORIES = {"System prompt": 1000, "Project instructions": 200,
                 "Messages": 200, "Tool results": 500}


def fail(what, expected, got):
    sys.stderr.write("openidea-acp-check: FAIL: %s (expected %r, got %r)\n"
                     % (what, expected, got))
    sys.stderr.flush()
    sys.exit(1)


def check(what, expected, got):
    if got != expected:
        fail(what, expected, got)


def write_json(path, value):
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(value, fh)


def write_lines(path, lines):
    with open(path, "w", encoding="utf-8") as fh:
        for line in lines:
            fh.write(line + "\n")


def message(entry_id, role, content, usage=None):
    entry = {"type": "message", "id": entry_id,
             "message": {"role": role, "content": content}}
    if usage is not None:
        entry["message"]["usage"] = usage
    return json.dumps(entry)


def session_lines(compacted):
    head = ['{"type":"model_change","provider":"verso","modelId":"m1"}',
            json.dumps({"type": "message", "id": "sys", "message": {
                "role": "system", "sections": {
                    "preamble": "x" * 4000, "project_context": "p" * 800,
                    "tools": "t" * 4000}}})]
    body = [
        message("u1", "user", [{"type": "text", "text": "u" * 400}]),
        message("a1", "assistant", [{"type": "text", "text": "a" * 400}]),
        message("r1", "toolResult", [{"type": "text", "text": "r" * 2000}]),
    ]
    if compacted:
        body.append(message("u2", "user", "v" * 400))
        body.append(json.dumps({"type": "compaction", "firstKeptEntryId": "u2",
                                "summary": "s" * 1200}))
        body.append(message("a2", "assistant", [{"type": "text", "text": "b" * 400}]))
    else:
        body.append("not json")
    return head + body


def s4_lines():
    """Same as s1, but the assistant message carries a real usage total."""
    return session_lines(False)[:2] + [
        message("u1", "user", [{"type": "text", "text": "u" * 400}]),
        message("a1", "assistant", [{"type": "text", "text": "a" * 400}],
                {"totalTokens": 3000}),
        message("r1", "toolResult", [{"type": "text", "text": "r" * 2000}]),
    ]


def write_home(root):
    home = os.path.join(root, "home")
    agent = os.path.join(home, ".pi", "agent")
    os.makedirs(agent)
    os.makedirs(os.path.join(home, ".pi", "pi-acp"))
    write_json(os.path.join(agent, "settings.json"), {
        "defaultProvider": "verso", "defaultModel": "m1",
        "compaction": {"modelOverrides": {"verso/m1": {"reserveTokens": 60000}}}})
    write_json(os.path.join(agent, "models.json"), {
        "providers": {"verso": {"models": [
            {"id": "m1", "maxTokens": 32768, "contextWindow": 100000}]}}})
    first = os.path.join(root, "s1.jsonl")
    second = os.path.join(root, "s2.jsonl")
    fourth = os.path.join(root, "s4.jsonl")
    write_lines(first, session_lines(False))
    write_lines(second, session_lines(True))
    write_lines(fourth, s4_lines())
    write_json(os.path.join(home, ".pi", "pi-acp", "session-map.json"), {
        "version": 1,
        "sessions": {"s1": {"sessionFile": first},
                     "s2": {"sessionFile": second},
                     "s3": {"sessionFile": first},
                     "s4": {"sessionFile": fourth},
                     "s5": {"sessionFile": first}}})
    return home


def write_fake(root):
    # sys.executable may contain spaces, so launch the fake through /bin/sh.
    code_path = os.path.join(root, "fake_pi_acp.py")
    with open(code_path, "w", encoding="utf-8") as fh:
        fh.write(FAKE_PI_ACP)
    path = os.path.join(root, "fake-pi-acp")
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("#!/bin/sh\nexec %s %s \"$@\"\n"
                 % (shlex.quote(sys.executable), shlex.quote(code_path)))
    os.chmod(path, 0o755)
    return path


class Wrapper(object):
    """Talks JSON-RPC to the wrapper subprocess."""

    def __init__(self, root, fake, home):
        env = dict(os.environ)
        env["HOME"] = home
        env.pop("PI_ACP", None)
        self.proc = subprocess.Popen(
            [sys.executable, "-I", os.path.normpath(WRAPPER), "pi",
             "--pi-acp", fake],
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

    def send(self, obj):
        self.proc.stdin.write((json.dumps(obj) + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def request(self, request_id, method, params=None):
        self.send({"jsonrpc": "2.0", "id": request_id, "method": method,
                   "params": params or {}})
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


def check_initialize(wrapper):
    msg, _ = wrapper.request(1, "initialize")
    caps = (msg.get("result") or {}).get("agentCapabilities") or {}
    check("initialize loadSession", True, caps.get("loadSession"))
    openidea = (caps.get("_meta") or {}).get("openidea") or {}
    check("initialize contextUsage capability", True, openidea.get("contextUsage"))


def check_new_session(wrapper, request_id, session_id, usage):
    msg, notes = wrapper.request(request_id, "session/new")
    check("session/new %s id" % session_id, session_id,
          (msg.get("result") or {}).get("sessionId"))
    seen = [note.get("params") for note in notes
            if note.get("method") == "session/update"]
    expected = {"sessionId": session_id,
                "update": {"sessionUpdate": "usage_update",
                           "used": usage, "size": 100000}}
    check("session/new %s usage notification" % session_id, expected,
          seen[0] if seen else None)


def check_usage(wrapper, request_id, session_id, expected_total=None,
                expected_categories=None):
    msg, _ = wrapper.request(request_id, "_openidea/context_usage",
                             {"sessionId": session_id})
    result = msg.get("result") or {}
    if expected_total is not None:
        check("context_usage %s totalTokens" % session_id, expected_total,
              result.get("totalTokens"))
    if expected_categories is not None:
        found = categories(result)
        check("context_usage %s categories" % session_id, expected_categories, found)
        for item in result.get("categories") or []:
            if item.get("group") not in ("System", "User Context"):
                fail("context_usage %s category group" % session_id,
                     "System or User Context", item.get("group"))
            if "kind" not in item:
                fail("context_usage %s category kind" % session_id,
                     "a 'kind' key", item)
    return result


def run_checks(wrapper):
    check_initialize(wrapper)
    check_new_session(wrapper, 2, "s1", 5000)
    first = check_usage(wrapper, 3, "s1", 5000, S1_CATEGORIES)
    check("context_usage s1 maxTokens", 100000, first.get("maxTokens"))
    check("context_usage s1 model", "verso/m1", first.get("model"))
    check("context_usage s1 isAutoCompactEnabled", True,
          first.get("isAutoCompactEnabled"))
    check("context_usage s1 autoCompactThreshold", 40000,
          first.get("autoCompactThreshold"))
    check("context_usage s1 reservedTokens", 32768, first.get("reservedTokens"))

    check_new_session(wrapper, 4, "s2", 5000)
    check_usage(wrapper, 5, "s2", 5000, S2_CATEGORIES)

    check_new_session(wrapper, 6, "s3", 1000)
    third = check_usage(wrapper, 7, "s3", 1000)
    total = sum(categories(third).values())
    if total != 1000:
        fail("context_usage s3 category sum", "1000", total)
    check("context_usage s3 no filler category", False,
          "Tools and other" in categories(third))

    # s4/s5 are loaded sessions: no session/new, so pi never sent usage_update.
    check_usage(wrapper, 8, "s4", 3500, S4_CATEGORIES)
    check_usage(wrapper, 9, "s5", 1900, S5_CATEGORIES)

    unknown = check_usage(wrapper, 10, "nope", 0, {})
    check("context_usage nope model", "verso/m1", unknown.get("model"))
    check("context_usage nope maxTokens", 100000, unknown.get("maxTokens"))
    check("context_usage nope autoCompactThreshold", 40000,
          unknown.get("autoCompactThreshold"))

    msg, _ = wrapper.request(11, "foo/bar")
    check("forwarded request result", {"echo": "foo/bar"}, msg.get("result"))
    wrapper.close()


def main():
    root = tempfile.mkdtemp(prefix="openidea-acp-check-")
    try:
        fake = write_fake(root)
        home = write_home(root)
        run_checks(Wrapper(root, fake, home))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    print("openidea-acp-check: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
