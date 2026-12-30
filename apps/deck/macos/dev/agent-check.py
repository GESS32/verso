#!/usr/bin/env python3
"""Checks of verso-agent.py: a home of its own, a mock of Deck's proxy, and stubs instead of verso and the agents.
Nothing reaches the station, the user's configs or sessions. Run by build-app.sh --check."""
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

SCRIPT = pathlib.Path(__file__).resolve().parent.parent / "Resources/verso-agent.py"
MODEL = {"id": "test-model", "context_length": 524288}
up = True

# a stub writes how it was called; verso answers as the station does and "starts" the model
STUB = """#!/usr/bin/env python3
import json, os, pathlib, sys, urllib.request
home = pathlib.Path.home(); name = os.path.basename(sys.argv[0]); args = sys.argv[1:]
with open(home / "calls", "a") as f:
    f.write(json.dumps({"name": name, "args": args, "env": dict(os.environ)}) + "\\n")
if name == "verso":
    if "status" in args:
        print(json.dumps({"engines": [{"engine_id": "draw", "kind": "images"}, {"engine_id": "talk", "kind": "chat"}]}))
    elif os.environ.get("REFUSE"):
        sys.exit(3)
    else:
        urllib.request.urlopen(os.environ["DECK"] + "/up").read()
"""


class Deck(BaseHTTPRequestHandler):
    def do_GET(self):
        global up
        if self.path == "/up":
            up = True
        code = 200 if self.path == "/up" or up else 502
        if self.path != "/up" and self.headers.get("Authorization") != "Bearer k":
            code = 401
        body = json.dumps({"data": [MODEL]}).encode()
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


server = HTTPServer(("127.0.0.1", 0), Deck)
threading.Thread(target=server.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{server.server_port}"
tmp = tempfile.TemporaryDirectory()
home = pathlib.Path(tmp.name) / "a home"  # with a space, as "Verso Deck.app" has
(home / "bin").mkdir(parents=True)
(home / ".config/verso").mkdir(parents=True)
(home / ".claude").mkdir()
(home / ".claude/CLAUDE.md").write_text("rules\n")
for name in ("verso", "claude", "pi", "opencode"):
    (home / "bin" / name).write_text(STUB)
    (home / "bin" / name).chmod(0o755)
for name in ("claude", "pi", "opencode"):
    (home / f"bin/verso-{name}").symlink_to(SCRIPT)


def config(address=url, key="k"):
    (home / ".config/verso/deck-chat.json").write_text(json.dumps({"url": address + "/v1", "key": key}))


def run(name, *args, **env):
    """(exit code, calls of the stubs, stderr)"""
    calls = home / "calls"
    calls.unlink(missing_ok=True)
    p = subprocess.run([str(home / "bin" / name), *args], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30,
                       env={"HOME": str(home), "PATH": f"{home}/bin:/usr/bin:/bin", "DECK": url, "ANTHROPIC_API_KEY": "x", **env})
    return p.returncode, [json.loads(x) for x in calls.read_text().splitlines()] if calls.exists() else [], p.stderr


def check(what, ok, info=""):
    if not ok:
        sys.exit(f"FAIL  {what}: {info}")


config()
code, calls, err = run("verso-claude", "-p", "two words")
env = calls[-1]["env"] if calls else {}
check("claude gets the arguments as they are", code == 0 and [(c["name"], c["args"]) for c in calls] == [("claude", ["-p", "two words"])], (code, err))
check("claude talks to Deck only", env["ANTHROPIC_BASE_URL"] == url and env["ANTHROPIC_AUTH_TOKEN"] == "k" and "ANTHROPIC_API_KEY" not in env)
check("claude gets the model and its window", env["ANTHROPIC_MODEL"] == env["CLAUDE_CODE_SUBAGENT_MODEL"] == "test-model"
      and env["CLAUDE_CODE_MAX_CONTEXT_TOKENS"] == "524288" and env["CLAUDE_CODE_MAX_OUTPUT_TOKENS"] == "131072")
own = home / ".claude-verso"
check("claude has its own config with the general rules", env["CLAUDE_CONFIG_DIR"] == str(own) and (own / "CLAUDE.md").read_text() == "rules\n")
settings = json.loads((own / "settings.json").read_text())
p = subprocess.run(settings["statusLine"]["command"], shell=True, text=True, capture_output=True, input=json.dumps(
    {"model": {"id": "test-model"}, "cwd": "/x/work", "context_window": {"context_window_size": 1000, "current_usage": {"input_tokens": 700}}}),
    env={"PATH": "/usr/bin:/bin"})
check("the status line runs", "test-model" in p.stdout and "700/1000 (70%) · work" in p.stdout, p.stdout + p.stderr)
(own / "settings.json").write_text(json.dumps({**settings, "permissions": {"allow": ["Read"]}}))
run("verso-claude")
check("the user's settings stay", json.loads((own / "settings.json").read_text())["permissions"] == {"allow": ["Read"]})
(own / "settings.json").write_text("{broken")
code, calls, err = run("verso-claude")
check("a broken settings file is not overwritten", code == 1 and not calls and (own / "settings.json").read_text() == "{broken", err)
(own / "settings.json").unlink()

sessions = home / ".pi/agent/sessions"
for name, age in (("old/a.jsonl", 8), ("new/b.jsonl", 6)):
    (sessions / name).parent.mkdir(parents=True)
    (sessions / name).write_text("{}")
    os.utime(sessions / name, (time.time() - age * 86400,) * 2)
code, calls, err = run("verso-pi", "task")
check("pi runs with its flags", code == 0 and calls[-1]["args"][0] == "--no-mcp" and calls[-1]["args"][-1] == "task"
      and calls[-1]["env"]["PI_OFFLINE"] == "1", (code, err))
check("pi's config points at Deck", url in (home / ".pi/agent/models.json").read_text())
check("pi: no session is deleted", (sessions / "old/a.jsonl").exists() and (sessions / "new/b.jsonl").exists())

db = home / ".local/share/opencode/opencode.db"
db.parent.mkdir(parents=True)
c = sqlite3.connect(db)
c.execute("CREATE TABLE session_v2 (id TEXT, parent_id TEXT, time_updated INTEGER)")
now = int(time.time() * 1000)
c.executemany("INSERT INTO session_v2 VALUES (?,?,?)", [("old", None, now - 8 * 86400000), ("child", "old", now - 8 * 86400000), ("new", None, now)])
c.commit()
c.close()
code, calls, err = run("verso-opencode", "run", "task")
check("opencode runs and no session is deleted", code == 0 and [x["args"] for x in calls] == [["run", "task"]], (calls, err))

up = False
code, calls, err = run("verso-claude", REFUSE="1")
check("no consent: code 3, nothing is forced, the agent does not start", code == 3 and [x["args"] for x in calls] ==
      [["--json", "station", "status"], ["station", "start", "talk"]], (code, calls, err))
code, calls, err = run("verso-claude")
check("a model that is off is started first", code == 0 and [x["name"] for x in calls] == ["verso", "verso", "claude"], (code, calls, err))
code, calls, err = run("verso-claude", http_proxy="http://127.0.0.1:9", no_proxy="corp", XDG_CONFIG_HOME=str(home / "other"))
check("a proxy and XDG_CONFIG_HOME of the shell do not hide Deck", code == 0 and calls[-1]["env"]["NO_PROXY"] == "corp,127.0.0.1", (code, calls, err))
config(key="wrong")
check("a wrong key is told apart", run("verso-claude")[::2] == (1, "Verso Deck refused the key of deck-chat.json: restart Deck\n"))
config(address="http://127.0.0.1:9")
code, calls, err = run("verso-claude")
check("no Deck: says so, starts nothing", code == 1 and not calls and "does not answer" in err, (code, calls, err))
print("agent checks passed")
