"""The Verso server on this machine, the language of the interface, and the words for tasks. Nothing here knows this
station's engines, folders or commands. No GTK: safe to import anywhere."""
import calendar
import http.client
import json
import os
import re
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.realpath(__file__)))
TEXTS = (os.path.join(ROOT, "desktop", "i18n"),)
VERSO = "http://127.0.0.1:8790/api/v1"
# What a waiting run waits for (wait_reason of the Verso API); executor_busy is plain order and needs no words.
WAITS = {"resource_busy": "the GPU is busy with another service", "engine_starting": "the engine is starting",
         "engine_switch_needed": "another engine is needed", "station_busy": "the station is busy",
         "engine_unavailable": "the engine is not running", "retrying": "its service went away, trying again"}
SWITCH_QUESTION = ("The station will stop the engine it runs now, such as the chat model, and start the one this task "
                   "needs. Work in progress on that engine is cut off.")
LANG_FILE = "station-language"   # the saved interface language: one word in a file of its own
LANGS = ("en", "ru", "zh-CN")
MONTHS = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")


def config_dir():
    """The verso folder of XDG_CONFIG_HOME, or of ~/.config when that is not set."""
    return os.path.join(os.path.expanduser(os.environ.get("XDG_CONFIG_HOME") or "~/.config"), "verso")


def system_language():
    """AI_UI_LANG, else the language of the system; English when it is not one of ours."""
    for name in ("AI_UI_LANG", "LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"):
        if os.environ.get(name):
            asked = [re.split(r"[_.@-]", part)[0].lower() for part in os.environ[name].split(":")]
            return next((lang for short in asked for lang in LANGS if lang.split("-")[0] == short), "en")
    return "en"


def load_language():
    """The language chosen in the window; a missing, unreadable or unknown file means that of the system."""
    try:
        with open(os.path.join(config_dir(), LANG_FILE), encoding="utf-8") as f:
            lang = f.read().strip()
    except (OSError, ValueError):
        lang = ""
    return lang if lang in LANGS else system_language()


UI_LANG = load_language()
_UI = None   # English UI text -> localized; loaded on first tr()


def set_language(lang):
    """The interface language of this process, for the native window; unknown words leave it alone.
    The loaded texts are dropped, so the next tr() reads the file of the new language."""
    global UI_LANG, _UI
    if lang not in LANGS:
        return UI_LANG
    UI_LANG, _UI = lang, None
    return UI_LANG


def texts(lang):
    """English text -> its translation, out of every folder that has one; a broken file is as good as none."""
    found = {}
    for folder in reversed(TEXTS):
        try:
            with open(os.path.join(folder, lang + ".json"), encoding="utf-8") as f:
                found.update(json.load(f))
        except (OSError, ValueError):
            pass
    return found


def language_name(lang):
    """A language under its own name, whatever the window speaks now: every translation has it for "English"."""
    return texts(lang).get("English", "English")


def tr(text, **kw):
    """UI text in UI_LANG, formatted with kw (str.format). No file, no key or a broken translation: the English
    text. String values that are UI texts themselves (driver reasons) are localized too; station names (engines,
    presets, actions) are not: the server answers them in UI_LANG by Accept-Language."""
    global _UI
    if _UI is None:
        _UI = texts(UI_LANG)
    kw = {k: _UI.get(v, v) if isinstance(v, str) else v for k, v in kw.items()}
    try:
        return _UI.get(text, text).format(**kw)
    except (KeyError, IndexError, ValueError):
        return text.format(**kw)


# ---------- the Verso server on this machine ----------

def verso_open(path, method="GET", timeout=2, body=None, admin=False, headers=None):
    """Request to the local Verso server with a token from its data directory; raises OSError if it fails.
    admin: the administrator token, for the station's engines and actions (station.control).
    body: sent as JSON, or as it is when it can be read; its length and type are then in `headers`."""
    data = os.environ.get("VERSO_DATA_DIR") or os.path.join(os.environ.get("XDG_DATA_HOME") or os.path.expanduser("~/.local/share"), "verso")
    with open(os.path.join(data, "admin-token" if admin else "token")) as f:
        token = f.read().strip()
    headers = {"Authorization": f"Bearer {token}", "Accept-Language": UI_LANG, **(headers or {})}
    if body is not None and not hasattr(body, "read"):
        headers["Content-Type"] = "application/json"
        body = json.dumps(body).encode()
    request = urllib.request.Request(VERSO + path, data=body, method=method, headers=headers)
    return urllib.request.urlopen(request, timeout=timeout)


def verso(path, method="GET", timeout=2):
    """JSON from the local Verso server; None if it does not answer or has no token yet."""
    try:
        with verso_open(path, method, timeout) as response:
            return json.load(response)
    except (OSError, ValueError, http.client.HTTPException):     # the last: an answer cut off midway
        return None


def verso_post(path, body, timeout=930, headers=None):
    """POST with the administrator token: (HTTP status, JSON answer); status 0 if the server did not answer.
    Starting an engine waits until it is ready and the server gives the driver 15 minutes, hence the timeout."""
    try:
        with verso_open(path, "POST", timeout, body, admin=True, headers=headers) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.load(e)
        except ValueError:
            return e.code, {}
    except (OSError, ValueError, http.client.HTTPException) as e:
        return 0, {"detail": str(e)}


STATION_IDLE = 15   # seconds between readings of an idle station


def station_due(station, age, tasks):
    """Whether to read /station now. Each reading runs dozens of commands in the driver, so an idle station is read
    rarely: tasks that come and go and the user's own actions ask for a reading by themselves."""
    return bool(tasks) or age >= STATION_IDLE or any(e["state"] == "starting" for e in (station or {}).get("engines", []))


def estimated(item, now=None):
    """How long an unfinished run or pipeline still takes, in a few words; "" when the station does not know."""
    e, now = item.get("estimate") or {}, time.time() if now is None else now

    def left(key):
        return calendar.timegm(time.strptime(e[key][:19], "%Y-%m-%dT%H:%M:%S")) - now if e.get(key) else None

    def span(s):
        m = round(s / 60)
        return tr("{s} s", s=max(5, 5 * round(s / 5))) if s < 57 else tr("{m} min", m=m) if m < 60 else \
            tr("{h} h {m} min", h=m // 60, m=m % 60)
    start, end, least = left("starts_at"), left("finishes_at"), e.get("at_least")
    if item.get("status") == "queued":
        if start is not None and start >= 1:
            return tr("starts in at least {time}" if least else "starts in \u2248 {time}", time=span(start))
        return tr("takes \u2248 {time}", time=span(e["seconds"])) if e.get("seconds") and not least else ""
    if end is None:
        return ""
    if end < 1:
        return tr("longer than usual")
    return tr("at least {time} left" if least else "\u2248 {time} left", time=span(end))


def day(local, year=False):
    """A date as the language of the window writes it: 17.12, 17 Dec or 12-17, with the year when asked for."""
    if UI_LANG == "en":         # never 05/06, which is two different days
        return f"{local[2]} {MONTHS[local[1] - 1]}" + (f" {local[0]}" if year else "")
    return time.strftime(("%d.%m.%Y" if year else "%d.%m") if UI_LANG == "ru" else "%Y-%m-%d" if year else "%m-%d", local)


def when(stamp, now=None):
    """Local time of an API timestamp: 18:42 today, 17.12 18:42 on other days."""
    t = calendar.timegm(time.strptime(stamp[:19], "%Y-%m-%dT%H:%M:%S"))      # timezone alone would lose an hour in summer
    local, today = time.localtime(t), time.localtime(now if now else time.time())
    return ("" if local[:3] == today[:3] else day(local) + " ") + time.strftime("%H:%M", local)


def unique_path(folder, name):
    """folder/name, or name (2), (3)... if such a file exists."""
    stem, ext = os.path.splitext(name)
    path, n = os.path.join(folder, name), 2
    while os.path.exists(path):
        path, n = os.path.join(folder, f"{stem} ({n}){ext}"), n + 1
    return path
