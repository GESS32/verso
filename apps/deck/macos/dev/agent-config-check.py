#!/usr/bin/env python3
"""What Resources/agent-config.py does to the settings of pi and OpenCode, in throwaway homes against a stand-in for
/v1/models. The user's own values must survive whatever happens: both agents at once, a crash, edits in between.
    apps/deck/macos/dev/agent-config-check.py
"""
import http.server
import json
import os
import pathlib
import stat
import subprocess
import sys
import tempfile
import threading

SCRIPT = pathlib.Path(__file__).resolve().parent.parent / "Resources/agent-config.py"
MODEL = "station-a"


class Models(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps({"data": [{"id": MODEL, "context_length": 100000}]}).encode())

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Models)
threading.Thread(target=server.serve_forever, daemon=True).start()
URL = f"http://127.0.0.1:{server.server_port}/v1"
PI = {"theme": "dark", "defaultProvider": "mine", "defaultModel": "m1", "compaction": {"enabled": False, "keep": 1}}
OPENCODE = {"$schema": "https://mine", "model": "mine/m1", "compaction": {"auto": False},
            "agents": {"build": {"temperature": 0.1, "model": "mine/m2"}}}


class Home:
    def __init__(self, root, pi=PI, opencode=OPENCODE):
        self.root = pathlib.Path(tempfile.mkdtemp(dir=root))
        self.pi, self.opencode = self.root / ".pi/agent/settings.json", self.root / ".config/opencode/opencode.json"
        for path, data in ((self.pi, pi), (self.opencode, opencode)):
            path.parent.mkdir(parents=True)
            path.write_text(data if isinstance(data, str) else json.dumps(data))

    def start(self, *args, code=None, key="k"):
        run = [sys.executable, "-I", *(("-c", code, str(SCRIPT)) if code else (str(SCRIPT),)), *args]
        env = {"HOME": str(self.root), "PATH": "/usr/bin:/bin", "VERSO_CONFIG": str(self.root / ".config/verso/config.json"),
               "VERSO_DECK_KEY": key, "http_proxy": "http://127.0.0.1:9"}  # a proxy must not be asked for Deck's own address
        return subprocess.Popen(run, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def write(self, *agents, mcp=True, code=None):
        more = ("--mcp", "http://127.0.0.1:1/mcp") if mcp else ()
        return self.start("--url", URL, *more, *(agents or ("pi", "opencode")), code=code)

    def remove(self, *agents):
        return self.start("--remove", *(agents or ("pi", "opencode")))

    def edit(self, path, **values):
        path.write_text(json.dumps({**json.loads(path.read_text()), **values}))


def ok(process, want=0):
    out, err = process.communicate(timeout=30)
    assert process.returncode == want, f"exit {process.returncode} instead of {want}: {out}{err}"


def same(path, want):
    got = json.loads(path.read_text())
    assert got == want, f"{path.name}: {got} instead of {want}"


# the process ends right before the config of the user is replaced: the state is on the disk, the config is not
CRASH = """
import os, runpy, sys
sys.argv = sys.argv[1:]
real = os.replace
def replace(a, b):
    if not b.endswith("agents-written.json"): os._exit(9)
    real(a, b)
os.replace = replace
runpy.run_path(sys.argv[0], run_name="__main__")
"""


def check(root):
    global MODEL
    # Deck starts one run for each agent at the same moment, on every change of the model
    for _ in range(8):
        h = Home(root)
        for MODEL in ("station-a", "station-b"):
            for p in [h.write("pi"), h.write("opencode")]:
                ok(p)
        assert json.loads(h.pi.read_text())["defaultModel"] == "station-b"
        for p in [h.remove("pi"), h.remove("opencode")]:
            ok(p)
        same(h.pi, PI)
        same(h.opencode, OPENCODE)
    ok(h.remove())
    same(h.pi, PI)

    h = Home(root)
    MODEL = "station-a"
    ok(h.write())
    MODEL = "station-b"
    for agent in ("pi", "opencode"):
        ok(h.write(agent, code=CRASH), 9)
    ok(h.write())
    ok(h.remove())
    same(h.pi, PI)
    same(h.opencode, OPENCODE)
    ok(h.write("pi", code=CRASH), 9)   # and nothing after the crash but switching off
    ok(h.remove())
    same(h.pi, PI)

    # another variant of the station's model is still the station's model
    for again in (False, True):
        h = Home(root)
        ok(h.write())
        h.edit(h.opencode, model="verso/chat#high")
        if again:
            ok(h.write())
        ok(h.remove())
        same(h.opencode, OPENCODE)

    # what the user has chosen since stays, a model together with its provider
    h = Home(root)
    ok(h.write())
    h.edit(h.pi, defaultProvider="other", defaultModel=MODEL)
    h.edit(h.opencode, model="other/m3")
    ok(h.remove())
    same(h.pi, {**PI, "defaultProvider": "other", "defaultModel": MODEL})
    same(h.opencode, {**OPENCODE, "model": "other/m3"})
    ok(h.write())
    ok(h.remove())
    same(h.pi, {**PI, "defaultProvider": "other", "defaultModel": MODEL})

    # the user's own keys beside ours stay, and the replaced ones come back all the same
    h = Home(root)
    ok(h.write())
    h.edit(h.opencode, compaction={**json.loads(h.opencode.read_text())["compaction"], "prune": True})
    ok(h.write())
    assert json.loads(h.opencode.read_text())["compaction"]["prune"] is True
    ok(h.remove())
    same(h.opencode, {**OPENCODE, "compaction": {"auto": False, "prune": True}})

    # a config that was not there is not there again, unless the user has put something into it; one that was gets no key
    h = Home(root, opencode={"username": "me"})
    h.pi.unlink()
    for _ in range(2):
        ok(h.write())
    ok(h.remove())
    left = [p for p in h.root.rglob("*") if p.is_file() and ".config/verso" not in str(p)]
    assert left == [h.opencode], left
    same(h.opencode, {"username": "me"})
    h.opencode.unlink()
    ok(h.write())
    h.edit(h.opencode, username="me")
    ok(h.remove())
    assert json.loads(h.opencode.read_text())["username"] == "me" and not h.pi.exists()

    # what cannot be rewritten without a loss is left alone, and stands in the way only if it matters
    text = '{\n  // mine\n  "model": "mine/m1"\n}\n'
    h = Home(root, opencode=text)
    ok(h.write("opencode"), 3)
    ok(h.remove("opencode"))
    assert h.opencode.read_text() == text
    h.opencode.write_text(text.replace("mine/m1", "verso/chat"))
    ok(h.remove("opencode"), 3)
    servers = h.pi.with_name("mcp.json")
    servers.write_text(text)
    ok(h.write("pi"), 3)
    same(h.pi, PI)
    ok(h.write("pi", mcp=False))
    ok(h.remove("pi"))
    same(h.pi, PI)
    assert servers.read_text() == text
    for odd in ({"compaction": False}, {"compaction": {"modelOverrides": []}}):
        h = Home(root, pi=odd)
        ok(h.write("pi"), 3)
        same(h.pi, odd)
        ok(h.remove("pi"))
    h = Home(root, pi={"compaction": None}, opencode={"providers": None, "mcp": {"servers": None}, "agents": None})
    ok(h.write())
    ok(h.remove())

    # another choice of tools with no model running: only the address of the tools changes, and only where it is written
    home = Home(root)
    before = home.opencode.read_text()
    tools = ("--tools-only", "--mcp", "http://127.0.0.1:1/mcp?groups=none")
    ok(home.start(*tools, "pi", "opencode", key="k2"))
    assert home.opencode.read_text() == before and not (home.pi.parent / "mcp.json").exists(), "written before set up"
    ok(home.write())
    want = {p: json.loads(p.read_text()) for p in (home.pi, home.opencode, home.pi.parent / "mcp.json")}
    entries = want[home.opencode]["mcp"]["servers"]["verso"], want[home.pi.parent / "mcp.json"]["mcpServers"]["verso"]
    for entry in entries:
        entry.update(url="http://127.0.0.1:1/mcp?groups=none", headers={"Authorization": "Bearer k2"})
    ok(home.start(*tools, "pi", "opencode", key="k2"))
    for path, data in want.items():
        same(path, data)
    ok(home.remove())
    same(home.opencode, OPENCODE)

    # a link into the user's dotfiles stays a link, and a private file private
    h = Home(root)
    dotfile = h.root / "dotfile.json"
    h.pi.rename(dotfile)
    dotfile.chmod(0o600)
    h.pi.symlink_to(dotfile)
    ok(h.write())
    assert h.pi.is_symlink() and stat.S_IMODE(dotfile.stat().st_mode) == 0o600
    assert not [p for p in h.root.rglob("*") if ".json." in p.name], "a temporary file is left"


with tempfile.TemporaryDirectory() as folder:
    check(folder)
print("agent config checks passed")
