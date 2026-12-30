#!/usr/bin/env python3
"""Coding agents on the station's chat model, through Verso Deck's proxy (127.0.0.1:8077 → the station's /v1).

  verso-claude   [ARGS…]   Claude Code with settings, sessions and memory of its own (~/.claude-verso); the usual one, with
                           its Anthropic login, is not touched. Permissions and arguments are those of `claude`
  verso-pi       [ARGS…]   pi without MCP, rules, skills and extensions; it runs commands without asking
  verso-opencode [ARGS…]   OpenCode; asks only before what its own config calls dangerous

If the station's chat engine is off, it is started. When that would stop something else on the station, the command asks
in a terminal and otherwise exits with code 3: ask the user, then `verso station start ENGINE --yes`.

apps/deck/macos/build-app.sh puts this file into Verso Deck.app and links the three names from ~/bin.
"""
import json
import os
import pathlib
import shlex
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request

HOME = pathlib.Path.home()
ME = pathlib.Path(__file__).resolve()
START_WAIT = 120  # seconds for the model to answer after its engine has started
INSTALL = {"claude": "Claude Code", "pi": "brew install pi-coding-agent", "opencode": "brew install opencode"}


def fail(text, code=1):
    print(text, file=sys.stderr)
    sys.exit(code)


# --- the model

def deck():
    """(url, key) of Deck's chat proxy."""
    # Deck, started from Finder, does not see what the shell exports: its file is in ~/.config even with XDG_CONFIG_HOME set
    path = HOME / ".config/verso/deck-chat.json"
    other = pathlib.Path(os.environ.get("XDG_CONFIG_HOME") or HOME / ".config") / "verso/deck-chat.json"
    if other.is_file():
        path = other
    try:
        d = json.loads(path.read_text())
        return d["url"], d["key"]
    except (OSError, ValueError, KeyError):
        fail("Verso Deck has not set up its chat proxy: open it and turn on pi or OpenCode in Settings → Integrations")


def model(url, key):
    """The first model of /v1/models; None — Deck is there, the model is not."""
    req = urllib.request.Request(url + "/models", headers={"Authorization": f"Bearer {key}"})
    try:
        # never through a proxy of the system or the shell: the address is this Mac's own
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=10) as r:
            models = json.load(r).get("data") or []
        return models[0] if models else None
    except urllib.error.HTTPError as e:
        if e.code == 401:
            fail("Verso Deck refused the key of deck-chat.json: restart Deck")
        return None
    except (OSError, ValueError):
        fail("Verso Deck does not answer: open it, with pi or OpenCode turned on in Settings → Integrations")


def start_engine():
    verso = shutil.which("verso") or shutil.which("verso", path=str(HOME / "bin"))
    if not verso:
        fail("the chat model is off, and there is no verso command to start it: start it from the menu of Verso Deck, or install the command: brew install gess32/tap/verso")
    p = subprocess.run([verso, "--json", "station", "status"], stdout=subprocess.PIPE)
    if p.returncode:
        sys.exit(p.returncode)
    engine = next((e for e in json.loads(p.stdout)["engines"] if e.get("kind") == "chat"), None)
    if not engine:
        fail("the station has no chat engine")
    start = [verso, "station", "start", engine["engine_id"]]
    print(f"starting {engine.get('title') or engine['engine_id']}", file=sys.stderr)
    code = subprocess.run(start, stdout=sys.stderr).returncode
    if code == 3 and sys.stdin.isatty() and sys.stderr.isatty():
        print("Stop it and continue? [y/N] ", end="", file=sys.stderr, flush=True)
        if sys.stdin.readline().strip().lower() == "y":
            code = subprocess.run(start + ["--yes"], stdout=sys.stderr).returncode
    if code:
        sys.exit(code)


def ready():
    """(url, key, model) with the engine running."""
    url, key = deck()
    m = model(url, key)
    if not m:
        start_engine()
        end = time.time() + START_WAIT
        while not (m := model(url, key)):
            if time.time() > end:
                fail(f"the model did not answer through Verso Deck in {START_WAIT} seconds")
            time.sleep(2)
    return url, key, m


def agent_config(url, key, agent):
    """Point the agent at the running preset; its other settings stay."""
    if subprocess.run([sys.executable, "-I", str(ME.with_name("agent-config.py")), "--url", url, agent],
                      env=dict(os.environ, VERSO_DECK_KEY=key), stdout=subprocess.DEVNULL).returncode:
        fail(f"the config of {agent} was not written")


# --- the agents: each returns (arguments before the user's, environment)

def claude():
    url, key, m = ready()
    ctx = int(m.get("context_length") or 32768)
    d = HOME / ".claude-verso"
    d.mkdir(exist_ok=True)
    rules = HOME / ".claude/CLAUDE.md"  # the user's general rules hold here too
    if rules.is_file() and not os.path.lexists(d / "CLAUDE.md"):
        (d / "CLAUDE.md").symlink_to(rules)
    if not (d / ".claude.json").exists():  # no first-run wizard: there is no account to log in to
        (d / ".claude.json").write_text('{"hasCompletedOnboarding": true}\n')
    path = d / "settings.json"
    try:
        settings = json.loads(path.read_text())
    except FileNotFoundError:
        settings = {}
    except ValueError as e:
        fail(f"{path} is not valid JSON, fix it first: {e}")
    line = {"type": "command", "command": f"python3 -I {shlex.quote(str(ME))} --statusline", "padding": 0}
    if settings.get("statusLine") != line:
        settings["statusLine"] = line
        tmp = path.with_suffix(".tmp")
        tmp.write_text(json.dumps(settings, ensure_ascii=False, indent=2) + "\n")
        tmp.replace(path)
    env = dict(os.environ)
    env.pop("ANTHROPIC_API_KEY", None)
    for name in ("ANTHROPIC_MODEL", "ANTHROPIC_SMALL_FAST_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL",
                 "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL", "CLAUDE_CODE_SUBAGENT_MODEL"):
        env[name] = m["id"]
    for name in ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "DISABLE_AUTOUPDATER", "DISABLE_TELEMETRY",
                 "DISABLE_ERROR_REPORTING", "DISABLE_NON_ESSENTIAL_MODEL_CALLS"):
        env[name] = "1"
    env.update(CLAUDE_CONFIG_DIR=str(d), ANTHROPIC_BASE_URL=url[:-3] if url.endswith("/v1") else url,
               ANTHROPIC_AUTH_TOKEN=key, CLAUDE_CODE_MAX_CONTEXT_TOKENS=str(ctx),
               CLAUDE_CODE_MAX_OUTPUT_TOKENS=str(131072 if ctx >= 262144 else 32768))
    return [], env


def pi():
    url, key, _ = ready()
    agent_config(url, key, "pi")
    args = ["--no-mcp", "--no-context-files", "--no-skills", "--no-extensions", "--no-prompt-templates", "--no-approve"]
    return args, dict(os.environ, PI_OFFLINE="1", PI_SKIP_VERSION_CHECK="1")


def opencode():
    url, key, _ = ready()
    agent_config(url, key, "opencode")
    return [], dict(os.environ)


# --- Claude Code's status line: the model and how full its window is

def statusline():
    d = json.load(sys.stdin)
    window = d.get("context_window") or {}
    ctx = int(os.environ.get("CLAUDE_CODE_MAX_CONTEXT_TOKENS") or window.get("context_window_size") or 131072)
    usage = window.get("current_usage") or {}
    used = sum(int(usage.get(k) or 0) for k in ("input_tokens", "cache_creation_input_tokens",
                                                "cache_read_input_tokens", "output_tokens"))
    share = min(100.0, 100.0 * used / ctx)

    def short(n):
        return f"{n / 1048576:g}M" if n >= 1048576 else f"{n / 1024:.0f}k" if n >= 1024 else str(n)
    full = round(share / 10)
    color = 31 if share >= 85 else 33 if share >= 60 else 35
    name = (d.get("model") or {}).get("id") or ""
    folder = os.path.basename((d.get("workspace") or {}).get("current_dir") or d.get("cwd") or "")
    print(f"\033[1m{name}\033[0m · \033[{color}m{'█' * full}{'░' * (10 - full)}\033[0m "
          f"{short(used)}/{short(ctx)} ({share:.0f}%) · {folder}")


def main():
    if sys.argv[1:] == ["--statusline"]:
        return statusline()
    agent = os.path.basename(sys.argv[0])[len("verso-"):]
    agents = {"claude": claude, "pi": pi, "opencode": opencode}
    if agent not in agents:
        fail(__doc__.strip(), 2)
    if not shutil.which(agent):
        fail(f"no {agent} command ({INSTALL[agent]})")
    args, env = agents[agent]()
    # the agents, too, must reach Deck past a proxy set in the shell
    direct = env.get("no_proxy") or env.get("NO_PROXY")
    env["no_proxy"] = env["NO_PROXY"] = f"{direct},127.0.0.1" if direct else "127.0.0.1"
    os.execvpe(agent, [agent, *args, *sys.argv[1:]], env)


if __name__ == "__main__":
    main()
