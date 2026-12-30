#!/usr/bin/env python3
"""Mock of Verso Deck for the Atoll tab (apps/deck/macos/Resources/atoll-panel.*): serves the page, /css, /js, /i18n, /img, /state, /do
the way AtollPanel.swift does, with states from panel-states.json. Nothing reaches the station.

  python3 apps/deck/macos/dev/panel-mock.py [--port 8765]
  open http://127.0.0.1:8765/?state=idle&lang=ru      (states: GET /_states)

The token carries the state and the language ("<state>.<lang>"), so every page gets its own state.
/do is logged (GET /_log, POST /_log/clear); a state may answer it with "_do": {"img": [409, "changed"]}.
"""
import argparse, json, re, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse, parse_qs

RESOURCES = Path(__file__).resolve().parent.parent / "Resources"
STATES = json.loads((Path(__file__).with_name("panel-states.json")).read_text())
LOG = []


def strings(lang):
    """Localizable.strings: English first, the language on top (as the app does)."""
    out = {}
    for l in ["en", lang]:
        f = RESOURCES / "i18n" / f"{l}.lproj" / "Localizable.strings"
        if f.exists():
            for k, v in re.findall(r'^"([^"]+)"\s*=\s*"((?:[^"\\]|\\.)*)";', f.read_text(), re.M):
                out[k] = v.replace('\\"', '"').replace("\\n", "\n")
    return out


def minify(s):
    """The same as minify in AtollPanel.swift."""
    s = re.sub(r"<!--.*?-->", "", s, flags=re.S)
    s = re.sub(r"/\*.*?\*/", "", s, flags=re.S)
    s = re.sub(r"^[ \t]*//[^\n]*\n", "", s, flags=re.M)
    return re.sub(r"^[ \t]+", "", s, flags=re.M)


def pick(v, lang):
    """{"ru": …, "en": …} → the value for the language, recursively."""
    if isinstance(v, dict):
        if v and set(v) <= {"ru", "en"}:
            return v.get(lang, v.get("en"))
        return {k: pick(x, lang) for k, x in v.items()}
    if isinstance(v, list):
        return [pick(x, lang) for x in v]
    return v


def state(name, lang):
    s = json.loads(json.dumps(STATES["_base"]))
    for part in name.split("+"):   # "chat-running+error" — several on top of each other
        for k, v in STATES.get(part, {}).items():
            if v is None:
                s.pop(k, None)
            elif isinstance(v, dict) and isinstance(s.get(k), dict) and not set(v) <= {"ru", "en"}:
                s[k].update(v)
            else:
                s[k] = v
    s = pick(s, lang)
    # preset titles come from the station as in the fixtures, in this language
    if s.get("chatOn") and s.get("preset"):
        s["presetTitle"] = next((p["title"] for p in s.get("presets", []) if p["key"] == s["preset"]), s["preset"])
    if "busySinceAgo" in s:
        s["busySince"] = time.time() * 1000 - s.pop("busySinceAgo") * 1000
    if s.get("checked") and s.get("reachable"):   # the same as panelSig in AtollPanel.swift
        s["sig"] = "chat=%s|img=%s|mode=%s" % (s.get("preset") or "?" if s.get("chatOn") else "",
                                       s.get("imgPreset") or "*" if s.get("imgOn") else "", "s" if s.get("server") else "d")
    else:
        s["sig"] = "-"
    return s


class H(BaseHTTPRequestHandler):
    def reply(self, code, body, ctype="application/json; charset=utf-8"):
        if isinstance(body, str):
            body = body.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass

    def do_POST(self):
        self.do_GET()

    def do_GET(self):
        u = urlparse(self.path)
        q = {k: v[0] for k, v in parse_qs(u.query).items()}
        name, _, lang = q.get("t", "idle.ru").partition(".")
        lang = lang or "ru"
        if u.path == "/":
            name, lang = q.get("state", "idle"), q.get("lang", "ru")
            html = minify((RESOURCES / "atoll-panel.html").read_text())
            html = (html.replace("__BASE__", f"http://127.0.0.1:{self.server.server_port}")
                    .replace("__TOKEN__", f"{name}.{lang}").replace("__LANG__", lang)
                    .replace("__PALETTE__", q.get("palette", "emberRed")))
            return self.reply(200, html, "text/html; charset=utf-8")
        if u.path == "/css":
            return self.reply(200, (RESOURCES / "atoll-panel.css").read_bytes(), "text/css; charset=utf-8")
        if u.path == "/js":
            return self.reply(200, (RESOURCES / "atoll-panel.js").read_bytes(), "text/javascript; charset=utf-8")
        if u.path == "/i18n":
            return self.reply(200, json.dumps({k[6:]: v for k, v in strings(lang).items() if k.startswith("panel.")}))
        if u.path == "/img":
            hue = (sum(map(ord, q.get("k", ""))) * 70 + 10) % 360
            svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><defs><linearGradient id="g" x2="1" y2="1">'
                   f'<stop offset="0" stop-color="hsl({hue},70%,55%)"/><stop offset="1" stop-color="hsl({hue + 60},60%,25%)"/>'
                   f'</linearGradient></defs><rect width="10" height="10" fill="url(#g)"/></svg>')
            return self.reply(200, svg, "image/svg+xml")
        if u.path == "/state":
            if name == "dead":
                return self.reply(503, "")
            return self.reply(200, json.dumps(state(name, lang), ensure_ascii=False))
        if u.path == "/do":
            LOG.append({"state": name, "a": q.get("a"), "p": q.get("p"), "expect": q.get("expect")})
            code, text = STATES.get(name, {}).get("_do", {}).get(q.get("a", ""), [200, '{"ok":true}'])
            return self.reply(code, text)
        if u.path == "/_log":
            if self.command == "POST":
                LOG.clear()
            return self.reply(200, json.dumps(LOG, ensure_ascii=False))
        if u.path == "/_states":
            return self.reply(200, json.dumps([k for k in STATES if not k.startswith("_")]))
        self.reply(404, "")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8765)
    a = ap.parse_args()
    print(f"panel mock: http://127.0.0.1:{a.port}/?state=idle&lang=ru", flush=True)
    ThreadingHTTPServer(("127.0.0.1", a.port), H).serve_forever()
