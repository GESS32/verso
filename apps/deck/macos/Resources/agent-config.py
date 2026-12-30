#!/usr/bin/env python3
"""Point pi and OpenCode at the station's chat model: its name, its context window and the settings that depend on it.

The model comes from GET <url>/models, so the configs follow the running preset. Only the provider's part of each
config is written; the user's agents, permissions and other providers stay. Used by `verso-pi`, `verso-opencode`
(verso-agent.py) and by Verso Deck itself whenever the preset changes. With --mcp the agents also get
Verso Deck's MCP server "verso": the station's tools for agents, such as web search, through Deck (/mcp).

What depends on the station's model rather than on this script lives in `agents.json`, next to the state file
(`~/.config/verso/agents.json`, or the directory of $VERSO_CONFIG): reasoning levels and budgets, compaction sizes (docs: docs/deck.md).

Verso Deck's pi and opencode integrations are switchable: switching one on calls this script to write, switching it
off calls it with --remove, which takes back what was written and puts back the values it replaced; a file it made is
deleted if nothing else is in it. Only an object that was empty before may be gone. A config that is not plain JSON, one with comments for example, is never written: exit code 3.

  agent-config.py --url http://127.0.0.1:8077/v1 [--mcp http://127.0.0.1:8077/mcp] [--only-existing] pi opencode
  agent-config.py --tools-only --mcp URL [--only-existing] pi opencode     # another choice of tools, no model needed
  agent-config.py --remove [--only-existing] pi opencode

The key of Deck's proxy comes in $VERSO_DECK_KEY: arguments are seen by every user of this Mac.
"""
import argparse
import contextlib
import fcntl
import json
import os
import shutil
import sys
import tempfile
import urllib.request


def model(url, key):
    req = urllib.request.Request(url.rstrip("/") + "/models", headers={"Authorization": f"Bearer {key}"})
    # never through a proxy of the system or the shell: the address is this Mac's own
    with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=10) as r:
        m = json.load(r)["data"][0]
    ctx = int(m.get("context_length") or 32768)
    # pictures only if the engine reads them
    image = "image" in (m.get("architecture") or {}).get("input_modalities", [])
    return m["id"], ctx, ["text", "image"] if image else ["text"]


class Unreadable(Exception):
    """A config that is there but is not what this script understands: writing it would lose what the user has in it."""


def load(path):
    """The config as an object; {} if there is no file."""
    try:
        with open(path, encoding="utf-8") as f:
            data = json.load(f)
    except FileNotFoundError:
        return {}
    except ValueError as e:
        raise Unreadable(f"{path} is not plain JSON, comments included, and was left as it is: {e}") from e
    if not isinstance(data, dict):
        raise Unreadable(f"{path} is not a JSON object and was left as it is")
    return data


def own(path):
    """One of our own files: what cannot be read counts as absent."""
    try:
        return load(path)
    except (Unreadable, OSError):
        return {}


def save(path, data, mode=None):
    path = os.path.realpath(path)  # a link to the user's dotfiles stays a link
    os.makedirs(os.path.dirname(path), exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path), prefix=os.path.basename(path) + ".")  # only for its owner
    try:
        with open(fd, "w", encoding="utf-8") as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
        if os.path.exists(path) and not mode:
            shutil.copymode(path, tmp)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise


def section(cur, *path):
    """The object at this path, made if it is not there. Anything else in its place is the user's: hands off."""
    for i, key in enumerate(path):
        if cur.get(key) is None:
            cur[key] = {}
        cur = cur[key]
        if not isinstance(cur, dict):
            raise Unreadable(f"{'.'.join(path[:i + 1])} in the config is not an object, the config was left as it is")
    return cur


def there(cur, *path):
    """The object at this path to take something out of; an empty one if there is none."""
    for key in path:
        cur = cur.get(key)
        if not isinstance(cur, dict):
            return {}
    return cur


SCHEMAS = {"models.json": "https://pi.dev/schemas/models.schema.json",
           "mcp.json": "https://pi.dev/schemas/mcp.schema.json",
           "opencode.json": "https://opencode.ai/config.json"}
MCP_NAME = "verso"
MCP_ABOUT = "Tools of the Verso station, such as web search and reading web pages"
PROVIDER = "verso"  # provider id in the agents' configs; their model names are prefixed with it
MODEL_ALIAS = "chat"  # the model the agents refer to, whatever the station runs behind it
STATE_NAME = "agents-written.json"  # the user's own values this script replaced, so --remove can put them back
UNREADABLE = 3  # exit code: a config of the agent is not plain JSON, nothing in it was changed
SETTINGS_NAME = "agents.json"  # optional settings of the station's model, see load_settings()
DEFAULT_LEVELS = ["low", "medium", "high"]  # OpenAI's reasoning_effort values, the fallback
PI_LEVELS = ("off", "minimal", "low", "medium", "high", "xhigh")  # the levels pi knows about


def config_dir():
    """The config folder: the directory of $VERSO_CONFIG (the config.json file) if set, else ~/.config/verso."""
    v = os.environ.get("VERSO_CONFIG")
    return os.path.dirname(os.path.expanduser(v)) if v else os.path.expanduser("~/.config/verso")


def state_path():
    return os.path.join(config_dir(), STATE_NAME)


def load_state():
    return own(state_path())


def settings_path():
    """The optional per-station settings, next to the state file."""
    return os.path.join(config_dir(), SETTINGS_NAME)


def load_settings():
    """What agents.json says about the station's model; {} if there is no file or it does not parse."""
    return own(settings_path())


def plan(ctx, settings):
    """(levels, default, budgets, reserve, keep) for a model with a window of ctx tokens.

    levels: the reasoning_effort values this model understands; default: the level to use when none is chosen;
    budgets: reasoning_budget_tokens per level, optional. reserve/keep: compact once the window grows past
    reserve tokens, keeping the latest keep ones; without settings the generic rule below applies.
    """
    s = settings if isinstance(settings, dict) else {}
    r = s.get("reasoning") if isinstance(s.get("reasoning"), dict) else {}
    levels = [v for v in (r.get("levels") if isinstance(r.get("levels"), list) else []) if isinstance(v, str)]
    levels = levels or list(DEFAULT_LEVELS)
    budgets = r.get("budgets") if isinstance(r.get("budgets"), dict) else {}
    default = r.get("default")
    if default not in levels:
        default = "medium" if "medium" in levels else levels[-1]
    c = s.get("compaction") if isinstance(s.get("compaction"), dict) else {}
    max_tokens = c.get("max_tokens") if isinstance(c.get("max_tokens"), int) else 0
    if 0 < max_tokens < ctx:
        keep = c.get("keep_tokens") if isinstance(c.get("keep_tokens"), int) else 0
        return levels, default, budgets, max(0, ctx - max_tokens), keep if keep > 0 else 8000
    if ctx >= 65536:
        return levels, default, budgets, ctx // 4, 8000
    return levels, default, budgets, min(17768, ctx // 2), 4000


def save_state(state):
    os.makedirs(config_dir(), mode=0o700, exist_ok=True)
    save(state_path(), state, mode=0o600)


@contextlib.contextmanager
def alone():
    """One run at a time: Deck starts one for each agent at once, and they share the state file."""
    os.makedirs(config_dir(), mode=0o700, exist_ok=True)
    with open(os.path.join(config_dir(), ".agents.lock"), "w") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        yield


ABSENT = object()


def ours(value):
    """A value only this script writes: the user's own config never names our provider."""
    return isinstance(value, str) and (value == PROVIDER or value.startswith(f"{PROVIDER}/"))


def look(cur, path):
    for key in path:
        if not isinstance(cur, dict) or key not in cur:
            return ABSENT
        cur = cur[key]
    return cur


def take_out(cur, path, name):
    """Our entry of the object at this path, and the objects that are empty without it."""
    if there(cur, *path).pop(name, None) is None:
        return
    for i in reversed(range(len(path))):
        if not there(cur, *path[:i + 1]):
            del there(cur, *path[:i])[path[i]]


def put(cur, kept, path, value, mine=None):
    """Set a key that is the user's own as much as ours, and keep in `kept` what they had there.

    `wrote` has the values this script may have left in the config: two while a write is on its way, see settle().
    `mine` tells whose the present value is when it does not tell by itself.
    """
    name, old = "/".join(path), look(cur, path)
    known = kept.get(name, {})
    if mine is None:
        mine = ours(old) or old in known.get("wrote", [])
    if not mine:
        # the user's value: from before the first write, or chosen since the last one
        known = {} if old is ABSENT else {"was": old}
    kept[name] = {**known, "wrote": [v for v in known.get("wrote", []) if v != value] + [value]}
    section(cur, *path[:-1])[path[-1]] = value


def settle(state, agent):
    """The config is written: of the values that might have been there, the last one is."""
    for known in kept_of(state, agent).values():
        known["wrote"] = known["wrote"][-1:]
    save_state(state)


def give_back(cur, kept):
    """Undo put(), except where the user has changed the value since: it is theirs now."""
    for name, known in kept.items():
        path = name.split("/")
        now = look(cur, path)
        if not ours(now) and now not in known.get("wrote", []):
            continue
        parents = [cur]
        for key in path[:-1]:
            parents.append(parents[-1][key])
        if "was" in known:
            parents[-1][path[-1]] = known["was"]
            continue
        del parents[-1][path[-1]]
        for parent, key in reversed(list(zip(parents, path[:-1]))):
            if not parent[key]:
                del parent[key]


def begin(state, agent, path, cur, schema=None):
    """Note a config that is not there yet: it goes away again if the user puts nothing into it."""
    if os.path.exists(path):
        return
    made = there(state, agent).get("made")
    made = made if isinstance(made, list) else []
    section(state, agent)["made"] = sorted({*made, os.path.basename(path)})
    if schema:
        cur["$schema"] = schema


def kept_of(state, agent):
    """What put() has kept for the agent."""
    return section(state, agent, "kept")


def remove_from(files, state, made):
    """Undo the script's part of each (path, edit): a file is saved only if edit() changed it, and deleted if the script
    `made` it and nothing is left. One that cannot be read
    does not hold up the others, and is no trouble if our name is not in it at all."""
    trouble = None
    for path, edit in files:
        try:
            cur = load(path)
        except Unreadable as e:
            with open(path, encoding="utf-8", errors="replace") as f:
                if f'"{PROVIDER}' in f.read():
                    trouble = e
            continue
        before = json.dumps(cur, sort_keys=True)
        edit(cur)
        if cur.keys() <= {"$schema"} and cur.get("$schema") in (None, *SCHEMAS.values()) \
                and os.path.basename(path) in made and os.path.exists(path):
            os.unlink(os.path.realpath(path))
        elif json.dumps(cur, sort_keys=True) != before:
            save(path, cur)
    if trouble:
        raise trouble
    save_state(state)


def pi(url, key, mid, ctx, inp, mcp):
    d = os.path.expanduser("~/.pi/agent")
    levels, default, budgets, reserve, keep = plan(ctx, load_settings())
    # None hides a level pi knows but the model does not understand
    tmap = {v: v if v in levels else None for v in PI_LEVELS}
    paths = [os.path.join(d, name) for name in ("models.json", "settings.json", "mcp.json")]
    # all are read and changed before the first is written: one that cannot be must not leave the agent half configured
    models, settings, servers = load(paths[0]), load(paths[1]), load(paths[2]) if mcp else {}
    state = load_state()
    for path, cur in zip(paths if mcp else paths[:2], (models, settings, servers)):
        begin(state, "pi", path, cur, SCHEMAS.get(os.path.basename(path)))
    section(models, "providers")[PROVIDER] = {
        "baseUrl": url, "api": "openai-completions", "apiKey": key,
        "compat": {"supportsDeveloperRole": False, "maxTokensField": "max_tokens", "thinkingFormat": "openai",
                   "supportsReasoningEffort": True},
        "models": [{"id": mid, "name": "Verso Station", "reasoning": True, "input": inp,
                    "thinkingLevelMap": tmap,
                    "contextWindow": ctx, "maxTokens": 32768 if ctx >= 65536 else 4096,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}}]}
    kept = kept_of(state, "pi")
    # a model belongs to its provider, whatever it is called: the two are kept and given back together
    mine = settings.get("defaultProvider") == PROVIDER
    put(settings, kept, ["defaultProvider"], PROVIDER)
    put(settings, kept, ["defaultModel"], mid, mine)
    level = settings.get("defaultThinkingLevel")
    put(settings, kept, ["defaultThinkingLevel"], level if level in levels else default)
    # pi compacts per model: only this model's override is touched, the user's other compaction keys stay
    if "enabled" not in section(settings, "compaction"):
        put(settings, kept, ["compaction", "enabled"], True)
    over = section(settings, "compaction", "modelOverrides")
    for k in [k for k in over if k.startswith(f"{PROVIDER}/")]:
        del over[k]
    over[f"{PROVIDER}/{mid}"] = {"reserveTokens": reserve, "keepRecentTokens": keep}
    if mcp:
        # two small tools: declared to the model directly, not hidden behind codemode or tool_search
        section(servers, "mcpServers")[MCP_NAME] = {
            "url": mcp, "headers": {"Authorization": f"Bearer {key}"}, "description": MCP_ABOUT, "exposure": "direct"}
    save_state(state)  # first: what the user had must be on record before it is replaced
    save(paths[0], models)
    save(paths[1], settings)
    if mcp:
        save(paths[2], servers)
    settle(state, "pi")


def pi_remove():
    """Take back what pi() writes and put back what the user had."""
    d = os.path.expanduser("~/.pi/agent")
    state = load_state()
    kept, made = there(state, "pi", "kept"), there(state, "pi").get("made") or []
    state.pop("pi", None)

    def models(cur):
        take_out(cur, ["providers"], PROVIDER)

    def settings(cur):
        over = there(cur, "compaction", "modelOverrides")
        mine = [k for k in over if ours(k)]
        for k in mine:
            del over[k]
        if mine and not over:
            del cur["compaction"]["modelOverrides"]
        pair = {k: kept[k] for k in ("defaultProvider", "defaultModel") if k in kept}
        give_back(cur, {k: v for k, v in kept.items() if k not in pair})
        if cur.get("defaultProvider") == PROVIDER:  # otherwise the user has chosen another pair since
            for k in ("defaultProvider", "defaultModel"):
                cur.pop(k, None)
                if "was" in pair.get(k, {}):
                    cur[k] = pair[k]["was"]

    def mcp(cur):
        take_out(cur, ["mcpServers"], MCP_NAME)

    remove_from([(os.path.join(d, "models.json"), models), (os.path.join(d, "settings.json"), settings),
                 (os.path.join(d, "mcp.json"), mcp)], state, made)


def opencode(url, key, mid, ctx, inp, mcp):
    # The model is always "verso/chat" (agents in the config refer to it); id, window, reasoning levels and the
    # compaction threshold come from the server and from agents.json
    levels, default, budgets, reserve, keep = plan(ctx, load_settings())
    variants = []
    for v in levels:
        b = budgets.get(v) if isinstance(budgets.get(v), int) else 0
        variants.append({"id": v, "body": {"reasoning_effort": v, **({"reasoning_budget_tokens": b} if b else {})}})
    p = os.path.expanduser("~/.config/opencode/opencode.json")
    cur = load(p)
    state = load_state()
    begin(state, "opencode", p, cur, SCHEMAS["opencode.json"])
    kept = kept_of(state, "opencode")
    put(cur, kept, ["model"], f"{PROVIDER}/{MODEL_ALIAS}#{default}")
    section(cur, "providers")[PROVIDER] = {
        "name": "Verso Station", "package": "@opencode/ai/providers/openai-compatible",
        "settings": {"baseURL": url, "apiKey": key},
        "models": {MODEL_ALIAS: {
            "modelID": mid,
            "capabilities": {"tools": True, "input": inp, "output": ["text"], "reasoning": {"supported": True}},
            "compatibility": {"reasoningField": "reasoning_content", "maxTokensField": "max_tokens"},
            "limit": {"context": ctx, "input": ctx, "output": 32768 if ctx >= 65536 else 4096},
            "variants": variants}}}
    # opencode has no per-model compaction; key by key, the user may have others there
    for k, v in {"auto": True, "buffer": reserve, "keep": {"tokens": keep}, "background": False}.items():
        put(cur, kept, ["compaction", k], v)
    # opencode 2.5 does not apply the variant of the top-level model: build and plan get it explicitly
    for a in ("build", "plan"):
        put(cur, kept, ["agents", a, "model"], f"{PROVIDER}/{MODEL_ALIAS}#{default}")
    if mcp:
        section(cur, "mcp", "servers")[MCP_NAME] = {
            "type": "remote", "url": mcp, "headers": {"Authorization": f"Bearer {key}"}}
    save_state(state)  # first: what the user had must be on record before it is replaced
    save(p, cur)
    settle(state, "opencode")


def opencode_remove():
    """Take back what opencode() writes and put back what the user had."""
    state = load_state()
    kept, made = there(state, "opencode", "kept"), there(state, "opencode").get("made") or []
    state.pop("opencode", None)

    def config(cur):
        take_out(cur, ["providers"], PROVIDER)
        take_out(cur, ["mcp", "servers"], MCP_NAME)
        give_back(cur, kept)
        # what else names the provider that is gone
        if ours(cur.get("model")):
            del cur["model"]
        agents = there(cur, "agents")
        for name, agent in list(agents.items()):
            if isinstance(agent, dict) and ours(agent.get("model")):
                del agent["model"]
                if not agent:
                    del agents[name]

    remove_from([(os.path.expanduser("~/.config/opencode/opencode.json"), config)], state, made)


def tools_only(name, key, mcp):
    """Replace the address of the station's tools where it is already written; False if it is not. Asks no station."""
    path, where = TOOLS[name]
    path = os.path.expanduser(path)
    cur = load(path)
    entry = there(cur, *where, MCP_NAME)
    if not entry:
        return False
    entry.update(url=mcp, headers={"Authorization": f"Bearer {key}"})
    save(path, cur)
    return True


TOOLS = {"pi": ("~/.pi/agent/mcp.json", ("mcpServers",)),
         "opencode": ("~/.config/opencode/opencode.json", ("mcp", "servers"))}
AGENTS = {"pi": (pi, pi_remove, "~/.pi/agent"),
          "opencode": (opencode, opencode_remove, "~/.config/opencode")}


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--url", help="OpenAI-compatible base URL, ending in /v1")
    ap.add_argument("--mcp", help="URL of Verso Deck's MCP server with web search, ending in /mcp")
    ap.add_argument("--remove", action="store_true",
                    help="remove what this script wrote instead of writing it (no server query)")
    ap.add_argument("--tools-only", action="store_true",
                    help="only replace the address of the tools where it is already written (no server query)")
    ap.add_argument("--only-existing", action="store_true",
                    help="skip an agent whose config directory does not exist (it is not installed)")
    ap.add_argument("agents", nargs="+", choices=sorted(AGENTS))
    a = ap.parse_args()
    key = os.environ.get("VERSO_DECK_KEY")
    if a.tools_only and (a.remove or not a.mcp):
        ap.error("--tools-only needs --mcp, and does not go with --remove")
    if not a.remove and not a.tools_only and not a.url:
        ap.error("--url is required unless --remove or --tools-only is given")
    if not a.remove and not key:
        ap.error("the key is expected in $VERSO_DECK_KEY")
    code = 0
    for name in a.agents:
        write, remove, home = AGENTS[name]
        if a.only_existing and not os.path.isdir(os.path.expanduser(home)):
            continue
        try:
            with alone():
                if a.remove:
                    remove()
                    print(f"{name}: removed")
                elif a.tools_only:
                    print(f"{name}: {'tools changed' if tools_only(name, key, a.mcp) else 'has no station tools yet'}")
                else:
                    # asked when it is our turn: the run before may have waited for an older answer
                    try:
                        mid, ctx, inp = model(a.url, key)
                    except Exception as e:
                        print(f"agent-config: no model at {a.url}: {e}", file=sys.stderr)
                        return 1
                    write(a.url, key, mid, ctx, inp, a.mcp)
                    print(f"{name}: {mid}, context {ctx}")
        except Unreadable as e:
            print(f"agent-config: {name}: {e}", file=sys.stderr)
            code = UNREADABLE
    return code


if __name__ == "__main__":
    sys.exit(main())
