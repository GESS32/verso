#!/usr/bin/env python3
"""ACP wrapper: full "Session Info" (context breakdown) in OpenIDEA.

OpenIDEA only asks for context usage when the agent advertises
`agentCapabilities._meta.openidea.contextUsage`. Neither pi-acp nor OpenCode do
that, so this proxy forwards stdin/stdout untouched, flags the capability on the
initialize response and answers `_openidea/context_usage` itself. The first
argument picks the agent: `openidea-acp.py pi [--pi-acp PATH] [args...]` reads
the pi session file, pi settings and pi usage updates;
`openidea-acp.py opencode [--opencode PATH] [args...]` reads the OpenCode
SQLite database and opencode.json. Part of Verso Deck's `openidea` integration,
see docs/deck.md (step 5). Python stdlib only.
"""

import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import threading
import urllib.parse

USAGE = ("usage: openidea-acp.py pi [--pi-acp PATH] [args...] | "
         "opencode [--opencode PATH] [args...]")
DEFAULT_RESERVE = 16384
AGENTS_DIR = os.path.expanduser(
    "~/Library/Application Support/ai.l0ng.openidea/agents/tools/pi-acp")
PI_DIR = os.path.expanduser("~/.pi")
SESSION_MAP = os.path.join(PI_DIR, "pi-acp", "session-map.json")
SETTINGS = os.path.join(PI_DIR, "agent", "settings.json")
MODELS = os.path.join(PI_DIR, "agent", "models.json")
SKIP_SYSTEM = ("project_context", "tools")
COUNT_KEYS = ("system", "project", "summary", "messages", "tool_results")
STATE = {"init_id": None, "usage": {}}
LOCK = threading.Lock()


def log(text):
    sys.stderr.write("openidea-acp: %s\n" % text)
    sys.stderr.flush()


def emit(line):
    with LOCK:
        sys.stdout.buffer.write((line + "\n").encode("utf-8", "replace"))
        sys.stdout.buffer.flush()


def load_json(path, default):
    try:
        with open(path, encoding="utf-8") as fh:
            return json.load(fh)
    except (OSError, ValueError):
        return default


def number_or(value, default=None):
    """`value` when it is a real int (not a bool), else `default`. Configs are
    written by hand and by other programs, so every field may be any JSON type."""
    return value if isinstance(value, int) and not isinstance(value, bool) else default


def estimate(text):
    if not isinstance(text, str):
        return 0
    return max(0, len(text) // 4)


def parts_tokens(content, tools=False):
    if isinstance(content, str):
        return estimate(content)
    total = 0
    for part in content or []:
        if not isinstance(part, dict):
            continue
        kind = part.get("type")
        if kind == "text":
            total += estimate(part.get("text"))
        elif tools and kind == "toolCall":
            total += estimate(json.dumps(part))
    return total


def scan_session(path):
    """Return ("provider/model", token counts, live total) for a session file."""
    model = None
    # Contributions in file order as (entry_id, key, tokens); a compaction keeps
    # the entries from firstKeptEntryId onwards, which precede the compaction
    # entry itself, so running counters would lose them.
    items = []
    sections = {}
    summary = ""
    # `base` is the real context size of the last assistant message carrying a
    # usage entry; `tail` estimates what was appended after it.
    base = None
    tail = 0
    with open(path, encoding="utf-8") as fh:
        for raw in fh:
            line = raw.strip()
            if not line:
                continue
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if not isinstance(entry, dict):
                continue
            kind = entry.get("type")
            if kind == "model_change":
                model = "%s/%s" % (entry.get("provider"), entry.get("modelId"))
            elif kind == "compaction":
                kept = entry.get("firstKeptEntryId")
                index = next((pos for pos, item in enumerate(items)
                              if kept is not None and item[0] == kept), None)
                items = items[index:] if index is not None else []
                base = None
                tail = 0
                summary = entry.get("summary") or ""
                message = entry.get("systemMessage") or {}
                if isinstance(message.get("sections"), dict):
                    sections = message["sections"]
            elif kind == "message":
                message = entry.get("message") or {}
                role = message.get("role")
                if role == "system":
                    if isinstance(message.get("sections"), dict):
                        sections = message["sections"]
                elif role == "toolResult":
                    tokens = parts_tokens(message.get("content"))
                    items.append((entry.get("id"), "tool_results", tokens))
                    tail += tokens
                elif role in ("user", "assistant"):
                    tokens = parts_tokens(message.get("content"), True)
                    items.append((entry.get("id"), "messages", tokens))
                    tail += tokens
                    if role == "assistant":
                        usage = message.get("usage")
                        total = (usage.get("totalTokens")
                                 if isinstance(usage, dict) else None)
                        if isinstance(total, int) and total > 0:
                            base = total
                            tail = 0
    counts = dict.fromkeys(COUNT_KEYS, 0)
    for _, key, tokens in items:
        counts[key] = counts.get(key, 0) + tokens
    counts["system"] = estimate("".join(
        value for key, value in sections.items()
        if key not in SKIP_SYSTEM and isinstance(value, str)))
    counts["project"] = estimate(sections.get("project_context"))
    counts["summary"] = estimate(summary)
    return model, counts, (base + tail) if base is not None else None


def session_file(session_id):
    entry = (load_json(SESSION_MAP, {}).get("sessions") or {}).get(session_id)
    return (entry or {}).get("sessionFile") if isinstance(entry, dict) else None


def compaction_config(model_id):
    settings = load_json(SETTINGS, {})
    compaction = settings.get("compaction") if isinstance(settings, dict) else None
    if not isinstance(compaction, dict):
        compaction = {}
    overrides = compaction.get("modelOverrides")
    override = overrides.get(model_id) if isinstance(overrides, dict) else None
    if not isinstance(override, dict):
        override = {}
    reserve = number_or(override.get("reserveTokens"),
                        number_or(compaction.get("reserveTokens"), DEFAULT_RESERVE))
    return compaction.get("enabled", True) is not False, reserve


def model_limits(model_id):
    models_file = load_json(MODELS, {})
    providers = models_file.get("providers") if isinstance(models_file, dict) else None
    if not isinstance(providers, dict):
        providers = {}
    provider, _, alias = (model_id or "").partition("/")
    entry = providers.get(provider)
    models = entry.get("models") if isinstance(entry, dict) else None
    for model in models if isinstance(models, list) else []:
        if isinstance(model, dict) and model.get("id") == alias:
            return (number_or(model.get("maxTokens")),
                    number_or(model.get("contextWindow")))
    return None, None


def resolve_model(session_id):
    model = None
    try:
        path = session_file(session_id)
        if path:
            model = scan_session(path)[0]
    except OSError as exc:
        log("session file %s: %s" % (session_id, exc))
    if model:
        return model
    settings = load_json(SETTINGS, {})
    provider, name = settings.get("defaultProvider"), settings.get("defaultModel")
    return "%s/%s" % (provider, name) if provider and name else "pi"


def json_value(text):
    """Parse a JSON text column; None when it is missing or malformed."""
    if not isinstance(text, str):
        return None
    try:
        return json.loads(text)
    except ValueError:
        return None


def as_int(value):
    return value if isinstance(value, int) and not isinstance(value, bool) else 0


def opencode_db_file():
    path = os.environ.get("OPENCODE_DB")
    if path:
        return path
    base = os.environ.get("XDG_DATA_HOME") or os.path.join(
        os.path.expanduser("~"), ".local", "share")
    return os.path.join(base, "opencode", "opencode.db")


def opencode_scan(session_id):
    """Return ("providerID/model", token counts, live total) for a session."""
    if not session_id:
        return None
    path = opencode_db_file()
    try:
        conn = sqlite3.connect("file:%s?mode=ro" % urllib.parse.quote(path),
                               uri=True, timeout=2)
    except (sqlite3.Error, OSError) as exc:
        log("opencode db %s: %s" % (path, exc))
        return None
    try:
        messages = conn.execute(
            "select id, type, seq, data from session_message "
            "where session_id=? order by seq", (session_id,)).fetchall()
        if not messages:
            return None
        parts = conn.execute(
            "select message_id, type, data from session_part "
            "where session_id=? order by time_created, ordinal",
            (session_id,)).fetchall()
        states = conn.execute(
            "select current_values from instruction_state where session_id=?",
            (session_id,)).fetchall()
        by_message = {}
        for message_id, kind, data in parts:
            parsed = json_value(data)
            if isinstance(parsed, dict):
                parsed["_type"] = kind
                by_message.setdefault(message_id, []).append(parsed)
        blobs = {}
        wanted = set()
        for (values,) in states:
            mapping = json_value(values)
            if isinstance(mapping, dict):
                wanted.update(str(digest) for digest in mapping.values())
        for digest in sorted(wanted):
            row = conn.execute(
                "select value from instruction_blob where hash=?", (digest,))
            found = row.fetchone()
            if found:
                blobs[digest] = found[0]
    except (sqlite3.Error, OSError) as exc:
        log("opencode db %s: %s" % (path, exc))
        return None
    finally:
        try:
            conn.close()
        except Exception:
            pass
    model = None
    # Same bookkeeping as the pi scan: items in message order, plus a real
    # `base` from the last assistant usage entry and an estimated `tail`.
    items = []
    summary = ""
    base = None
    tail = 0
    for message_id, kind, _seq, data in messages:
        entry = json_value(data)
        if not isinstance(entry, dict):
            continue
        if kind == "user":
            tokens = estimate(entry.get("text"))
            items.append((message_id, "messages", tokens))
            tail += tokens
        elif kind == "assistant":
            for part in by_message.get(message_id) or []:
                pkind = part.get("_type")
                if pkind == "text":
                    tokens = estimate(part.get("text"))
                    items.append((message_id, "messages", tokens))
                    tail += tokens
                elif pkind == "tool":
                    state = part.get("state") or {}
                    tokens = estimate(json.dumps(state.get("input")))
                    for chunk in state.get("content") or []:
                        if isinstance(chunk, dict) and chunk.get("type") == "text":
                            tokens += estimate(chunk.get("text"))
                    items.append((message_id, "tool_results", tokens))
                    tail += tokens
                # reasoning parts are not part of the context
            used = entry.get("model")
            if isinstance(used, dict) and used.get("id") and used.get("providerID"):
                model = "%s/%s" % (used["providerID"], used["id"])
            tokens = entry.get("tokens") or {}
            cache = tokens.get("cache") or {}
            total = (as_int(tokens.get("input")) + as_int(tokens.get("output"))
                     + as_int(tokens.get("reasoning"))
                     + as_int(cache.get("read")) + as_int(cache.get("write")))
            if total > 0:
                base = total
                tail = 0
        elif kind == "synthetic":
            tokens = estimate(entry.get("text"))
            instruction = (entry.get("metadata") or {}).get("instruction")
            items.append((message_id, "project" if instruction else "messages",
                          tokens))
            tail += tokens
        elif kind == "system":
            tokens = estimate(entry.get("text"))
            items.append((message_id, "project", tokens))
            tail += tokens
        elif kind == "compaction":
            keep = (entry.get("metadata") or {}).get("keepID")
            index = next((pos for pos, item in enumerate(items)
                          if keep is not None and item[0] == keep), None)
            items = items[index:] if index is not None else []
            base = None
            tail = 0
            summary = entry.get("summary") or ""
        # idle / agent-switched / model-switched carry no context
    counts = dict.fromkeys(COUNT_KEYS, 0)
    for _, key, tokens in items:
        counts[key] = counts.get(key, 0) + tokens
    counts["summary"] = estimate(summary)
    for (values,) in states:
        mapping = json_value(values)
        if not isinstance(mapping, dict):
            continue
        for key, digest in mapping.items():
            tokens = estimate(blobs.get(str(digest)))
            if key == "core/instructions":
                counts["project"] += tokens
            else:
                counts["system"] += tokens
    return model, counts, (base + tail) if base is not None else None


def opencode_config():
    path = os.environ.get("OPENCODE_CONFIG") or os.path.join(
        os.path.expanduser("~"), ".config", "opencode", "opencode.json")
    return load_json(path, {})


def opencode_limits(model_id):
    config = opencode_config()
    if not isinstance(config, dict):
        config = {}
    providers = config.get("providers") or config.get("provider") or {}
    if not isinstance(providers, dict):
        providers = {}
    provider, _, alias = (model_id or "").partition("/")
    entry = providers.get(provider)
    models = entry.get("models") if isinstance(entry, dict) else None
    if not isinstance(models, dict):
        models = {}
    limit = models.get(alias)
    limit = limit.get("limit") if isinstance(limit, dict) else None
    if not isinstance(limit, dict):
        limit = {}
    return number_or(limit.get("output")), number_or(limit.get("context"))


def opencode_compaction(model_id):
    config = opencode_config()
    compaction = config.get("compaction") if isinstance(config, dict) else None
    if not isinstance(compaction, dict):
        compaction = {}
    return (compaction.get("auto") is not False,
            number_or(compaction.get("buffer"), DEFAULT_RESERVE))


def opencode_default_model(session_id):
    config = opencode_config()
    model = config.get("model") if isinstance(config, dict) else None
    if isinstance(model, str) and model:
        return model.split("#", 1)[0]
    return "opencode"


def pi_scan(session_id):
    """Return ("provider/model", token counts, live total) for a pi session."""
    path = session_file(session_id)
    return scan_session(path) if path else None


BACKENDS = {
    "pi": {"name": "pi", "scan": pi_scan,
           "limits": model_limits, "compaction": compaction_config,
           "default_model": resolve_model},
    "opencode": {"name": "opencode", "scan": opencode_scan,
                 "limits": opencode_limits, "compaction": opencode_compaction,
                 "default_model": opencode_default_model},
}
BACKEND = BACKENDS["pi"]


def categorize(counts, total):
    items = [
        ("System prompt", counts["system"], "System"),
        ("Project instructions", counts["project"], "User Context"),
        ("Compacted summary", counts["summary"], "User Context"),
        ("Messages", counts["messages"], "User Context"),
        ("Tool results", counts["tool_results"], "User Context"),
    ]
    used = sum(value for _, value, _ in items)
    scaled = False
    if used > total and total > 0:
        factor = total / float(used)
        items = [(name, int(value * factor), group) for name, value, group in items]
        used = sum(value for _, value, _ in items)
        scaled = True
    if total - used > 0:
        if scaled and items:
            # int() truncation: hand the leftover to the largest item so the
            # categories still add up to `total` exactly.
            biggest = max(range(len(items)), key=lambda pos: items[pos][1])
            name, value, group = items[biggest]
            items[biggest] = (name, value + total - used, group)
        else:
            items.append(("Tools and other", total - used, "System"))
    return [{"name": name, "tokens": value, "kind": None, "group": group}
            for name, value, group in items if value > 0]


def backend_call(label, name, fallback):
    """Call a backend hook; a broken config must not turn into a JSON-RPC error,
    so anything raised here is logged and replaced with `fallback`."""
    try:
        return BACKEND[name](label)
    except Exception as exc:  # malformed config, odd JSON types, sqlite quirks
        log("%s %s failed: %s" % (BACKEND.get("name"), name, exc))
        return fallback


def context_result(session_id):
    used, size = STATE["usage"].get(session_id, (0, 0))
    counts, live, scanned_model = None, None, None
    scanned = backend_call(session_id, "scan", None)
    if scanned and isinstance(scanned, (list, tuple)) and len(scanned) == 3:
        scanned_model, counts, live = scanned[0], scanned[1], scanned[2]
        if not isinstance(counts, dict):
            counts = None
    fallback_model = BACKEND.get("name")
    model = scanned_model or backend_call(session_id, "default_model", fallback_model)
    if not isinstance(model, str) or not model:
        model = fallback_model
    limits = backend_call(model, "limits", (None, None))
    if not isinstance(limits, (list, tuple)) or len(limits) != 2:
        limits = (None, None)
    output_tokens, window = limits
    max_tokens = (size if number_or(size) else None) or number_or(window) or 0
    compaction = backend_call(model, "compaction", (True, DEFAULT_RESERVE))
    if not isinstance(compaction, (list, tuple)) or len(compaction) != 2:
        compaction = (True, DEFAULT_RESERVE)
    enabled, reserve = compaction
    reserve = number_or(reserve, DEFAULT_RESERVE)
    if counts is None:
        total = used
        categories = ([{"name": "Context", "tokens": used, "kind": None,
                        "group": "User Context"}] if used > 0 else [])
    else:
        # agents send usage_update only at the end of a turn (and not at all after a
        # restart), so prefer the real size from the session file and fall back
        # to the reported usage, then to the estimates.
        total = live if live is not None else (used if used > 0
                                               else sum(counts.values()))
        categories = categorize(counts, total)
    return {
        "categories": categories,
        "totalTokens": total,
        "maxTokens": max_tokens,
        "model": model,
        "isAutoCompactEnabled": enabled,
        "autoCompactThreshold": max_tokens - reserve if max_tokens > reserve else None,
        "reservedTokens": output_tokens if isinstance(output_tokens, int)
        and output_tokens > 0 else None,
    }


def answer(request_id, params):
    try:
        result = context_result(params.get("sessionId"))
    except Exception as exc:  # never kill the proxy thread
        log("context_usage failed: %s" % exc)
        emit(json.dumps({"jsonrpc": "2.0", "id": request_id,
                         "error": {"code": -32603, "message": str(exc)}}))
        return
    emit(json.dumps({"jsonrpc": "2.0", "id": request_id, "result": result}))


def note_usage(params):
    update = params.get("update") or {}
    if update.get("sessionUpdate") != "usage_update":
        return
    session_id = params.get("sessionId")
    used, size = STATE["usage"].get(session_id, (0, 0))
    if isinstance(update.get("used"), int):
        used = update["used"]
    if isinstance(update.get("size"), int):
        size = update["size"]
    STATE["usage"][session_id] = (used, size)


def rewrite(msg):
    if msg.get("method") == "session/update":
        note_usage(msg.get("params") or {})
        return None
    if STATE["init_id"] is not None and msg.get("id") == STATE["init_id"] \
            and isinstance(msg.get("result"), dict):
        meta = msg["result"].setdefault("agentCapabilities", {}) \
            .setdefault("_meta", {}).setdefault("openidea", {})
        meta["contextUsage"] = True
        return json.dumps(msg)
    return None


def pump_to_child(child):
    try:
        for raw in sys.stdin.buffer:
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            try:
                msg = json.loads(line)
            except ValueError:
                msg = None
            if isinstance(msg, dict):
                method = msg.get("method")
                if method == "initialize":
                    STATE["init_id"] = msg.get("id")
                elif method == "_openidea/context_usage" and "id" in msg:
                    answer(msg["id"], msg.get("params") or {})
                    continue
            child.stdin.write(raw if raw.endswith(b"\n") else raw + b"\n")
            child.stdin.flush()
    except Exception as exc:
        log("stdin pump stopped: %s" % exc)
    finally:
        try:
            child.stdin.close()
        except Exception:
            pass


def pump_to_us(child):
    try:
        for raw in child.stdout:
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            try:
                msg = json.loads(line)
            except ValueError:
                msg = None
            if isinstance(msg, dict):
                try:
                    line = rewrite(msg) or line
                except Exception as exc:
                    log("child line skipped: %s" % exc)
            emit(line)
    except Exception as exc:
        log("stdout pump stopped: %s" % exc)


def installed_pi_acp():
    try:
        names = os.listdir(AGENTS_DIR)
    except OSError:
        return None
    best, best_key = None, None
    for name in names:
        if not re.match(r"^\d+(\.\d+)*$", name):
            continue
        key = tuple(int(part) for part in name.split("."))
        if best_key is None or key > best_key:
            best, best_key = name, key
    if best is None:
        return None
    return os.path.join(AGENTS_DIR, best, "node_modules", ".bin", "pi-acp")


def find_pi_acp(argv):
    rest = list(argv)
    path = None
    if len(rest) > 1 and rest[0] == "--pi-acp":
        path, rest = rest[1], rest[2:]
    elif len(rest) == 1 and rest[0] == "--pi-acp":
        path, rest = None, []
    if not path:
        path = os.environ.get("PI_ACP") or installed_pi_acp() or shutil.which("pi-acp")
    if not path or not os.access(path, os.X_OK):
        log("pi-acp not found; pass --pi-acp PATH or set PI_ACP")
        sys.exit(2)
    return path, rest


def find_opencode(argv):
    rest = list(argv)
    path = None
    if len(rest) > 1 and rest[0] == "--opencode":
        path, rest = rest[1], rest[2:]
    elif len(rest) == 1 and rest[0] == "--opencode":
        path, rest = None, []
    candidates = [path]
    candidates.append(os.environ.get("OPENCODE_BIN"))
    candidates.append(shutil.which("opencode"))
    candidates += ["/opt/homebrew/bin/opencode", "/usr/local/bin/opencode",
                   os.path.expanduser("~/.opencode/bin/opencode")]
    for candidate in candidates:
        if candidate and os.access(candidate, os.X_OK):
            return candidate, rest
    log("opencode not found; pass --opencode PATH or set OPENCODE_BIN")
    sys.exit(2)


def main(argv):
    global BACKEND
    if not argv or argv[0] not in BACKENDS:
        log(USAGE)
        return 2
    name = argv[0]
    BACKEND = BACKENDS[name]
    if name == "pi":
        pi_acp, rest = find_pi_acp(argv[1:])
        command, label = [pi_acp] + rest, "pi-acp at %s" % pi_acp
    else:
        binary, rest = find_opencode(argv[1:])
        command, label = [binary, "acp"] + rest, "opencode at %s" % binary
    try:
        child = subprocess.Popen(command, stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE)
    except OSError as exc:
        log("cannot start %s: %s" % (label, exc))
        return 2
    threads = [threading.Thread(target=fn, args=(child,), daemon=True)
               for fn in (pump_to_child, pump_to_us)]
    for thread in threads:
        thread.start()
    code = child.wait()
    # The stdout pump is a daemon thread: wait for it so the child's last
    # lines are actually written before we exit. Our stdin may stay open, so
    # the stdin thread remains a daemon.
    threads[1].join(timeout=5)
    return code if isinstance(code, int) else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
