#!/usr/bin/python3
"""Checks of the window: plain asserts, no test runner. dev/check.sh runs each by itself."""
import atexit, os, shutil, sys, tempfile, threading, time, types, urllib.error
sys.path.insert(0, os.path.dirname(os.path.realpath(__file__)))
import files, gallery, journals, link, station, tasks, tools


THUMBS = tempfile.mkdtemp(prefix="verso-test-")     # never the small pictures of the real window
atexit.register(shutil.rmtree, THUMBS, True)
gallery.folder = lambda: THUMBS
READ, files.FilesPage.read = files.FilesPage.read, lambda self, fresh=False: None   # no list but for who asks
WALK, journals.Journals.read = journals.Journals.read, lambda self, fresh=False: None   # nor the journals
LIST, tools.read = tools.read, lambda st, fresh=False: None     # nor the installed tools

R = lambda i, s, **k: dict({"tool_id": "t1", "run_id": i, "status": s}, **k)
RUNS = [R("r1", "running"), R("r2", "cancelling"),
        R("r3", "queued", wait_reason="engine_switch_needed"), R("r4", "failed")]

# a mock history of this machine: the policy the settings page shows, and the three journals
HISTORY = {"policy": {"journal_days": 30, "task_days": 0, "file_days": 0, "requests": True,
                      "perf": True, "switches": True},
           "requests_available": True, "perf_every": 60}
REQUESTS = {"requests": [
    {"created_at": "2024-05-17T09:14:03Z", "model": "chat-8b", "client": "opencode", "outcome": "ok",
     "prompt_tokens": 1280, "completion_tokens": 256, "duration_ms": 4210},
    {"created_at": "2024-05-17T09:21:47Z", "model": "chat-8b", "outcome": "error",
     "prompt_tokens": 640, "completion_tokens": 96, "duration_ms": 1180}]}
PERF = journals.readings({"samples": [
    {"at": "2024-05-17T09:14:00Z", "cpu": 41.0, "gpu_busy": 62.0, "watts": 143.0,
     "vram": 9 * 2 ** 30},
    {"at": "2024-05-17T09:15:00Z", "cpu": 43.0, "gpu_busy": 70.0, "watts": 151.0,
     "vram": 11 * 2 ** 30}]})
SWITCHES = {"switches": [
    {"at": "2024-05-17T09:05:12Z", "target": "E1", "preset": "p2", "outcome": "ok",
     "duration_ms": 8300}]}

def wait(cond, seconds=5.0):
    while seconds > 0 and not cond():
        time.sleep(0.01); seconds -= 0.01
    assert cond()

def files_view():
    """The layout and the sort survive a restart, a spoiled file is the defaults, a test keeps nothing."""
    st = station.Station(ui=False)
    assert st.files.folder is None and st.files.save() is None
    with tempfile.TemporaryDirectory() as root:
        folder = os.path.join(root, "new")
        page = files.FilesPage(st, folder)
        assert (page.layout, page.sort) == ("grid", "new")
        page.layout, page.sort = "list", "name"; page.save()
        page = files.FilesPage(st, folder)
        assert (page.layout, page.sort) == ("list", "name") and page.query() == {"q": "", "type": "all", "sort": "name"}
        for bad in ("[1]", "{", '{"layout": 5, "sort": 1}'):
            with open(os.path.join(folder, files.FILE), "w") as f:
                f.write(bad)
            page = files.FilesPage(st, folder)
            assert (page.layout, page.sort) == ("grid", "new"), bad


def core():
    c = tasks.run_counts(RUNS)
    assert (c["running"], c["queued"], c["done"], c["all"]) == (2, 1, 1, 4)
    assert tasks.run_counts(None)["all"] == 0
    # spark_levels: the bar heights of the sparkline, a gap per missing sample
    assert station.spark_levels([]) == []
    assert station.spark_levels([5, 5]) == [0.5, 0.5]                          # flat history
    assert station.spark_levels([None, 0, 50, 100], 0, 100) == [None, 0.0, 0.5, 1.0]
    assert station.spark_levels([0, 200], 0, 100) == [0.0, 1.0]                # above hi clamps
    assert station.spark_levels([1, 2, 3, 4, 5], 0, 10, width=3) == [0.3, 0.4, 0.5]  # tail only
    # the pager's window of numbers: a gap is None, the ends are always there
    import files
    assert files.page_window(0, 3) == [0, 1, 2]
    win = files.page_window(6, 12)
    assert win[0] == 0 and win[-1] == 11 and win.count(None) == 2 and 6 in win
    assert files.page_window(0, 12)[:3] == [0, 1, 2]   # contiguous near the start
    # a page is whole rows of what the window holds, and never under twelve
    assert files.page_size(850, 600, "grid") == 12 and files.page_size(2290, 1350, "grid") == 30
    assert files.page_size(2290, 1350, "list") == 22 and files.page_size(9000, 9000, "grid") == 96
    # the server sends one page: it is not cut a second time, and a stale one is not passed off
    st = station.Station(ui=False)
    st.files.page["gallery"] = 1
    twelve = list(range(12, 24))
    st.data = {"files": {"files": twelve, "total": 48, "offset": 12}}
    assert files.page_of(st, False, twelve) == twelve
    st.data["files"]["offset"] = 0
    assert files.page_of(st, False, twelve) == []
    # no list yet, a failed read and a server too old for it are three different things to say
    says = []
    for data in ({}, {"files": None}, {"files": {"missing": True}}):
        st.data = data
        assert files.current(st, False) == ([], 0, 0, False) and files.page_of(st, False, []) == []
        says.append(files.why(st))
    assert len(set(says)) == 3 and says[1] == "Verso Station is not answering", says
    st.data = {"files": {"files": twelve, "total": 48, "hidden": False}}
    assert not files.current(st, True)[3]           # the list of the other page is no answer here
    # the short type of a file
    assert files.ext_of({"name": "photo.PNG"}) == "PNG"
    assert files.ext_of({"name": "noext", "media_type": "audio/wav"}) == "WAV"
    # the Russian and the English word for the count, in the form the number asks for
    st = station.Station(ui=False)
    st.language = "en"
    assert st.files_word(1) == st.tr("file") and st.files_word(5) == st.tr("files")
    st.language = "ru"
    words = [st.files_word(n) for n in (1, 2, 5, 11, 21)]
    assert words == ["файл", "файла", "файлов", "файлов", "файл"], words   # cyrillic-ok
    words = [st.count_word(n, "task", "tasks") for n in (1, 2, 5, 12, 21, 22)]
    assert words == ["задачу", "задачи", "задач", "задач", "задачу", "задачи"], words   # cyrillic-ok
    # a span that trims what is kept, and what the cleanup does next
    import storage
    assert [storage.shortens(*p) for p in ((30, 7), (0, 90), (None, 1), (7, 30), (7, 0), (7, 7))] \
        == [True, True, True, False, False, False]
    assert [storage.share(*p) for p in ((1, 1000), (0, 10), (5, 10), (0, 0))] == ["< 1 %", "0 %", "50 %", "0 %"]
    now, day = 1_000_000_000, 86400
    def cleanup(purge, oldest, days):
        return storage.cleanup_text(st, {"purge": purge}, oldest, days, now)
    assert cleanup({}, now * 1000, 0) is None and cleanup({}, None, 7) is None
    assert cleanup({"blocked": True, "files": 2, "file_days": 7}, None, 7) == st.tr("The cleanup waits: a pipeline is unfinished.")
    assert "2 " in cleanup({"files": 2, "bytes": 1024, "file_days": 7}, None, 7)
    first = time.localtime(now + 4 * day)
    assert f"{link.day(first)}, {time.strftime('%H:%M', first)}" in cleanup({}, (now - 3 * day) * 1000, 7)
    assert cleanup({}, (now - 9 * day) * 1000, 7) is None
    # the installed tools: an older server gives ids alone, the catalogue names the active ones; versions are
    # ordered by number; what an active tool lacks now is the catalogue's word, an inactive one's its own
    import tools
    read = {"tools": {"tools": [{"tool_id": "a/two", "title": "Alpha", "summary": "s", "engine": "chat",
                                 "unavailable_reason": "down"}]},
            "llm": [{"tool_id": "a/two", "name": "two"}, "junk", {"tool_id": "b/one"}],
            "installed": [{"tool_id": "b/one", "versions": ["1.9.0", "1.10.0-rc1", "1.10.0"], "unavailable_reason": "off"},
                          {"tool_id": "a/two", "active_version": "1.0.0", "versions": ["1.0.0"]},
                          "junk", {"tool_id": "x"}, {"tool_id": None}]}
    rows = tools.rows(read)
    assert [(r["title"], r["reason"], r["engine"]) for r in rows] == [("Alpha", "down", "chat"), ("b/one", "off", None)]
    assert rows[1]["versions"] == ["1.10.0", "1.10.0-rc1", "1.9.0"] and rows[1]["llm"] is None and rows[0]["llm"]
    assert [r["twin"] for r in rows] == [False, False]
    assert all(r["twin"] for r in tools.rows({"installed": [{"tool_id": "a/x", "title": "X"}, {"tool_id": "b/x", "title": "X"}]}))
    assert tools.rows({}) == [] and tools.rows({"installed": []}) == []
    languages()


def languages():
    """The window speaks the language chosen in it, else that of the system, and has its own texts for it."""
    import json
    kept = dict(os.environ)
    try:
        for name in ("AI_UI_LANG", "LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"):
            os.environ.pop(name, None)
        said = [link.system_language()]
        for name, value in (("LANG", "ru_RU.UTF-8"), ("LC_ALL", "C.UTF-8"), ("LANGUAGE", "de:zh_CN:ru"), ("AI_UI_LANG", "en")):
            os.environ[name] = value
            said.append(link.system_language())
    finally:
        os.environ.clear(); os.environ.update(kept)
    assert said == ["en", "ru", "en", "zh-CN", "en"], said
    with open(os.path.join(link.TEXTS[0], "ru.json"), encoding="utf-8") as f:
        own = json.load(f)
    assert all(own.values()) and {*(v[2] for v in station.VIEWS), *station.SECTIONS, *map(str.capitalize, station.THEMES)} <= set(own)
    # another language has the same texts, with the same gaps to fill in; only Russian counts in three forms
    import re
    gaps = lambda text: sorted(re.findall(r"\{\w*\}", text))
    for lang in link.LANGS[1:]:
        with open(os.path.join(link.TEXTS[0], lang + ".json"), encoding="utf-8") as f:
            other = json.load(f)
        wrong = {k for k in own if not k.endswith("|few")} ^ {k for k in other if not k.endswith("|few")}
        wrong |= {k for k, v in other.items() if not v or gaps(k.split("|")[0]) != gaps(v)}
        assert not wrong, (lang, sorted(wrong))
    assert len({link.language_name(lang) for lang in link.LANGS}) == len(link.LANGS)
    kept, date = link.UI_LANG, time.struct_time((2027, 6, 5, 9, 0, 0, 5, 156, 0))
    try:
        for lang, short, full in (("en", "5 Jun", "5 Jun 2027"), ("ru", "05.06", "05.06.2027"), ("zh-CN", "06-05", "2027-06-05")):
            link.UI_LANG = lang
            assert (link.day(date), link.day(date, True)) == (short, full), lang
    finally:
        link.UI_LANG = kept
    # every text the code hands to tr() as it is has a translation there
    import ast
    here, bare = os.path.dirname(os.path.abspath(__file__)), set()
    for name in sorted(os.listdir(here)):
        if name.endswith(".py") and not name.startswith("test_"):
            with open(os.path.join(here, name), encoding="utf-8") as f:
                calls = [n for n in ast.walk(ast.parse(f.read())) if isinstance(n, ast.Call) and n.args]
            for call in calls:
                if getattr(call.func, "attr", getattr(call.func, "id", "")) == "tr":
                    bare |= {(name, n.value) for n in ast.walk(call.args[0]) if isinstance(n, ast.Constant)
                             and isinstance(n.value, str) and n.value[:1].isupper() and n.value not in own}
    bare -= {("station.py", "Verso Station"), ("tasks.py", "WAITS")}      # a name, and not a text
    assert not bare, sorted(bare)


def actions():
    st = station.Station(ui=False)
    st.h = dict(st.h)
    class Idle:
        @staticmethod
        def idle_add(fn, *a): return fn(*a)
    st.GLib, dialogs, calls = Idle(), [], []
    out = {"code": 409, "answer": {"code": "confirmation_required", "detail": "confirm first"}}
    def fake_post(path, body=None): calls.append(path); return out["code"], out["answer"]
    st.h["verso_post"] = fake_post
    st.confirm = lambda body, yes, danger=False, **kw: dialogs.append(body)
    st.stop_engine({"engine_id": "e1"}); st.tasks.cancel({"run_id": "r3"}); st.tasks.allow({"run_id": "r3"})
    assert len(dialogs) == 3 and calls == [] and st.busy is None
    st.post("/station/engines/e1/start", {})
    wait(lambda: len(dialogs) == 4)
    assert calls == ["/station/engines/e1/start"] and st.busy is None
    out.update(code=204, answer={})
    st.post("/station/engines/e1/start", {"confirm": True})
    wait(lambda: len(calls) == 2 and st.busy is None)
    assert st.busy is None and len(dialogs) == 4

def downloads():
    """The download worker without GTK: each failure is reported as it should be, and a failed
    download leaves no half-written file behind."""
    import tempfile
    st = station.Station(ui=False)
    st.h = dict(st.h)
    class Idle:
        @staticmethod
        def idle_add(fn, *a): return fn(*a)
    st.GLib = Idle()
    notes, opened = [], []
    st.note = lambda t: notes.append(t)
    st.open_folder = lambda: opened.append(True)
    art = {"artifact_id": "a1", "name": "x.bin"}
    with tempfile.TemporaryDirectory() as tmp:
        st.downloads = lambda: os.path.join(tmp, "Verso")   # no writing to the real Downloads

        def fetch():
            before = len(notes)            # notes accumulate: this fetch must add exactly two
            st.download(art)                   # a thread; the Idle trick runs the report here
            wait(lambda: st.busy is None)
            assert len(notes) == before + 2 and not opened, notes   # two new reports per fetch, folder shut
            assert notes[before] == st.tr("Downloading {name}…", name="x.bin"), notes
            return notes[-1]

        def fetch_one():
            st.download(art)
            wait(lambda: st.busy is None)
            return notes[-1]

        def raises(exc):
            def opener(path, **kw):
                raise exc
            return opener

        def never(path, **kw):
            raise AssertionError("verso_open should not be reached")

        class Flaky:                           # a response that gives one chunk and then breaks
            def __init__(self):
                self.left = 1
            def __enter__(self):
                return self
            def __exit__(self, *exc):
                return False
            def read(self, size):
                if self.left:
                    self.left -= 1
                    return b"x" * size
                raise ConnectionResetError("the connection broke")

        # (1) the server answers with an error: the note carries its code
        st.h["verso_open"] = raises(urllib.error.HTTPError("http://verso/artifacts/a1/content",
                                                           404, "nf", {}, None))
        assert "404" in fetch()
        # (2) the connection breaks while opening: Verso Station is not answering
        st.h["verso_open"] = raises(urllib.error.URLError("down"))
        assert fetch() == st.tr("Verso Station is not answering.")
        # (3) the token file is missing before any local file exists: the same report
        st.h["verso_open"] = raises(FileNotFoundError(2, "no such file"))
        assert fetch() == st.tr("Verso Station is not answering.")
        folder = st.downloads()
        assert not os.path.exists(folder) or os.listdir(folder) == []   # nothing left behind
        # (4) the folder cannot be made: a local problem, reported as "Could not save"
        with tempfile.TemporaryDirectory() as tmp2:
            block = os.path.join(tmp2, "block")
            with open(block, "w"):
                pass
            st.downloads = lambda: block       # a regular file: makedirs cannot use it
            st.h["verso_open"] = never
            assert fetch().startswith(st.tr("Could not save {name}: {error}",
                                            name="x.bin", error="")[:10])
        # (5) the copy breaks midway: Verso Station is not answering, and nothing is left behind
        with tempfile.TemporaryDirectory() as tmp3:
            st.downloads = lambda: tmp3
            st.h["verso_open"] = lambda path, **kw: Flaky()
            assert fetch() == st.tr("Verso Station is not answering.")
            assert os.listdir(tmp3) == []
        # (6) an artifact with no name at all: the worker must not raise, busy is cleared and the
        # failure is reported the same way. The folder is an existing one inside the tmp still in
        # use, since tmp3 is already gone and writing into it again would leave a directory behind.
        st.downloads = lambda: os.path.join(tmp, "Verso")
        st.h["verso_open"] = raises(urllib.error.URLError("down"))
        before = len(notes)
        st.download({"artifact_id": "a2"})
        wait(lambda: st.busy is None)
        assert len(notes) == before + 2, notes
        assert notes[-1] == st.tr("Verso Station is not answering."), notes
        # (7) a batch: every file gets its turn, the folder is shown once and the failure is counted
        import io
        def opener(path, **kw):
            if "/b2/" in path:
                raise urllib.error.URLError("down")
            return io.BytesIO(b"data")
        st.h["verso_open"], st.selected = opener, "gallery"
        st.marks.marked["gallery"] = {"b1", "b2", "b3"}
        st.names.update(b1="same.txt", b2="lost.txt", b3="same.txt")
        st.files_download_selected()
        wait(lambda: notes[-1] == st.tr("Downloaded {ok} \u00b7 failed {bad}", ok=2, bad=1))
        assert len(os.listdir(st.downloads())) == 2 and opened == [True], os.listdir(st.downloads())
        assert any(n.startswith("3/3 ") for n in notes) and st.batch == "" and len(st.marks.marked["gallery"]) == 3
        # (8) stopped in the second of three: the first stays, the unfinished one goes, the third is not asked
        asked = []
        class Long(io.BytesIO):
            def read(self, size):
                st.halt.set()
                return b"x" * 10
        def opener(path, **kw):
            asked.append(path)
            return Long() if "/b2/" in path else io.BytesIO(b"data")
        st.h["verso_open"], st.halt_button = opener, None
        st.files_download_selected()
        wait(lambda: notes[-1] == st.tr("Download stopped \u00b7 saved {ok} of {n}", ok=1, n=3))
        assert len(asked) == 2 and len(os.listdir(st.downloads())) == 3 and opened == [True] and st.busy is None
        st.h["verso_open"] = lambda path, **kw: Long()          # one file alone, and the next try is not stopped
        assert fetch_one() == st.tr("Download stopped") and len(os.listdir(st.downloads())) == 3
        st.h["verso_open"] = lambda path, **kw: io.BytesIO(b"data")
        assert "Verso" in fetch_one() and len(os.listdir(st.downloads())) == 4
        # (9) the window closes in the middle: no half of a file is left, and a whole one is not touched
        gone = threading.Event()
        class Held(io.BytesIO):
            def read(self, size):
                gone.wait(5)
                return b"x"
        st.h["verso_open"] = lambda path, **kw: Held()
        st.download(art)
        wait(lambda: len(os.listdir(st.downloads())) == 5)
        assert st.download_drop() is False and len(os.listdir(st.downloads())) == 4
        gone.set(); wait(lambda: st.busy is None)
        st.download_drop(); assert len(os.listdir(st.downloads())) == 4

def station_reads():
    """An idle station is asked rarely, and at once when there is a reason; between the reads its last word stays."""
    import io, json
    st = station.Station(ui=False)
    asked, active, up = [], [], [True]
    engine = {"engine_id": "e", "state": "stopped"}
    def verso(path, *_a, **_k):
        if not up[0]:
            return None
        return {"/status": {"server_version": "1"}, "/tools": {"tools": []}}.get(path, {"runs": list(active)} if "/runs" in path else {})
    broken = []
    def verso_open(path, **_k):
        if path != "/station" or not up[0]:
            raise OSError
        asked.append(1)
        if broken:
            raise broken[0]
        return io.BytesIO(json.dumps({"engines": [engine]}).encode())
    st.h = {**station.shared(), "verso": verso, "verso_open": verso_open}
    st.files.read = st.journals.read = lambda fresh=False: None
    st.tasks.look = lambda fresh=False: None
    st.side_count_update = st.render = st.refresh_live = st.maybe_switch = lambda: None
    st.status = types.SimpleNamespace(set_text=lambda _t: None)
    done = threading.Event()
    st.GLib = types.SimpleNamespace(idle_add=lambda fn, *a: (fn(*a), done.set()))
    def reads(n=1):
        before = len(asked)
        for _ in range(n):
            done.clear(); st.poll(); assert done.wait(5)
        return len(asked) - before
    assert reads() == 1 and reads(3) == 0 and st.data["station"]["engines"] == [engine]
    st.station_at -= 20
    assert reads(3) == 1                             # its time has come, once
    active.append(R("r1", "running"))
    assert reads() == 0 and reads(2) == 2            # a task: at every read
    active.clear()
    assert reads() == 1 and reads() == 1 and reads(2) == 0      # and once more after the last one is over
    done.clear(); st.read_soon(); assert done.wait(5) and len(asked) and reads() == 0
    st.busy = True
    assert reads(2) == 2
    st.busy = None
    engine["state"] = "starting"; st.station_at = float("-inf")
    assert reads(3) == 3
    up[0] = False
    reads(); assert st.data["station"] is None and not st.data["up"]    # a server that is down has no engines
    up[0] = True; engine["state"] = "stopped"
    assert reads() == 1 and reads() == 0
    # a driver that fails is asked once a read, and its reason comes with that answer; a silent one has none
    broken.append(urllib.error.HTTPError("/station", 503, "no", {}, io.BytesIO(b'{"detail": "no driver"}')))
    st.station_at = float("-inf")
    assert reads() == 1 and st.data["station"] is None and st.data["station_error"] == "no driver"
    broken[:] = [TimeoutError()]
    assert reads() == 1 and st.data["station"] is None and "station_error" not in st.data and st.data["up"]


def journal_walk():
    """The statistics fetch, without GTK or network: the pages are walked with `next_cursor`, the
    walk stops at null or at the cap, `since` is on every page, and the merged shape is the one the
    page reads — plus the flag that the cap cut the period short."""
    def server(pages, key):
        asked = []

        def fetch(path):
            asked.append(path)
            return pages[min(len(asked) - 1, len(pages) - 1)]

        return asked, fetch

    key = "samples"
    asked, fetch = server([{"samples": [{"at": "a"}, {"at": "b"}], "next_cursor": "c1"},
                           {"samples": [{"at": "c"}], "next_cursor": None}], key)
    # (the walk below is the plain one; a page with no answer at all raises, further down)
    got = journals.walk(fetch, "/perf", key, "2026-01-01T00:00:00Z")
    assert [r["at"] for r in got["samples"]] == ["a", "b", "c"], got
    assert got["truncated"] is False and len(asked) == 2, (got, asked)
    assert all("since=2026-01-01T00:00:00Z" in p and "limit=200" in p for p in asked), asked
    assert "cursor" not in asked[0] and "cursor=c1" in asked[1], asked

    many = [{key: [{"at": i}], "next_cursor": "more"} for i in range(journals.PAGES_CAP)]
    asked, fetch = server(many, key)               # a busy journal that never runs out
    got = journals.walk(fetch, "/perf", key, "2026-01-01T00:00:00Z")
    assert len(got["samples"]) == journals.PAGES_CAP and got["truncated"] is True, got
    assert len(asked) == journals.PAGES_CAP, asked

    asked, fetch = server([{key: [], "next_cursor": None}], key)
    assert journals.walk(fetch, "/requests", "requests", "s") == \
        {"requests": [], "truncated": False}, asked
    assert journals.period_seconds("30 days") == 30 * 24 * 3600
    assert journals.period_seconds("nonsense") == journals.period_seconds("24 hours")
    assert journals.since_of(3600).endswith("Z") and "T" in journals.since_of(60)
    st = station.Station(ui=False)
    assert st.journals.period == "24 hours", st.journals.period      # the span the page opens on
    asked = []
    st.journals.read = lambda: asked.append(st.journals.period)
    st.journals.set_period("7 days")
    assert st.journals.period == "7 days" and asked == ["7 days"]    # changed: read again at once
    st.journals.set_period("24 hours")
    st.journals.set_period("never")
    assert st.journals.period == "24 hours" and len(asked) == 2   # unknown: refused
    # the call site: the fetch really takes the query read_journal builds — with a bare path every
    # page would answer the same newest rows, doubled and always "truncated"
    asked_q = []
    st.h = dict(st.h)
    st.h["verso"] = lambda q, **kw: (asked_q.append(q),
                                     {"samples": [{"at": "x"}], "next_cursor": "n1"})[1]
    walked = journals.walk(st.h["verso"], "/perf", "samples", "s")
    assert len(asked_q) == journals.PAGES_CAP, len(asked_q)   # the walk ends at the cap
    assert all("since=s" in q and "limit=200" in q for q in asked_q), asked_q[:2]
    assert "cursor" not in asked_q[0] and "cursor=n1" in asked_q[1], asked_q[:2]
    assert walked["truncated"] is True and len(walked["samples"]) == journals.PAGES_CAP, walked
    st.h["verso"] = lambda q, **kw: {"samples": [{"at": "x"}], "next_cursor": None}
    del asked_q[:]
    assert journals.walk(st.h["verso"], "/perf", "samples", "s") == \
        {"samples": [{"at": "x"}], "truncated": False}   # one page, no duplicate, walk stopped
    # a page that is no dict at all ends the walk with an error, so the caller keeps what it showed
    seen_bad = []

    def broken(query):
        seen_bad.append(query)
        return None if len(seen_bad) > 1 else {"samples": [{"at": "a"}], "next_cursor": "n1"}

    try:
        journals.walk(broken, "/perf", "samples", "s")
    except Exception:
        pass
    else:
        raise AssertionError("a page with no answer must not end the walk quietly")
    # the worker's own list: /perf lists its rows under "samples", and the page must find them
    # there under the data key "perf" — anything else leaves the performance card empty
    assert journals.JOURNALS == (("requests", "/requests", "requests"),
                                ("perf", "/perf", "samples"),
                                ("switches", "/switches", "switches")), journals.JOURNALS
    served = {"/requests": {"requests": [{"outcome": "ok"}]},
              "/perf": {"samples": [{"at": "x", "cpu": 1.0}]},
              "/switches": {"switches": [{"target": "E1"}]}}
    st.h = dict(st.h)
    st.h["verso"] = lambda q, **kw: served[q.split("?")[0]]
    read = {key: journals.walk(st.h["verso"], path, rows, "s")
            for key, path, rows in journals.JOURNALS}
    import insights
    assert [r["cpu"] for r in insights._rows(read["perf"], "samples")] == [1.0], read["perf"]
    assert insights._rows(read["requests"], "requests") and insights._rows(read["switches"],
                                                                          "switches"), read


def tools_read():
    """No GTK: the list of tools comes without the poll and its slow station; a failure keeps what was shown; an
    answer begun before a change is dropped and read again."""
    import io, json
    out, asked, gate = {"tools": [{"tool_id": "a/b", "title": "B", "llm": {"name": "b"}}, {"tool_id": "a/c"}]}, [], threading.Event()

    def verso_open(path, **_k):
        asked.append(path)
        answer = json.dumps({"tools": out["tools"]}).encode()       # what the server held when it was asked
        gate.wait(5)
        if out["tools"] is None:
            raise urllib.error.HTTPError(path, 500, "no", {}, None)
        return io.BytesIO(answer)
    stub, tools.read = tools.read, LIST             # it calls itself again
    st = station.Station(ui=False)
    st.h = {"verso_open": verso_open, "verso": lambda path, **_k: {"templates": [path]}}
    st.GLib = types.SimpleNamespace(idle_add=lambda fn, *a: fn(*a))
    idle = lambda: not st.tools_reading
    LIST(st); assert not asked                      # another page is open
    st.selected, st.polling = "tools", True         # a poll that hangs is no reason to wait
    gate.set(); LIST(st); wait(idle)
    assert asked == ["/admin/tools"] and st.data["installed"] == out["tools"] and st.data["llm"] == [{"name": "b"}]
    assert st.data["ready"] == ["/pipeline-templates"] and not st.data["installed_error"]
    kept, out["tools"] = out["tools"], None
    LIST(st); wait(idle)
    assert st.data["installed"] == kept and st.data["installed_error"]
    out["tools"] = kept; gate.clear(); del asked[:]
    shown = []
    st.render = lambda: shown.append(st.data["installed"])
    LIST(st); wait(lambda: asked)
    LIST(st); assert not st.tools_again             # the next poll does not ask twice
    out["tools"] = [{"tool_id": "a/d"}]
    LIST(st, fresh=True); gate.set(); wait(lambda: shown and idle())
    assert shown == [[{"tool_id": "a/d"}]] and len(asked) == 2
    tools.read = stub

import functools

@functools.lru_cache(maxsize=1)
def application():
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Adw, Gio
    app = Adw.Application(application_id=station.APP_ID + ".Smoke", flags=Gio.ApplicationFlags.NON_UNIQUE)
    app.register(None)
    return app

def check_pages(st):
    for name, _, _ in station.VIEWS:
        st.select(name)
        assert st.pages[name].get_first_child() is not None and st.stack.get_visible_child_name() == name
    st.select("tasks")
    for key, _ in tasks.FILTERS:
        st.tasks.only(key)
        assert st.tasks.filter == key and st.pages["tasks"].get_first_child() is not None

def ui():
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.h = {**st.h, "verso": lambda *a, **k: None}      # a pretended window asks no real server
    st.apply({"status": {}, "devices": {"devices": [{"device_id": "d1"}]}, "runs": {"runs": RUNS},
              "tools": {"tools": [{"tool_id": "t1", "title": "T1"}]}, "stats": {k: 40 + i for i, (_, k, _, _) in enumerate(station.METRICS)},
              "station": {"engines": [{"engine_id": "e1", "title": "E1", "state": "stopped",
                                       "speed": {"tokens_per_second": 9}, "presets": [{"preset_id": "p1"}]}],
                          "actions": [{"action_id": "a1", "title": "A1"}]}})
    assert st.data["up"] and st.history["cpu"]
    check_pages(st)
    # (a) live: fresh stats move the open page in place, the page is not torn down
    from gi.repository import Gtk
    st.select("overview")
    first = st.pages["overview"].get_first_child()
    stats = {k: 40 + i for i, (_, k, _, _) in enumerate(station.METRICS)}
    stats["cpu"] = 77
    st.apply({**st.data, "stats": stats})
    assert st.pages["overview"].get_first_child() is first
    labels = []
    walk(st.pages["overview"], Gtk.Label, labels)
    assert any(l.get_text() == f"{stats['cpu']} %"
               for l in labels), [l.get_text() for l in labels]
    st.select("monitoring")
    first = st.pages["monitoring"].get_first_child()
    stats = {k: 40 + i for i, (_, k, _, _) in enumerate(station.METRICS)}
    stats["cpu"] = 33
    st.apply({**st.data, "stats": stats})
    assert st.pages["monitoring"].get_first_child() is first
    labels = []
    walk(st.pages["monitoring"], Gtk.Label, labels)
    assert any(l.get_text() == f"{stats['cpu']} %"
               for l in labels), [l.get_text() for l in labels]

def needs_ui():
    """--ui: a system too old for the window gets a page with a way on, and no traceback."""
    from gi.repository import Adw, Gtk
    import needs
    assert needs.met()
    kept, needs.ADW = needs.ADW, (Adw.get_major_version(), Adw.get_minor_version() + 1)
    try:
        assert not needs.met()
    finally:
        needs.ADW = kept
    opened = []
    page = needs.page("Ubuntu 24.04.3 LTS", opened.append)
    assert any("Ubuntu 24.04.3 LTS" in label.get_text() for label in found(page, Gtk.Label))
    for b in found(page, Gtk.Button):
        b.emit("clicked")
    assert opened == [needs.GUIDE, needs.ASK + "title=Station+window+for+Ubuntu+24.04.3+LTS"], opened


def overview_ui():
    """--ui: Overview says what is known and no more — a first read, a broken driver, a busy station and
    failed tasks each have their words — and a redraw keeps the keyboard and the place of the page."""
    from gi.repository import Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
        read_files = poll
    st = Mock(application(), ui=True)
    st.h = {**st.h, "verso": lambda *a, **k: None}      # a pretended window asks no real server
    page = st.pages["overview"]
    said = lambda: [l.get_text() for l in found(page, Gtk.Label)]
    down, none = st.tr("Verso Station is not answering"), st.tr("Nothing running")
    assert st.tr("Loading\u2026") in said() and down not in said(), said()
    st.apply({"status": None, "runs": None})
    assert down in said(), said()
    button = lambda name: next((b for b in found(page, Gtk.Button) if b.get_name() == name), None)
    asked, real = [], station.subprocess
    station.subprocess = types.SimpleNamespace(Popen=lambda cmd, **k: asked.append(cmd))
    button("go:server").emit("clicked")                 # the start is followed, and a failed one is told
    station.subprocess = real
    assert asked == [["systemctl", "--user", "start", "verso-station"]] and st.start_state() == "starting" and button("go:server") is None
    st.started -= station.START_WAIT
    st.apply({"status": None, "runs": None})
    assert st.start_state() == "failed" and button("go:server") and any("journalctl" in t for t in said())
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    gib = 2 ** 30
    base = {"status": {}, "tools": {"tools": [{"tool_id": "t1", "title": "T1"}]},
            "stats": {"gpu_busy": 7, "vram": 15.8 * gib, "vram_total": 16 * gib, "cpu": 5, "cpu_temp": 85.0},
            "station": {"engines": []},
            "runs": {"runs": [R("a", "succeeded"), R("b", "failed", finished_at=now), R("c", "cancelled")]}}
    st.apply({**base, "station": None, "station_error": "no <command>"})
    assert st.started is None and "no <command>" in said() and none not in said(), said()
    st.apply({**base, "runs": None})
    assert st.tr("The list of tasks could not be read") in said() and none in said(), said()
    st.apply({**base, "station": {"engines": [], "busy": "<queue>"}})
    assert none in said() and st.tr("The station is busy: {reason}", reason="<queue>") in said(), said()
    assert tasks.finished(base["runs"]) == "1" and tasks.finished({**base["runs"], "next_cursor": "x"}) == "1+"
    # the memory is over its critical limit and the processor over the first one: a sign and a colour
    marked = {l.get_text(): l.get_css_classes() for l in found(page, Gtk.Label) if l.get_text().startswith("\u26a0")}
    import insights
    assert len(marked) == 2 and "station-bad" in marked["\u26a0 " + insights.number(st, 15.8, 1) + " " + st.tr("GB")], marked
    assert "station-warn" in marked["\u26a0 85 °C"], marked
    # an old failure is no news; every card that leads somewhere leads there
    import overview
    old = R("z", "failed", finished_at="2024-05-17T09:14:03Z")
    assert [r["run_id"] for r in overview.failed_lately([old] + base["runs"]["runs"])] == ["b"]
    for name, view in (("engines", "engines"), ("tasks", "tasks"), ("cpu", "monitoring")):
        button("go:" + name).emit("clicked")
        assert st.selected == view
        st.select("overview")
    st.tasks.search(q="nothing like it")
    button("go:failed").emit("clicked")
    assert (st.selected, st.tasks.filter, st.tasks.find["q"]) == ("tasks", "failed", "")
    st.tasks.only("all")
    st.select("overview")
    # two engines are two lines, and the speed follows in place
    two = lambda v: {"engines": [{"engine_id": "e1", "title": "E1", "state": "running", "speed": {"tokens_per_second": v}},
                                 {"engine_id": "e2", "title": "E2", "state": "starting"}]}
    st.apply({**base, "station": two(9)})
    first = button("go:engines")
    st.apply({**base, "station": two(42)})
    assert button("go:engines") is first and {"E1", "E2"} <= set(said()), said()
    assert any(st.tr("{v} tok/s", v=42) in t for t in said()), said()
    # the first in the line is asked about, the others are counted; a redraw keeps the hand and the place
    st.win.set_default_size(900, 420); st.win.present()
    waits = [R(f"q{i}", "queued", wait_reason="engine_switch_needed") for i in range(5)]
    st.apply({**base, "runs": {"runs": waits + base["runs"]["runs"]}})
    settle(st)
    assert [b.get_name() for b in found(page, Gtk.Button) if b.get_name().endswith(":allow")] == ["task:q4:allow"]
    assert st.tr("More tasks wait for your answer: {n}", n=4) in said(), said()
    view = page.get_parent().get_parent().get_vadjustment()
    button("go:cpu").grab_focus(); settle(st)
    top = view.get_value()
    st.apply({**base, "runs": {"runs": [R("n", "running")] + waits + base["runs"]["runs"]}})
    settle(st)
    assert st.win.get_focus().get_name() == "go:cpu" and top > 0 and view.get_value() == top, (
        st.win.get_focus().get_name(), top, view.get_value())
    st.win.close()


def wide():
    """(b) wide: six long artifact names wrap instead of stretching the Tasks page past the
    narrowest window we support, 640 pixels wide."""
    from gi.repository import Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    arts = [{"artifact_id": f"a{i}", "name": "n" * 60} for i in range(6)]
    st.apply({"status": {}, "devices": {"devices": []}, "runs": {"runs": [R("r1", "succeeded",
                                                                             artifacts=arts)]},
              "tools": {"tools": []}, "stats": {}, "station": {}})
    st.select("tasks")
    width = st.win.get_content().measure(Gtk.Orientation.HORIZONTAL, -1)[0]
    assert width <= 640, width
    # every artifact is a regular button: not flat, with the icon of its type and its name
    btns = []
    walk(st.pages["tasks"], Gtk.Button, btns)
    files = [b for b in btns if (b.get_tooltip_text() or "").count("n" * 60) == 1]
    assert len(files) == 6, len(files)
    for b in files:
        assert not b.has_css_class("flat"), "artifact buttons must look like real buttons"
        imgs, labs = [], []
        walk(b, Gtk.Image, imgs); walk(b, Gtk.Label, labs)
        assert len(imgs) == 1
        assert any(l.get_text() == "n" * 60 for l in labs), [l.get_text() for l in labs]

def frame_ui():
    """--ui: the heading stands in one place on every page, at any width, filled, empty or without a server;
    the page under it starts at the same left edge."""
    from gi.repository import Adw, Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    full = {"status": {}, "devices": {"devices": [{"device_id": "d1", "name": "D1"}]},
            "runs": {"runs": [R("r1", "succeeded")]}, "tools": {"tools": []}, "stats": {"cpu": 1},
            "files": {"files": [{"artifact_id": "a", "name": "a.txt", "media_type": "text/plain", "size": 5}],
                      "total": 1, "total_size": 5, "hidden": False},
            "storage": {"files": 1, "bytes": 5, "categories": [{"kind": "document", "bytes": 5}]},
            "station": {"engines": [{"engine_id": "e1", "title": "E1", "state": "stopped"}],
                        "actions": [{"action_id": "a1", "title": "A1"}]}}
    import page as frame
    assert [frame.count(w, 5, 3) for w in (450, 811, 812, 1223, 1224, 3000)] == [1, 1, 2, 2, 3, 3]
    assert [frame.count(3000, n, 3, even=True) for n in range(8)] == [1, 1, 2, 3, 2, 3, 3, 3]
    bare = {**full, "devices": {"devices": []}, "runs": {"runs": []}, "station": {"engines": [], "actions": []},
            "files": {"files": [], "total": 0, "total_size": 0, "hidden": False}}
    st.win.present()
    for name, data in (("full", full), ("bare", bare), ("down", {"status": None})):
        st.data = {}
        st.apply(data)
        for width in (640, 900, 1900) if name == "full" else (900,):
            st.win.set_default_size(width, 700)
            places = {}
            for view, _, _ in station.VIEWS:
                st.select(view)
                until(lambda: width_ok(st, width))
                settle(st)
                page = st.pages[view]
                title = next(l for l in found(page, Gtk.Label) if l.has_css_class("station-title"))
                ok, b = title.compute_bounds(st.win)
                places[view] = (round(b.get_x()), round(b.get_y()), round(b.get_height()))
                assert title.get_text() == st.tr(dict((v, t) for v, _, t in station.VIEWS)[view]), view
                if name == "down" and view != "settings":
                    assert st.tr("Start Verso Station") in [x.get_label() for x in found(page, Gtk.Button)], view
            assert len(set(places.values())) == 1, (name, width, places)
            for view in ("tasks", "devices", "gallery") if name == "bare" else ():
                st.select(view); settle(st)      # nothing there: said in the middle of the page
                empty = found(st.pages[view], Adw.StatusPage)[0]
                title = next(l for l in found(empty, Gtk.Label) if l.get_text() == empty.get_title())
                port, left, said = (w.compute_bounds(st.win)[1] for w in (st.pages[view].get_parent(), empty, title))
                middle = lambda b: (b.get_x() + b.get_width() / 2, b.get_y() + b.get_height() / 2)
                assert port.get_y() + port.get_height() - left.get_y() - left.get_height() < 30, (view, "not all that is left")
                assert abs(middle(port)[0] - middle(said)[0]) < 3 and abs(middle(left)[1] - middle(said)[1]) < 90, view
            if name == "full":          # all take the width; cards side by side where there is room, rows never
                for view in ("overview", "tasks", "devices", "engines", "tools", "actions", "statistics", "storage", "settings"):
                    st.select(view); settle(st)
                    cards = view == "overview"
                    grid = next(b for b in found(st.pages[view], Gtk.Box)
                                if isinstance(b.get_layout_manager(), frame.columns_class())) if cards else st.pages[view]
                    spots, kid = [], grid.get_first_child()
                    while kid is not None:
                        ok, b = kid.compute_bounds(grid)
                        spots.append((b.get_x(), b.get_x() + b.get_width()))
                        kid = kid.get_next_sibling()
                    assert (len({x for x, _ in spots}) > 1) == (cards and width == 1900), (view, width, spots)
                    left = min(x for x, _ in spots)
                    assert abs(max(end for _, end in spots) - left - grid.get_width()) <= 3, (view, width, spots)


def engines_ui():
    """Engines: the cards tell what runs and follow a poll in place, only buttons that would work are
    offered, a preset of another mode offers the mode, and a refusal is asked about in plain words."""
    from gi.repository import Adw, Gtk
    import engines
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    mode = {"action_id": "mode.server", "title": "Server mode", "active": False, "group": "mode"}
    one = {"engine_id": "e1", "title": "E1", "kind": "chat", "state": "running", "preset": "p1",
           "speed": {"tokens_per_second": 96},
           "presets": [{"preset_id": "p1", "title": "P1"}, {"preset_id": "p2", "title": "P2", "detail": "long tasks"},
                       {"preset_id": "p3", "title": "P3", "requires_mode": "mode.server"}]}
    two = {"engine_id": "e2", "title": "E2", "kind": "images", "state": "stopped", "preset": None,
           "presets": [{"preset_id": "p1", "title": "P1"}]}
    def show(first=one, second=two, runs=0, **kw):
        st.apply({"status": {"runs": {"running": runs, "queued": 0}}, "devices": {"devices": []}, "runs": {"runs": []},
                  "tools": {"tools": []}, "stats": {},
                  "station": {"controllable": True, "engines": [first, second], "actions": [mode], **kw}})
    show()
    st.select("engines")
    page = st.pages["engines"]
    texts = lambda: [t for l in found(page, Gtk.Label) if l.get_visible() for t in l.get_text().split("\n")]
    def card(i): return [b for b in found(page, Adw.PreferencesGroup) if b.has_css_class("station-engine")][i]
    def offered(i=0):
        """label -> button of one card, only what is on the screen."""
        return {b.get_label(): b for b in found(card(i), Gtk.Button) if b.get_label() and b.get_visible()}
    T = st.tr
    line = lambda speed, preset="P1": f"{T('Chat')} \u00b7 {T('Up and running')} \u00b7 {preset} \u00b7 {T('{v} tok/s', v=speed)}"
    assert line(96) in texts(), texts()
    assert set(offered()) == {T("Stop")} and set(offered(1)) == {T("Start")}, (offered(), offered(1))
    # another poll moves the numbers in place: the list, and with it the focus, is the same widget
    drop = found(page, Gtk.DropDown)[0]
    show({**one, "speed": {"tokens_per_second": 41}}, runs=1)
    assert line(41) in texts() and found(page, Gtk.DropDown)[0] is drop
    assert T("After queue") in offered(1) and T("After queue") not in offered()   # nothing else is chosen there
    drop.set_selected(1)
    assert set(offered()) == {T("Stop"), T("Switch"), T("After queue")} and "long tasks" in texts()
    # a preset that needs a mode is never started into a refusal: the mode is offered instead
    drop.set_selected(2)
    assert set(offered()) == {T("Stop"), T("Turn on: {mode}", mode="Server mode")}, offered()
    # another preset runs now, whoever started it: the list follows it
    show({**one, "preset": "p2"})
    assert drop.get_selected() == 1 and line(96, "P2") in texts() and set(offered()) == {T("Stop")}
    # a busy station says why and takes no change
    show(busy="the queue")
    assert T("The station is busy: {reason}", reason="the queue") in texts()
    assert not offered()[T("Stop")].get_sensitive() and not offered(1)[T("Start")].get_sensitive()
    show({**one, "state": "unknown", "detail": "no route"})
    assert f"{T('Chat')} \u00b7 {T('State unknown')}" in texts() and "no route" in texts()
    # a refusal: the engine that stops is named, the button says what it does, a failure stays on the card
    show()
    asked, sent = [], []
    answers = [(409, {"code": "confirmation_required", "detail": "driver words"}), (502, {"detail": "no memory"})]
    st.h = dict(st.h)
    st.h["verso_post"] = lambda path, body=None: (sent.append((path, body)), answers.pop(0))[1]
    st.confirm = lambda body, yes, danger=False, heading="", agree="", **kw: asked.append((heading, body, agree, yes))
    offered(1)[T("Start")].emit("clicked")
    assert not offered()[T("Stop")].get_sensitive()          # one request at a time, and it shows
    until(lambda: asked)
    heading, body, agree, yes = asked.pop()
    assert heading == T("Start {engine}?", engine="E2") and "E1" in body and agree == T("Stop and start"), (heading, body)
    yes()
    until(lambda: st.busy is None)
    assert sent[-1] == ("/station/engines/e2/start", {"preset": "p1", "confirm": True}), sent
    assert T("Failed: {error}", error="no memory") in texts(), texts()
    # after the queue: agreed to first, and only then remembered
    show(runs=1)
    offered(1)[T("After queue")].emit("clicked")
    assert st.pending is None and len(asked) == 1
    asked.pop()[3]()
    assert st.pending["preset"] == "p1"
    st.clear_pending()
    q = lambda *a: engines.question(T, st.data["station"], *a)
    assert q("/station/engines/e1/start", {"preset": "p2"}, "x")[0] == T("Switch {engine} to {preset}?", engine="E1", preset="P2")
    assert q("/station/engines/e2/update", {}, "driver words") == ("E2", "driver words", T("Continue"))
    # one engine is left out of the automatic updates on its card; the rest of the policy goes along
    policy = {"auto": True, "check_hours": 6, "idle_minutes": 30, "manual": ["other"]}
    updatable = {**one, "update": {"current": "1", "available": None, "checked_at": None, "detail": None}}
    show(updatable)
    toggle = found(card(0), Adw.SwitchRow)[0]
    assert not toggle.get_visible() and not found(card(1), Adw.SwitchRow)   # an old server, no updates
    saved, st.admin_call = [], lambda path, method, body=None, **kw: saved.append((path, method, body))
    st.data["updates"] = policy
    st.refresh_live()
    assert toggle.get_visible() and toggle.get_active() and not st.drafts.get("updates")
    toggle.set_active(False)
    until(lambda: saved)
    assert saved == [("/admin/updates", "PATCH", {**policy, "manual": ["other", "e1"]})], saved
    st.drafts.clear()
    st.data["updates"] = {**policy, "auto": False}
    st.refresh_live()
    assert not toggle.get_active() and not toggle.get_sensitive() and not st.drafts.get("updates")
    adding_ui(st, page, one, two, show)
    # the server is up and its driver is not: the reason is on the page
    st.apply({"status": {}, "station": None, "runs": {"runs": []}, "station_error": "station.json: line 3"})
    assert "station.json: line 3" in texts() and T("Start Verso Station") not in texts(), texts()
    # no server: it can be started from here
    st.apply({"status": None, "station": None, "runs": None})
    assert T("Start Verso Station") in [b.get_label() for b in found(page, Gtk.Button)]


def adding_ui(st, page, one, two, show):
    """An engine is added by the station's own form and removed; the owner's engines offer no removal."""
    import io
    import json
    import urllib.error
    from gi.repository import Adw, Gtk
    import engines
    T = st.tr
    import re
    # the purposes the driver offers are the ones a card can name
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../crates/verso-station-driver/src/templates.rs")) as f:
        offered = dict(re.findall(r'\("([^"]+)", "([^"]+)"\)', f.read().split("const KINDS")[1].split("];")[0]))
    assert offered.pop("other") and offered == engines.KINDS, offered
    labels = lambda: [b.get_label() for b in found(page, Gtk.Button)]
    bins = lambda: [b for b in found(page, Gtk.Button) if b.get_icon_name() == engines.REMOVE]
    show()
    assert T("Add engine\u2026") not in labels() and not bins()      # an older server
    st.data["engine_templates"] = TEMPLATES
    st.render()
    add = [b for b in found(page, Gtk.Button) if b.get_label() == T("Add engine\u2026")]
    assert len(add) == 1 and isinstance(add[0].get_parent(), Adw.WrapBox)      # beside the title, as in Devices
    st.data["station"]["engines"] = []
    st.render()
    assert found(page, Adw.StatusPage) and T("Add engine\u2026") in labels()
    st.data["station"]["engines"] = [one, two]
    st.render()
    calls, asked = [], []
    mine = {"engine_id": "mine", "title": "Mine", "kind": "other", "state": "stopped", "removable": True}
    answers = [(409, {"code": "engine_refused", "detail": "file: There is no such file"}),
               (409, {"detail": "no such driver"}),
               (200, {"controllable": True, "engines": [one, two, mine], "actions": []}),
               (200, {"controllable": True, "engines": [one, two], "actions": []})]

    def verso_open(path, method="GET", body=None, admin=False, timeout=0):
        calls.append((method, path, body, admin))
        code, answer = answers.pop(0)
        raw = io.BytesIO(json.dumps(answer).encode())
        if code >= 400:
            raise urllib.error.HTTPError(path, code, "", {}, raw)
        raw.status = code
        return raw
    st.h = dict(st.h, verso_open=verso_open)
    toasts = []
    st.toast = lambda text, label=None, cb=None: toasts.append((text, label))
    d = engines.AddDialog(st)
    assert len(d.choices) == len(TEMPLATES)
    d.choices[0].emit("activated")
    row = lambda name: d.rows[name][0]
    assert not d.add.get_sensitive()                    # required fields are empty
    row("title").set_text("Mine")
    row("file").set_text("/x.yaml")
    assert d.add.get_sensitive() and row("kind").get_selected() == 1
    row("gpu").set_active(False)
    d.send()
    assert not d.add.get_sensitive()                    # one request at a time
    until(lambda: st.busy is None)
    assert calls[-1] == ("POST", "/admin/engines", {"template_id": "compose", "values": {
        "title": "Mine", "file": "/x.yaml", "kind": "images", "gpu": "false"}}, True), calls
    assert row("file").has_css_class("error") and d.wrong.get_revealed()
    assert d.wrong.get_title() == f"{T('Compose file')}: {T('There is no such file')}"
    row("file").set_text("/y.yaml")
    assert not row("file").has_css_class("error") and not d.wrong.get_revealed()
    d.send()
    until(lambda: st.busy is None)
    assert d.wrong.get_title() == "no such driver"      # not about a field: as it came
    d.send()
    until(lambda: st.busy is None)
    assert toasts.pop() == (T("{engine} is added", engine="Mine"), "Start")
    assert len(bins()) == 1 and bins()[0].get_sensitive()
    # a running one is stopped first; the removal is asked about
    st.data["station"]["engines"][2] = {**mine, "state": "running"}
    st.refresh_live()
    assert not bins()[0].get_sensitive()
    st.data["station"]["engines"][2] = mine
    st.refresh_live()
    st.confirm = lambda body, yes, danger=False, heading="", agree="", **kw: asked.append((heading, yes))
    bins()[0].emit("clicked")
    assert asked[0][0] == T("Remove {engine}?", engine="Mine") and len(calls) == 3
    asked[0][1]()
    until(lambda: st.busy is None)
    assert calls[-1] == ("DELETE", "/admin/engines/mine", None, True) and not bins(), calls


TEMPLATES = [{"template_id": "compose", "title": "Docker Compose", "detail": "An engine in containers, such as ComfyUI",
              "fields": [{"field_id": "title", "title": "Name", "kind": "text", "required": True},
                         {"field_id": "file", "title": "Compose file", "kind": "path", "required": True},
                         {"field_id": "kind", "title": "What it does", "kind": "choice", "default": "images",
                          "choices": [{"choice_id": "chat", "title": "Chat"}, {"choice_id": "images", "title": "Images"}]},
                         {"field_id": "gpu", "title": "Uses the GPU", "kind": "switch", "default": "true"}]}]


def settings_ui():
    """(d) settings: the toggle group shows the theme in use and follows set_theme both ways."""
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.select("settings")
    assert st.theme_group.get_active_name() == st.theme
    st.set_theme("dark")
    assert st.theme_group.get_active_name() == "dark"
    st.set_theme("system")
    assert st.theme_group.get_active_name() == st.theme == "system"
    # the switch is for the next window: this one stays as it is
    whole = next(r for r in found(st.pages["settings"], st.Adw.SwitchRow)
                 if r.get_title() == st.tr("Open on the whole screen"))
    assert not whole.get_active() and not st.win.is_maximized()
    whole.set_active(True)
    assert st.size == "maximized" and not st.win.is_maximized() and not st.prefs
    class Whole(Mock):
        def build(self, app): self.size = "maximized"; super().build(app)
    big = Whole(application(), ui=True)
    big.win.present(); until(big.win.is_maximized)
    big.win.destroy()
    # a setting of the server goes by itself: what is changed in a row goes as one policy, waits for
    # another action, stays on screen until it is read back, and a no puts the old value back
    from gi.repository import Adw, Gtk
    sent, first = [], {"auto": True, "check_hours": 6, "idle_minutes": 30}
    st.apply({"status": {}, "stats": {}, "runs": {"runs": []}, "devices": {"devices": []}, "station": {},
              "tools": {"tools": []}, "history": HISTORY, "updates": first})
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    st.set_section("Engines")
    def row(kind, title):
        return next(r for r in found(st.pages["settings"], kind) if r.get_title() == st.tr(title))
    st.busy = True
    row(Adw.SpinRow, "Check for updates (hours)").set_value(12)
    quiet = row(Adw.SpinRow, "Quiet chat before an update (minutes)")
    assert quiet.get_sensitive()
    row(Adw.SwitchRow, "Update engines automatically").set_active(False)
    assert not quiet.get_sensitive() and sent == []
    time.sleep(station.SAVE_WAIT / 1000 + 0.1); settle(st)
    assert sent == [], "it waits for the action that runs"
    st.busy = None
    until(lambda: sent)
    want = {"auto": False, "check_hours": 12, "idle_minutes": 30}
    assert sent == [("/admin/updates", "PATCH", want)], sent
    st.apply({**st.data, "updates": first})             # a read begun before the change
    assert st.policy("updates") == want
    st.apply({**st.data, "updates": want})              # and the one after it
    assert st.drafts == {} and st.policy("updates") == want
    st.save_policy("updates", check_hours=1)
    del st.admin_call
    st.admin_done(500, {"detail": "x"}, "")
    assert st.policy("updates") == want and row(Adw.SpinRow, "Check for updates (hours)").get_value() == 12
    until(lambda: not st.saving)                        # the timer finds nothing left to send
    # critical is never below high, and the defaults are one press away
    found(st.pages["settings"], Adw.ToggleGroup)[0].set_active_name("Monitoring")   # as a click does
    assert st.section == "Monitoring"
    spins = [s for s in found(st.pages["settings"], Gtk.SpinButton)]
    spins[0].set_value(100)
    assert (st.limits["gpu_temp_warn"], st.limits["gpu_temp_bad"]) == (100, 100), st.limits
    spins[1].set_value(70)
    assert (st.limits["gpu_temp_warn"], st.limits["gpu_temp_bad"]) == (70, 70), st.limits
    back = [b for b in found(st.pages["settings"], Gtk.Button) if b.get_label() == st.tr("Reset")]
    assert len(back) == 1 and back[0].get_visible()
    back[0].emit("clicked")
    import limits
    assert st.limits == limits.DEFAULTS and not back[0].get_visible(), st.limits

NETS = [{"network_id": "ts", "title": "Tailnet", "enabled": True, "state": "up",
         "detail": "the key is about to expire", "urls": ["https://pc.ts.net:8443"], "by_settings": []},
        {"network_id": "home", "title": "Home", "enabled": False, "state": "down",
         "urls": [], "by_settings": ["https://192.168.1.10:8443"]},
        {"network_id": "gone", "title": "Nowhere", "enabled": False, "state": "missing",
         "detail": "install tailscale on the station", "urls": [], "by_settings": []}]
BASE = {"status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
        "station": {}, "devices": {"devices": []}}


def network_reads():
    """The private networks are read only while their part of Settings is open — every such read runs a
    program on the station — the section it is read at once, and a failed answer keeps the last one."""
    import io, json
    asked, broken, answer = [], [False], {"networks": NETS}
    def verso(path, **_k):
        return {"runs": []} if "/runs" in path else {}
    def verso_open(path, **_k):
        if path != "/admin/networks":
            raise OSError
        asked.append(path)
        if broken[0]:
            raise OSError
        return io.BytesIO(json.dumps(answer).encode())
    class Idle:
        idle_add = staticmethod(lambda fn, *a: fn(*a))
    st = station.Station(ui=False)
    st.h = {**station.shared(), "verso": verso, "verso_open": verso_open}
    st.GLib = Idle()
    st.files.read = st.journals.read = lambda fresh=False: None
    st.tasks.look = st.side_count_update = st.refresh_live = st.maybe_switch = lambda *a, **k: None
    st.render, st.status = lambda: None, types.SimpleNamespace(set_text=lambda _t: None)
    st.selected, st.section = "overview", "Network"
    st.poll(); assert asked == [], asked                      # another page is open
    st.selected = "settings"
    st.poll(); assert asked == ["/admin/networks"] and st.data["networks"] == answer
    st.selected, st.section = "settings", "Engines"
    st.poll(); assert len(asked) == 1, asked
    broken[0] = True
    st.selected, st.section = "settings", "Network"
    st.poll(); assert len(asked) == 2 and st.data["networks"] == answer and st.data["networks_error"]
    broken[0] = False
    st.selected, st.section = "settings", "Engines"
    del asked[:]
    st.set_section("Network"); assert asked == ["/admin/networks"], asked     # chosen: read at once
    del asked[:]
    st.set_section("General")
    assert asked == [] and "networks_error" not in st.data and st.data["networks"] == answer


def network_ui():
    """--ui: Network in Settings — a row for an installed network and none for a missing one, one PATCH on a
    real change, a refusal puts the switch back, and a redraw with another value sends nothing at all."""
    from gi.repository import Adw, Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.h = dict(st.h)
    def never(*a, **k):
        raise AssertionError("nothing of the networks is read here: the test sets what the server holds")
    st.h["verso_open"] = never
    st.apply({**BASE, "networks": {"networks": NETS}})
    st.win.present()
    st.select("settings")
    st.set_section("Network")
    settle(st)
    page = st.pages["settings"]
    texts = lambda: [w.get_text() for w in found(page, Gtk.Label)]
    rows = {r.get_title(): r for r in found(page, Adw.SwitchRow)}
    assert set(rows) == {"Tailnet", "Home"}, list(rows)        # the missing one has no switch
    assert rows["Tailnet"].get_active() and not rows["Home"].get_active()
    assert not rows["Home"].get_use_markup() and not rows["Tailnet"].get_use_markup()
    assert rows["Tailnet"].get_subtitle() == "the key is about to expire"     # as a program said it
    assert rows["Home"].get_subtitle() == st.tr("Off"), rows["Home"].get_subtitle()
    assert "https://pc.ts.net:8443" in texts(), texts()
    line = next(t for t in texts() if "VERSO_LISTEN_HTTPS" in t)     # named for an off network too
    assert "https://192.168.1.10:8443" in line, line
    copied = []
    st.copy_text = copied.append
    next(b for b in found(page, Gtk.Button) if b.get_label() == st.tr("Copy")).emit("clicked")
    assert copied == ["https://pc.ts.net:8443"], copied
    sent = []
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    rows["Home"].set_active(True)
    assert sent == [("/admin/networks/home", "PATCH", {"enabled": True})], sent
    rows["Home"].set_active(True); rows["Tailnet"].set_active(True)
    assert len(sent) == 1, sent                            # the very same value is no change
    del st.admin_call
    st.admin_done(500, {"detail": "no"}, "")               # refused: the server has the last word
    settle(st)
    page = st.pages["settings"]
    assert st.busy is None and not next(r for r in found(page, Adw.SwitchRow)
                                       if r.get_title() == "Home").get_active()
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    before = list(sent)
    st.apply({**st.data, "networks": {"networks": [{**NETS[1], "enabled": True, "state": "up",
                                                    "urls": ["https://10.0.0.5:8443"]}]}})
    settle(st)
    assert sent == before, sent                           # drawn again with another value: nothing sent
    st.apply({**st.data, "networks": {"networks": [NETS[2]]}})
    settle(st)
    assert not found(st.pages["settings"], Adw.SwitchRow)
    assert "install tailscale on the station" in texts(), texts()
    st.apply({**st.data, "networks": {"networks": []}})
    settle(st)
    assert st.tr("This station knows no private networks") in texts(), texts()
    st.data.pop("networks", None)         # the last answer is kept on purpose: take it out to see the page as it is before any answer
    st.apply(BASE)
    settle(st)
    assert st.tr("Loading\u2026") in texts(), texts()
    st.apply({**BASE, "networks_error": True})
    settle(st)
    assert st.tr("Network settings are not available on this station") in texts(), texts()
    st.win.close()


def shots(d):
    """--shots: every view of a mock station, at three sizes in both themes, drawn into `d` as
    PNGs — the window must keep the size it was given. With VERSO_WIDE_SHOTS=1 the gallery is
    drawn once more at 2560x1440 from the very same fixture."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import GdkPixbuf, Gtk
    os.makedirs(d, exist_ok=True)
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.set_language(os.environ.get("VERSO_SHOTS_LANG", "ru"))     # the whole run, the extras included
    # 13 files: two real pictures, one odd and the rest text — a full page and a sparse one, with
    # names and types of every length, so the tiles show what they do with both
    _, png = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 96, 40).save_to_bufferv("png",
                                                                                             [], [])
    arts = [{"artifact_id": "g0", "name": "wide-shot.png", "media_type": "image/png",
             "size": len(png)},
            {"artifact_id": "g1", "name": "an-awfully-long-artifact-name-for-the-tiles.png",
             "media_type": "image/png", "size": len(png)},
            {"artifact_id": "g2", "name": "odd", "media_type": "application/x-unknown",
             "size": None},
            {"artifact_id": "g3", "name": "notes.txt", "media_type": "text/plain", "size": 5}]
    arts += [{"artifact_id": f"a{i}", "name": f"shot{i}.txt", "media_type": "text/plain",
              "size": 5} for i in range(9)]
    st.apply({"status": {}, "devices": {"devices": [{"device_id": "d1", "name": "D1",
                                                     "last_used_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}]},
              "runs": {"runs": [R("r1", "succeeded", artifacts=arts)]},
              "files": {"files": arts, "total": len(arts),
                        "total_size": sum(a["size"] or 0 for a in arts), "hidden": False},
              "storage": {"files": len(arts), "bytes": 1000, "hidden_files": 0, "hidden_bytes": 0,
                          "categories": [{"kind": "image", "bytes": 600}, {"kind": "document", "bytes": 400}],
                          "purge": {"file_days": 0, "files": 0, "bytes": 0, "blocked": False}},
              "tools": {"tools": [{"tool_id": "t1", "title": "T1"}]},
              "stats": {k: 40 + i for i, (_, k, _, _) in enumerate(station.METRICS)},
              "history": HISTORY, "requests": REQUESTS, "perf": PERF, "switches": SWITCHES,
              "station": {"engines": [
                  {"engine_id": "e1", "title": "E1", "state": "running", "preset": "p1",
                   "presets": [{"preset_id": "p1", "title": "P1"}, {"preset_id": "p2", "title": "P2"}]},
                  {"engine_id": "e2", "title": "E2", "state": "stopped", "preset": None,
                   "presets": [{"preset_id": "p1", "title": "P1"}]}],
                          "actions": [{"action_id": "act1", "title": "Rebuild the index",
                                       "detail": "Reads every finished run again"},
                                      {"action_id": "act2", "title": "A2", "active": True}]}})
    import gallery
    small = gallery.decode(png, "png", gallery.TILE)   # cached in this window: no tile reads
    for aid in ("g0", "g1"):
        gallery.remember(gallery.state(st), aid, small)
    for _, key, _, _ in station.METRICS:
        base = {"vram": 8, "ram": 16, "cpu": 40, "gpu_busy": 30, "gpu_w": 90, "watts": 120}.get(key, 40)
        st.history[key] = [base + 5 * ((i * 7) % 5) for i in range(30)]
    for w, h in ((640, 600), (900, 650), (1400, 900)):
        for theme in ("light", "dark"):
            st.set_theme(theme)
            st.win.set_default_size(w, h)
            st.win.present()
            for view, _, _ in station.VIEWS:
                st.select(view)
                until(lambda w=w: width_ok(st, w))
                settle(st)
                assert width_ok(st, w), (view, theme, w, st.win.get_width())
                paintable = Gtk.WidgetPaintable(widget=st.win)
                snap = Gtk.Snapshot()
                paintable.snapshot(snap, w, h)
                node = snap.to_node()
                assert node is not None, f"nothing was drawn for {view} at {w}x{h} ({theme})"
                texture = st.win.get_native().get_renderer().render_texture(node, None)
                path = f"{d}/{view}-{w}x{h}-{theme}.png"
                texture.save_to_png(path)
                print(path)
    # the states of the file manager the review asks to see: the selection mode, the dialog of a
    # deletion with its unchecked box, the hidden page and the storage summary — all from the same
    # fixture, in the theme and the language the run chose
    import files as files_mod
    st.set_theme(theme)
    st.win.set_default_size(1400, 900)
    st.select("gallery")
    until(lambda: width_ok(st, 1400))
    settle(st)
    st.marks.switch("gallery")
    settle(st)
    paint(st, d, "files-selection-1400x900")
    st.marks.switch("gallery")
    st.files.delete(arts[0])
    settle(st)
    paint(st, d, "files-delete-dialog-1400x900")
    st.dialog.close()          # a shot after it must not carry the dialog along
    st.dialog = None
    st.select("hidden")
    st.apply({**st.data, "files": {"files": [{"artifact_id": "h1", "name": "hidden.txt",
                                              "media_type": "text/plain", "size": 5}],
                                   "total": 1, "total_size": 5, "hidden": True}})
    settle(st)
    paint(st, d, "hidden-1400x900")
    st.select("storage")
    settle(st)
    paint(st, d, "storage-1400x900")
    st.select("tasks")
    st.marks.switch("tasks")
    settle(st)
    paint(st, d, "tasks-selection-1400x900")
    st.marks.switch("tasks")
    st.marks.switch("tasks")

    if os.environ.get("VERSO_WIDE_SHOTS") == "1":     # one extra, wide gallery shot
        st.set_theme("light")
        st.win.set_default_size(2560, 1440)
        st.win.present()
        st.select("gallery")
        until(lambda: width_ok(st, 2560, slack=20))
        settle(st)
        # the drawn page really holds 12 tiles: two rows of six, every cell the same width
        cards = grid_cells(st.pages["gallery"])
        assert len(cards) == 12, len(cards)
        top = cards[0].get_allocation().y          # rows are told apart by their y in the grid
        rows = sorted({c.get_allocation().y - top for c in cards})
        assert len(rows) == 2, (rows, [c.get_allocation() for c in cards])
        for row in rows:
            same = [c for c in cards if c.get_allocation().y - top == row]
            assert len(same) == 6, (row, len(same))
            assert len({c.get_allocated_width() for c in same}) == 1, row
        paintable = Gtk.WidgetPaintable(widget=st.win)
        snap = Gtk.Snapshot()
        paintable.snapshot(snap, 2560, 1440)
        node = snap.to_node()
        assert node is not None, "nothing was drawn for the gallery at 2560x1440"
        path = f"{d}/gallery-2560x1440-light.png"
        st.win.get_native().get_renderer().render_texture(node, None).save_to_png(path)
        print(path)
    st.set_theme("system")


def live():
    from gi.repository import GLib
    files.FilesPage.read, journals.Journals.read = READ, WALK
    tools.read = LIST
    st = station.Station(application())
    st.h = dict(st.h)
    def forbidden(*a, **k): raise AssertionError("unexpected state changing request")
    st.h["verso_post"] = forbidden
    end = time.time() + 15
    while time.time() < end and not st.data.get("up"):
        ctx = GLib.MainContext.default()
        while ctx.pending(): ctx.iteration(False)
        time.sleep(0.2)
    assert st.data.get("up"), "the server did not answer within 15s"
    for key in ("status", "stats", "station", "devices", "runs", "tools"):
        assert st.data.get(key) is not None, key
    check_pages(st)
    st.select("gallery"); until(lambda: (st.data.get("files") or {}).get("files") is not None)
    st.select("tools"); until(lambda: st.data.get("installed"))

def deferred():
    """The switch asked for later, with no GTK and no server: only what maybe_switch decides, and the
    start it makes is watched instead of sent."""
    eng = {"engine_id": "e1", "presets": [{"preset_id": "p1"}, {"preset_id": "p2"}]}
    clear = {"runs": {"running": 0, "queued": 0}}

    def fake(status, runs, busy=False):
        st = station.Station(ui=False)
        st.h = dict(st.h)
        def forbidden(*a, **k): raise AssertionError("a direct request was sent")
        st.h["verso_post"] = forbidden
        st.confirm = lambda body, yes, danger=False: None
        st.busy = busy
        st.data = {"up": True, "status": status, "runs": {"runs": runs},
                   "station": {"controllable": True, "engines": [eng]}}
        st.starts = []
        st.start_engine = lambda e, p=None, agreed=False: st.starts.append((e["engine_id"], p, agreed))
        st.defer_switch(eng, "p2")
        return st

    st = fake(None, None); st.maybe_switch()
    assert st.starts == [] and st.pending            # no list of runs: nothing is known
    st = fake({}, []); st.maybe_switch()
    assert st.starts == [] and st.pending            # a status without the counts is not consent
    st = fake(clear, [R("r5", "queued")]); st.maybe_switch()
    assert st.starts == [] and st.pending            # one of our runs still waiting
    st = fake({"runs": {"running": 1}}, []); st.maybe_switch()
    assert st.starts == [] and st.pending            # the server says one runs
    st = fake({"runs": {"queued": 2}}, []); st.maybe_switch()
    assert st.starts == [] and st.pending            # and two waiting
    st = fake(clear, [], busy=True); st.maybe_switch()
    assert st.starts == [] and st.pending            # an action of ours is still going
    st = fake(clear, [])
    st.maybe_switch(); st.maybe_switch()
    assert st.starts == [("e1", "p2", True)] and st.pending is None   # asked for once, with its preset
    st = fake(clear, []); st.defer_switch(eng, "gone"); st.maybe_switch()
    assert st.starts == [] and st.pending is None    # a preset no longer reported is not guessed
    st = fake(clear, []); st.clear_pending(); st.maybe_switch()
    assert st.starts == []                           # given up before it is made


def width_ok(st, w, slack=12):
    """The window really is the width asked for: a session without a window manager (the test
    container) keeps a few pixels of its own, and that is the display's, not the page's."""
    return abs(st.win.get_width() - w) <= slack


def until(cond, seconds=10.0):
    """Run the GTK loop until `cond`, so work handed back from a thread is really applied."""
    from gi.repository import GLib
    end = time.time() + seconds
    while not cond() and time.time() < end:
        ctx = GLib.MainContext.default()
        while ctx.pending(): ctx.iteration(False)
        time.sleep(0.01)
    assert cond()


def walk(w, want, out):
    """Every widget of the given kind under `w`, whatever its container calls its child."""
    if isinstance(w, want):
        out.append(w)
    c = w.get_first_child()
    while c is not None:
        walk(c, want, out)
        c = c.get_next_sibling()


def list_reads():
    """The list of files is read past a slow station, a late answer to an older query is dropped, and
    the same query is not asked twice at once unless something changed."""
    import io, json, urllib.parse
    asked, gates, drawn = [], {}, []
    def opener(path, **kw):
        q = dict(urllib.parse.parse_qsl(path.partition("?")[2]))
        if not path.startswith("/admin/files") or q["limit"] == "1":
            raise OSError
        asked.append(q["q"])
        gates.setdefault((q["q"], asked.count(q["q"])), threading.Event()).wait(5)
        return io.BytesIO(json.dumps({"files": [{"artifact_id": q["q"]}], "total": 1, "hidden": False}).encode())
    class Later:
        idle_add = staticmethod(lambda fn, *a: fn(*a))
    st = station.Station(ui=False)
    slow = threading.Event()
    st.h = {**st.h, "verso_open": opener, "verso": lambda path, **kw: slow.wait(5) and None}
    st.files.read = READ.__get__(st.files)
    st.apply, st.render, st.GLib, st.selected = lambda got: None, lambda: drawn.append(st.data["files"]), Later, "gallery"
    def go(q, n=1): gates.setdefault((q, n), threading.Event()).set()
    def names(): return [f["artifact_id"] for f in (st.data.get("files") or {}).get("files", [])]
    try:
        st.files.q = "a"; st.poll(); wait(lambda: asked == ["a"])
        go("a"); wait(lambda: names() == ["a"])
        assert st.polling, "the station has not answered yet, and the list is there"
        st.files.q = "old"; st.files.read(); wait(lambda: "old" in asked)
        st.files.read(); assert asked.count("old") == 1             # a tick asks nothing twice
        st.files.q = "new"; st.files.read(); go("new"); wait(lambda: names() == ["new"])
        go("old"); time.sleep(0.1)
        assert names() == ["new"] and len(drawn) == 2, "the late answer was drawn"
        st.files.q = "del"; st.files.read(); wait(lambda: "del" in asked)
        st.files.read(fresh=True); wait(lambda: asked.count("del") == 2)    # a file was deleted meanwhile
        go("del", 2); wait(lambda: names() == ["del"])
        go("del"); time.sleep(0.1); assert len(drawn) == 3
        def shorter():                                              # the last page is gone with its files
            drawn.append(1); st.files.page["gallery"] = 0
        st.render, st.files.page["gallery"] = shorter, 3
        go("del", 3); go("del", 4)
        st.files.read(); wait(lambda: st.data["files"]["offset"] == 0)
        time.sleep(0.1); assert asked.count("del") == 4 and st.files.asked is None
    finally:
        slow.set(); [g.set() for g in gates.values()]


def journal_reads():
    """The journals are read past a slow station; what comes for a period that is no longer chosen is
    dropped, never shown under the new one; the same period is walked again only after a while."""
    import io
    gate, slow, asked = threading.Event(), threading.Event(), []
    def verso(path, **kw):
        if path.startswith("/requests"):
            asked.append(path)
            n = len(asked)
            if n == 1:
                gate.wait(5)
            return {"requests": [{"id": n}]}
    def opener(path, **kw):
        if path == "/station":
            slow.wait(5)
        if path != "/admin/history":
            raise OSError
        return io.BytesIO(b'{"perf_every": 60}')
    class Later:
        idle_add = staticmethod(lambda fn, *a: fn(*a))
    st = station.Station(ui=False)
    st.h = {**st.h, "verso": verso, "verso_open": opener}
    st.journals.read = WALK.__get__(st.journals)
    st.apply, st.GLib = lambda got: None, Later
    st.selected, st.journals.period = "statistics", "30 days"
    st.data = {"requests": {"requests": [{"id": 0}]}, "journals_for": "30 days"}
    drawn = []
    st.render = lambda: drawn.append((st.journals.period, (st.data.get("requests") or {}).get("requests")))
    try:
        st.poll(); wait(lambda: asked)
        st.journals.set_period("24 hours")
        wait(lambda: len(drawn) == 2)
        assert st.polling and st.data["journals_for"] == "24 hours", "the journals waited for the station"
        assert st.data["history"] == {"perf_every": 60}      # with them: else the cards say it is off
        gate.set(); time.sleep(0.1)
        assert drawn == [("24 hours", None), ("24 hours", [{"id": 2}])], drawn    # neither the old one nor the late
        st.journals.read(); time.sleep(0.05); assert len(asked) == 2       # a tick walks nothing again
        st.journals.read(fresh=True); wait(lambda: len(drawn) == 3); assert len(asked) == 3
        st.journals.at -= journals.AGAIN; st.journals.read(); wait(lambda: len(drawn) == 4)
        st.selected = "overview"; st.journals.read(fresh=True); assert st.journals.asked is None
        st.read_again = False; st.read_soon(); assert st.read_again      # a page opened during a poll
    finally:
        gate.set(); slow.set()


def side_counts():
    """The numbers of the sidebar take one request, two of a server that does not count, and none while
    the open list brings them."""
    import io, json
    asked, answer = [], {}
    def opener(path, **kw):
        if "limit=1&" not in path:
            raise OSError
        asked.append(path)
        return io.BytesIO(json.dumps({"total": 2 if "true" in path else 7, **answer}).encode())
    class Later:
        idle_add = staticmethod(lambda fn, *a: fn(*a))
    st, got = station.Station(ui=False), []
    st.h = {**st.h, "verso_open": opener, "verso": lambda path, **kw: None}
    def applied(answer): got.append(answer); st.polling = False
    st.GLib, st.apply = Later, applied
    def tick(): del asked[:]; n = len(got); st.poll(); wait(lambda: len(got) > n); return got[-1].get("counts")
    assert tick() == {"visible": 7, "hidden": 2} and len(asked) == 2, asked
    answer["counts"] = {"visible": 5, "hidden": 1}
    assert tick() == answer["counts"] and len(asked) == 1, asked
    st.selected, st.data = "gallery", {"files": {"counts": answer["counts"]}}
    assert tick() is None and not asked, asked


def copies():
    """The folder of copies: a day old goes, then the oldest over the limit; the one asked for and one
    still being written stay, a stray file is left alone, and a deleted file takes its copy along."""
    import viewer
    real, limit = viewer.folder, viewer.COPIES
    with tempfile.TemporaryDirectory() as root:
        viewer.folder, viewer.COPIES = lambda: os.path.join(root, "open"), 250
        def put(aid, hours, name="f"):
            os.makedirs(viewer.home_of(aid))
            with open(os.path.join(viewer.home_of(aid), name), "wb") as f:
                f.write(b"x" * 100)
            os.utime(viewer.home_of(aid), (time.time() - hours * 3600,) * 2)
        def left(): return sorted(os.listdir(viewer.folder()))
        try:
            viewer.clean()                                  # no folder yet: nothing to do
            for aid, hours in (("a", 1), ("b", 2), ("c", 3), ("old", 25)):
                put(aid, hours)
            put("part", 4, ".7.part"); put("dead", 30, ".7.part")
            open(os.path.join(viewer.folder(), "stray"), "w").close()
            viewer.clean()
            assert left() == ["a", "b", "part", "stray"], left()
            viewer.clean(viewer.home_of("b"), 200)          # room for the next one, but not at b's cost
            assert left() == ["b", "part", "stray"], left()
            viewer.forget(["../../b", "nothing", ".."])
            assert left() == ["part", "stray"] and os.path.isdir(root), left()
        finally:
            viewer.folder, viewer.COPIES = real, limit


def thumbs():
    """The small pictures: read whole once and then from the disk, a turned page's are not read at all,
    a broken one is not asked for twice but a broken connection is, and a deleted file leaves none."""
    import gi, io
    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf
    _, png = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 640, 320).save_to_bufferv("png", [], [])
    asked, blob, gate = [], {}, threading.Event()
    def opener(path, **kw):
        aid = path.split("/")[2]
        asked.append(aid)
        if aid.startswith("slow"):
            gate.wait(5)
        if aid == "down":
            raise OSError
        src = io.BytesIO(blob.get(aid, png))
        src.length = 7 if aid == "cut" else 0
        return src
    class Now:
        idle_add = staticmethod(lambda fn, *a: fn(*a))
    def window():
        st = station.Station(ui=False)
        st.GLib, st.h = Now, {**st.h, "verso_open": opener}
        return st, gallery.state(st)
    def art(aid): return {"artifact_id": aid, "name": aid, "media_type": "image/png", "size": 9}
    def read(st, s, *aids):
        for aid in aids:
            gallery.fill(st, s, art(aid), lambda got: None)
        wait(lambda: not s["live"])
    try:
        st, s = window()
        blob["bad"] = b"not a picture"
        read(st, s, "one", "bad", "down", "cut", "../../up")
        assert s["cache"]["one"].get_width() == gallery.TILE and s["cache"]["bad"] == ""
        assert "down" not in s["cache"] and "cut" not in s["cache"], "a broken connection is tried again"
        names = sorted(os.listdir(THUMBS))
        assert names == ["one.9.210.png", "up.9.210.png"], names
        st, s = window()                                    # the next run of the window
        del asked[:]
        read(st, s, "one")
        assert not asked and s["cache"]["one"].get_width() == gallery.TILE
        for aid in ("slow1", "slow2", "slow3", "late1", "late2"):
            gallery.fill(st, s, art(aid), lambda got: None)
        gallery.leave(st)                                   # the page is turned: only what began goes on
        drawn = []
        gallery.fill(st, s, art("late2"), drawn.append)     # the new page shows this one too
        gate.set(); wait(lambda: not s["live"])
        assert drawn and "late1" not in asked and asked.count("late2") == 1, asked
        gallery.forget(st, ["one"])
        assert "one" not in s["cache"] and "one.9.210.png" not in os.listdir(THUMBS)
        old = os.path.join(THUMBS, "up.9.210.png")
        os.utime(old, (1, 1)); gallery.sweep()
        left = os.listdir(THUMBS)
        assert "up.9.210.png" not in left and "late2.9.210.png" in left, left
        limit, gallery.KEEP_BYTES = gallery.KEEP_BYTES, 0
        gallery.sweep(); gallery.KEEP_BYTES = limit
        assert not os.listdir(THUMBS)
    finally:
        gate.set()


def files_mock():
    """--ui: the Files page over the server's answer — a picture, a frame of a video and the head of
    a text on their tiles, nothing read for a file over the limit of the settings; the viewer opens
    each of them, and what the server names a file never leads out of the cache folder."""
    import gi, io, subprocess, tempfile
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import GdkPixbuf, Gtk
    import files, gallery, limits, viewer
    _, png = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 64, 32).save_to_bufferv("png", [], [])
    assert gallery.kind_of(png) == "png"
    with tempfile.NamedTemporaryFile(suffix=".mp4") as f:
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x160:d=0.5",
                        "-pix_fmt", "yuv420p", f.name], check=True)     # shorter than a second
        clip = f.read()
    text = b"first line\n" + b"x" * 5000
    blob = {"a1": png, "a2": png, "a3": text, "a4": clip, "a5": b"no video"}
    def art(aid, name, mime, size=None):
        return {"artifact_id": aid, "name": name, "media_type": mime, "size": size or len(blob[aid])}
    arts = [art("a1", "p.png", "image/png"), art("a2", "huge.png", "image/png", 65 * 2 ** 20),
            art("a3", "../../t.sh", "text/x-sh"), art("a4", "v.mp4", "video/mp4"),
            art("a5", "bad.mp4", "video/mp4")]
    asked = []
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application())
    st.h = dict(st.h)
    st.h["verso_open"] = lambda path, **kw: (asked.append(path.split("/")[2]), io.BytesIO(blob[path.split("/")[2]]))[1]
    st.apply({"up": True, "status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
              "station": {}, "devices": {"devices": []},
              "files": {"files": arts, "total": 5, "total_size": 10, "hidden": False}})
    st.select("gallery")
    page = st.pages["gallery"]
    cache = gallery.state(st)["cache"]
    until(lambda: len(cache) == 4)
    assert sorted(asked) == ["a1", "a3", "a4", "a5"], asked     # the one over the limit is never read
    assert cache["a5"] == ""                                    # nor is a broken video, twice
    shapes = [p.get_paintable() for p in found(page, Gtk.Picture)]
    assert len(shapes) == 2, shapes
    assert all(abs(p.get_intrinsic_width() / p.get_intrinsic_height() - 2.0) < 0.1 for p in shapes)
    assert any(lab.get_text().startswith("first line\nxxx") for lab in found(page, Gtk.Label))
    shown = [i.get_icon_name() for i in found(page, Gtk.Image) if i.get_visible()]
    assert "image-x-generic-symbolic" in shown and "video-x-generic-symbolic" in shown, shown
    assert "text-x-generic-symbolic" not in shown and "media-playback-start-symbolic" in shown, shown
    st.render()
    assert len(asked) == 4                                      # a redraw reads nothing again
    st.set_limit("preview_image", 0)
    assert gallery.tile_form(st, arts[0]) is None and gallery.form_of(arts[0]) == "image"

    def wins(name):
        return [w for w in Gtk.Window.list_toplevels() if isinstance(w, Gtk.Window) and w.get_title() == name]
    def opened(a, kind, ready):
        files.open_file(st, a, False)
        until(lambda: wins(a["name"]) and any(ready(x) for x in found(wins(a["name"])[0], kind)))
        w = wins(a["name"])[0]
        [b for b in found(w, Gtk.Button) if b.get_label() == st.tr("Close")][0].emit("clicked")
        until(lambda: not wins(a["name"]))
    cached = os.environ.get("XDG_CACHE_HOME")
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["XDG_CACHE_HOME"] = tmp
        try:
            opened(arts[1], Gtk.Picture, lambda p: p.get_paintable() is not None)   # over the limit, by hand
            opened(arts[2], Gtk.TextView, lambda v: v.get_buffer().get_char_count() == len(text))
            opened(arts[3], Gtk.Video, lambda v: v.get_media_stream() is not None)
            path = viewer.copy(st, arts[2])
            assert path == os.path.join(viewer.folder(), "a3", "t.sh"), path
            assert open(path, "rb").read() == text and not os.access(path, os.X_OK)
            assert viewer.copy(st, arts[3], lambda: True).endswith("v.mp4")          # made when it was opened
            given, said, real = [], [], viewer.app_for
            class Program:
                def launch(self, files, _context): given.append(files[0].get_path())
            viewer.app_for = lambda _a: Program()
            viewer.launch(st, arts[2], said.append)
            until(lambda: given)
            viewer.app_for = real
            assert given == [path] and said[-1] == "", (given, said)     # the copy, under its own name
        finally:
            os.environ.pop("XDG_CACHE_HOME") if cached is None else os.environ.update(XDG_CACHE_HOME=cached)
    editor = viewer.app_for({"media_type": "text/plain", "size": 1})
    for mime in ("text/html", "text/x-sh", "application/x-sh"):
        got = viewer.app_for({"media_type": mime, "size": 1})
        assert (got and got.get_id()) == (editor and editor.get_id()), mime     # never a browser, never run
    assert viewer.app_for({"media_type": "application/x-executable", "size": 1}) is None


def limits_ui():
    """The numbers of the Settings page: what a file may hold, how a reading is marked, and that a
    change there reaches Monitoring."""
    import limits, tempfile
    from gi.repository import Gtk
    assert limits.clean({"gpu_temp_warn": 70, "cpu_temp_bad": "hot", "vram_warn": True, "nope": 1}) \
        == {**limits.DEFAULTS, "gpu_temp_warn": 70}
    assert limits.clean([1]) == limits.DEFAULTS
    with tempfile.TemporaryDirectory() as tmp:
        limits.save(tmp, {**limits.DEFAULTS, "vram_bad": 0})
        assert limits.load(tmp)["vram_bad"] == 0 and limits.load(tmp + "/no") == limits.DEFAULTS
    pair = limits.marks({"vram_warn": 50, "vram_bad": 0}, "vram", 16)
    assert pair == (8, None) and limits.marks({"vram_warn": 50}, "vram") == (None, None)
    assert [limits.level(v, (80, 90)) for v in (None, 79, 80, 90)] == [None, None, "warn", "bad"]
    assert limits.level(99, (None, None)) is None
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application())
    st.apply({"up": True, "status": {}, "runs": {"runs": []}, "tools": {"tools": []}, "station": {},
              "devices": {"devices": []}, "stats": {"gpu_temp": 70, "vram": 8 * 2 ** 30, "vram_total": 16 * 2 ** 30}})
    def marked():
        st.select("monitoring")
        return [lab.get_text() for lab in found(st.pages["monitoring"], Gtk.Label)
                if lab.has_css_class("station-warn") or lab.has_css_class("station-bad")]
    assert marked() == []
    st.select("settings"); st.set_section("Monitoring")
    spins = [s for s in found(st.pages["settings"], Gtk.SpinButton) if s.get_value() == st.limits["gpu_temp_warn"]]
    spins[0].set_value(65)
    assert st.limits["gpu_temp_warn"] == 65
    assert marked() and all("70" in t and t.startswith("\u26a0") for t in marked()), marked()


def files_paging():
    """--ui: 25 files are three pages — the pager jumps, less data clamps the page back, the
    deletion dialog says it is for good and its cancel sends nothing, and a big picture is decoded small."""
    import gi, io
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Adw, GdkPixbuf, Gtk
    import files
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application())
    st.h = dict(st.h)
    st.h["verso_open"] = lambda *a, **k: io.BytesIO(b"hello")
    arts = [{"artifact_id": f"a{i}", "name": f"f{i}.txt", "media_type": "text/plain", "size": 5}
            for i in range(25)]
    st.apply({"up": True, "status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
              "station": {}, "devices": {"devices": []},
              "files": {"files": arts, "total": 25, "total_size": 125, "hidden": False}})
    st.select("gallery")

    def labels():
        out = []
        walk(st.pages["gallery"], Gtk.Label, out)
        return [l.get_text() for l in out]

    def cards():
        return [b for b in found(st.pages["gallery"], Gtk.Button)
                if b.has_css_class("station-card")]

    assert "f0.txt" in labels() and len(cards()) == files.PER_PAGE
    nxt = [b for b in found(st.pager_slot["gallery"], Gtk.Button)
           if (b.get_tooltip_text() or "") == st.tr("Next page")]
    assert nxt, labels()
    nxt[0].emit("clicked")                    # the next page, without a read in between
    assert st.files.page["gallery"] == 1 and "f12.txt" in labels()
    assert len(cards()) == files.PER_PAGE
    st.apply({**st.data, "files": {"files": arts[:2], "total": 2, "total_size": 10,
                                   "hidden": False}})
    assert st.files.page["gallery"] == 0 and "f0.txt" in labels()  # less data: clamped

    sent, gone = [], []
    st.admin_call = lambda path, method, body=None, ok="", done="", undo=None: sent.append((path, method))
    st.delete_many = lambda kind, ids, permanent, undoable=False, view=None: gone.append((kind, tuple(ids), permanent))
    st.files.delete(arts[0])                       # the one dialog of the station
    assert st.dialog is not None, "the delete asks first"
    assert "f0.txt" in st.dialog.get_heading(), st.dialog.get_heading()   # plainly asked for, by name
    # a file goes for good: red, no box, Enter and Escape are the no, and the way to keep it is named
    assert st.dialog.get_response_appearance("yes") == Adw.ResponseAppearance.DESTRUCTIVE
    assert st.dialog.get_extra_child() is None and st.dialog.get_default_response() == "cancel"
    assert st.dialog.get_close_response() == "cancel"
    assert st.tr("To only clear them from the list, use Hide.") in st.dialog.get_body()
    st.dialog.emit("response", "yes")
    assert st.dialog is None and sent == []
    assert gone == [("gallery", ("a0",), True)], gone
    st.files.delete(arts[0])                                 # and a no sends nothing at all
    assert st.dialog is not None
    st.dialog.emit("response", "cancel")
    assert st.dialog is None and len(gone) == 1 and sent == [], (gone, sent)
    st.tasks.delete({"run_id": "r1", "artifacts": arts[:2]})  # a task: its files only when asked
    box = st.dialog.get_extra_child()
    assert isinstance(box, Gtk.CheckButton) and not box.get_active()   # unchecked to start with
    look = st.dialog.get_response_appearance
    assert look("yes") == Adw.ResponseAppearance.SUGGESTED
    box.set_active(True); assert look("yes") == Adw.ResponseAppearance.DESTRUCTIVE
    box.set_active(False); assert look("yes") == Adw.ResponseAppearance.SUGGESTED
    st.dialog.emit("response", "yes")
    assert gone[1:] == [("tasks", ("r1",), False)], gone    # unchecked: the files stay
    st.files.restore(arts[1])                                # the way back from hiding
    assert sent == [(f"/admin/files/{arts[1]['artifact_id']}/restore", "POST")], sent

    _, big = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 640, 320).save_to_bufferv("png", [], [])
    pix = files.gallery.decode(big, "png", files.gallery.TILE)
    assert max(pix.get_width(), pix.get_height()) == files.gallery.TILE   # clamped, not 640 wide
    # its own read failed while the page was open: that is said
    st.apply({**st.data, "files": None})
    st.select("gallery")
    assert st.tr("Verso Station is not answering") in labels() and not cards(), labels()


def files_controls():
    """--ui: the controls themselves are pressed, not the methods behind them — the menu of a file and
    of a task opens, a typed word is searched for and paged through, a new filter starts from the
    first page, Restore restores, the undo of a batch brings all of it back, and the keys of the
    selection leave a text field alone."""
    import gi, io
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    class Answer(io.BytesIO):
        status = 204
    sent = []
    st = Mock(application())
    st.h = dict(st.h)
    def opener(path, method="GET", **kw):
        sent.append((method, path))
        if path.endswith("h1/restore"):
            raise OSError("no answer")
        return Answer(b"")
    st.h["verso_open"] = opener
    def files_of(hidden, name="a", total=40):
        arts = [{"artifact_id": f"{name}{i}", "name": f"{name}{i}.zip", "media_type": "application/zip",
                 "size": 5, "run_id": "r1"} for i in range(total)]
        return {"files": arts, "total": total, "total_size": 5 * total, "hidden": hidden}
    st.apply({"up": True, "status": {}, "stats": {}, "runs": {"runs": [R("r4", "succeeded")]},
              "tools": {"tools": []}, "station": {}, "devices": {"devices": []}, "files": files_of(False)})
    st.win.present()

    def menu(view):
        """The items of the first menu of the page, opened by its own button."""
        button = found(st.pages[view], Gtk.MenuButton)[0]
        inner = found(button, Gtk.ToggleButton)[0]
        assert inner.get_sensitive(), "a menu nobody can open"
        inner.emit("clicked"); settle(st)
        pop = button.get_popover()
        assert pop is not None and pop.get_visible(), view
        out = [found(b, Gtk.Label)[0].get_text() for b in found(pop, Gtk.Button)]
        button.popdown(); settle(st)
        return out

    st.select("tasks"); settle(st)
    assert st.tr("Delete task\u2026") in menu("tasks")
    st.select("gallery"); settle(st)
    for layout in ("grid", "list"):
        st.files.lay_out(layout); settle(st)
        items = menu("gallery")
        assert st.tr("Download") in items and st.tr("Hide") in items, (layout, items)
    st.files.lay_out("grid")

    entry = st.search["gallery"]
    st.files_find()                              # Ctrl+F
    assert st.win.get_focus().is_ancestor(entry)
    st.files.go(1)
    entry.set_text("a"); until(lambda: st.files.q == "a")
    assert st.files.page["gallery"] == 0
    settle(st)
    assert st.search["gallery"] is entry and entry.get_root() is st.win
    assert st.win.get_focus().is_ancestor(entry), "the redraw took the focus away"
    st.files.go(1); settle(st, 60)               # longer than the debounce
    assert st.files.page["gallery"] == 1, "the results cannot be paged through"
    st.files.ask(type="archive"); assert st.files.page["gallery"] == 0
    st.files.go(1); st.files.ask(sort="name"); assert st.files.page["gallery"] == 0
    st.files.ask(q="", type="all"); settle(st)
    assert entry.get_text() == ""                # cleared from elsewhere

    keys = st.marks.actions[2]
    assert not keys.get_enabled()                # no selection mode: the keys belong to the window
    st.marks.switch("gallery"); st.win.set_focus(None)
    assert keys.get_enabled()
    entry.grab_focus()
    assert not keys.get_enabled(), "Delete in the search field would delete files"
    st.marks.add_all(); sent.clear()            # Hide in the bar: at once, and all of it can come back
    toasts, show = [], st.toasts.add_toast
    st.toasts.add_toast = toasts.append
    ids = sorted(st.marks.marked["gallery"])
    st.marks.hide.emit("clicked")
    assert st.dialog is None, "hiding loses nothing: it does not ask"
    until(lambda: st.busy is None)
    assert sent == [("DELETE", f"/admin/gallery/{i}") for i in ids] and not st.marks.marked["gallery"], sent
    sent.clear(); toasts[0].emit("button-clicked"); until(lambda: st.busy is None)
    assert sent == [("POST", f"/admin/files/{i}/restore") for i in ids], sent
    st.toasts.add_toast = show
    st.marks.unpick()

    st.select("hidden"); st.apply({**st.data, "files": files_of(True, "h", 3)}); settle(st)
    items = menu("hidden")
    assert st.tr("Restore") in items and st.tr("Hide") not in items, items
    st.marks.switch("hidden"); st.marks.add_all(); sent.clear()
    assert not st.marks.hide.get_visible()
    st.marks.act_button.emit("clicked")
    assert st.dialog is None, "Restore must not ask about deleting"
    until(lambda: st.busy is None)
    assert sent == [("POST", f"/admin/files/h{i}/restore") for i in range(3)], sent
    assert st.marks.marked["hidden"] == {"h1"}         # what failed stays marked
    toasts = []
    show, st.toasts.add_toast = st.toasts.add_toast, toasts.append
    st.toast("File is out of the list", "Undo", lambda: sent.append("undo"))
    toasts[0].emit("button-clicked")
    assert toasts[0].get_button_label() == st.tr("Undo") and sent[-1] == "undo"
    st.toasts.add_toast = show
    sent.clear()
    st.restore_many(["x1", "x2", "x3"])          # the undo of a batch
    until(lambda: st.busy is None)
    assert len(sent) == 3, sent
    st.marks.delete_marked()                   # the Delete key still means the disk, and asks
    assert st.dialog is not None
    st.dialog.emit("response", "cancel")
    st.win.close()


def viewer_ui():
    """--ui: an opened picture has every pixel of the file, the arrows go through the list and past the
    edge of its page with the same query, an archive on the way is named, a slow answer for a file left
    behind is dropped, and Escape closes the window."""
    import gi, io, json, threading, urllib.parse
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Gdk, GdkPixbuf, Gtk
    import files, gallery
    def png(w, h):
        return GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, w, h).save_to_bufferv("png", [], [])[1]
    big, small = png(3000, 2000), png(40, 20)
    every = [{"artifact_id": f"a{i}", "name": f"f{i}.png", "media_type": "image/png", "size": 9} for i in range(14)]
    every[1].update(name="f1.zip", media_type="application/zip")
    asked, slow = [], threading.Event()
    def opener(path, method="GET", **kw):
        if path.startswith("/admin/files"):
            asked.append(dict(urllib.parse.parse_qsl(path.partition("?")[2])))
            return io.BytesIO(json.dumps({"files": every}).encode())
        if path.split("/")[2] == "a2":
            slow.wait(5)
        return io.BytesIO(big if path.split("/")[2] == "a0" else small)
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application())
    st.h = dict(st.h); st.h["verso_open"] = opener
    st.files.q = "f"
    st.set_limit("preview_image", 0)                         # no tile reads of its own
    st.apply({"up": True, "status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
              "station": {}, "devices": {"devices": []},
              "files": {"files": every[:12], "total": 14, "total_size": 9, "hidden": False}})
    st.win.present(); st.select("gallery"); settle(st)
    files.open_file(st, every[0], False)
    win = next(w for w in Gtk.Window.list_toplevels() if w.get_title() == "f0.png")
    keys = next(c for c in win.observe_controllers() if isinstance(c, Gtk.EventControllerKey))
    press = lambda k: keys.emit("key-pressed", k, 0, Gdk.ModifierType(0))
    shape = lambda: next(((p.get_paintable().get_intrinsic_width(), p.get_paintable().get_intrinsic_height())
                          for p in found(win, Gtk.Picture) if p.get_paintable()), None)
    until(lambda: shape() == (3000, 2000))                  # not cut down to a preview
    settle(st)
    texts = lambda: [l.get_text() for l in found(win, Gtk.Label)]
    assert "3000 \u00d7 2000" in texts() and st.tr("{n} of {total}", n=1, total=14) in texts(), texts()
    assert "100 %" not in texts()                            # fitted to the window
    press(Gdk.KEY_1); settle(st)
    pic = found(win, Gtk.Picture)[0]
    assert "100 %" in texts() and pic.get_width() == 3000 // pic.get_scale_factor(), pic.get_width()
    bar = pic.get_ancestor(Gtk.ScrolledWindow).get_hadjustment()
    assert abs(bar.get_value() + bar.get_page_size() / 2 - bar.get_upper() / 2) < 3, "the middle stays"
    press(Gdk.KEY_0); settle(st); assert "100 %" not in texts()
    press(Gdk.KEY_Left); assert win.get_title() == "f0.png"  # the first one has nothing before it
    press(Gdk.KEY_Right)
    assert win.get_title() == "f1.zip" and st.tr("This file cannot be shown here.") in texts()
    press(Gdk.KEY_Right); assert win.get_title() == "f2.png" # its bytes are held back
    press(Gdk.KEY_Right); until(lambda: shape() == (40, 20))
    slow.set(); settle(st)
    assert win.get_title() == "f3.png" and "40 \u00d7 20" in texts() and len(found(win, Gtk.Picture)) == 1
    for _ in range(9): press(Gdk.KEY_Right)
    until(lambda: win.get_title() == "f12.png")              # past the edge of the page of twelve
    assert len(asked) == 1 and (asked[0]["q"], asked[0]["hidden"], asked[0]["offset"]) == ("f", "false", "0"), asked
    press(Gdk.KEY_Right); assert win.get_title() == "f13.png" and len(asked) == 1
    press(Gdk.KEY_Right); assert win.get_title() == "f13.png"
    press(Gdk.KEY_Escape); until(lambda: win not in Gtk.Window.list_toplevels())
    # over the budget of memory a picture is scaled, and its own size is still told
    keep, gallery.PIXELS = gallery.PIXELS, 60_000
    try:
        pix, own = gallery.picture(st, every[0])
        assert own == (3000, 2000) and pix.get_width() * pix.get_height() <= 61_000, (own, pix.get_width())
    finally:
        gallery.PIXELS = keep
    st.win.close()


def quick_pick():
    """--ui: a mark opens the selection mode and the last one closes it, a span and the whole list are
    one press each, another search lets the marks go, and none of it rebuilds the page."""
    import gi, io, json, urllib.parse
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Gtk
    import files
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    every = [{"artifact_id": f"a{i}", "name": f"f{i}.zip", "media_type": "application/zip", "size": 5,
              "run_id": "r9"} for i in range(250)]
    asked = []
    def opener(path, method="GET", **kw):
        assert method == "GET", path
        q = dict(urllib.parse.parse_qsl(path.partition("?")[2]))
        asked.append(q)
        at = int(q["offset"])
        return io.BytesIO(json.dumps({"files": every[at:at + int(q["limit"])]}).encode())
    st = Mock(application())
    st.h = dict(st.h); st.h["verso_open"] = opener
    st.apply({"up": True, "status": {}, "stats": {}, "tools": {"tools": []}, "station": {},
              "runs": {"runs": [R(f"r{i}", "succeeded") for i in range(20)]}, "devices": {"devices": []},
              "files": {"files": every[:12], "total": 250, "total_size": 1250, "hidden": False}})
    st.win.present(); st.select("gallery"); settle(st)
    st.render(); settle(st)                              # drawn for the width the window really got
    page, down, real = st.pages["gallery"], set(), files.held
    files.held = lambda _st, name: name in down
    cards = [b for b in found(page, Gtk.Button) if b.has_css_class("station-card")]
    checks = [b for b in found(page, Gtk.CheckButton) if b.has_css_class("station-check")]
    marked = lambda: sorted(int(i[1:]) for i in st.marks.marked["gallery"])
    try:
        checks[2].set_active(True)                       # the check under the pointer
        assert st.marks.on["gallery"] and marked() == [2] and st.marks.bar.get_visible()
        assert cards[2].has_css_class("picked") and page.has_css_class("picking")
        down.add("SHIFT_MASK"); cards[5].emit("clicked")
        assert marked() == [2, 3, 4, 5] and checks[4].get_active()
        cards[0].emit("clicked"); assert marked() == [0, 1, 2, 3, 4, 5]     # the same start, upwards
        cards[2].emit("clicked"); assert marked() == [3, 4, 5], "a span is let go like it is taken"
        checks[4].set_active(False); assert marked() == [5]                 # by its check too
        cards[0].emit("clicked"); assert marked() == [0, 1, 2, 3, 4, 5]
        down.clear(); down.add("CONTROL_MASK"); cards[3].emit("clicked")
        assert marked() == [0, 1, 2, 4, 5] and not cards[3].has_css_class("picked")
        down.clear()
        for i in marked(): cards[i].emit("clicked")
        assert not st.marks.on["gallery"] and not st.marks.bar.get_visible(), "the last mark closes the mode"
        down.add("CONTROL_MASK"); cards[7].emit("clicked"); down.clear()
        assert marked() == [7]
        assert st.marks.texts[st.marks.all] == st.tr("Select page")
        st.marks.all.emit("clicked")
        assert marked() == list(range(12)) and not asked
        assert st.marks.texts[st.marks.all] == st.tr("Select all \u00b7 {n}", n=250)
        st.marks.all.emit("clicked"); until(lambda: len(st.marks.marked["gallery"]) == 250)
        assert [q["offset"] for q in asked] == ["0", "200"] and st.marks.texts[st.marks.all] == st.tr("Clear")
        st.marks.all.emit("clicked"); assert marked() == [] and not checks[0].get_active()
        assert cards[0].get_root() is st.win, "marking rebuilt the page"
        # a frame drawn with the mouse: from the gap before the first file over the row, back, and Ctrl
        scroll = page.get_ancestor(Gtk.ScrolledWindow)
        drag = next(c for c in scroll.observe_controllers() if isinstance(c, Gtk.GestureDrag)
                    and c.get_propagation_phase() == Gtk.PropagationPhase.CAPTURE and c.get_button() == 1)
        boxes = [c.compute_bounds(scroll)[1] for c in cards]
        x, y = boxes[0].get_x() - 5, boxes[0].get_y() - 5
        mid = lambda i: (boxes[i].get_x() + boxes[i].get_width() / 2 - x, boxes[i].get_y() + 40 - y)
        drag.emit("drag-begin", x, y); drag.emit("drag-update", 3, 3)
        assert marked() == [] and not st.band.get_visible(), "a click is no frame"
        drag.emit("drag-update", *mid(2)); assert marked() == [0, 1, 2] and st.band.get_visible()
        drag.emit("drag-update", *mid(1)); assert marked() == [0, 1], "what it leaves is let go"
        drag.emit("drag-end", *mid(1)); assert marked() == [0, 1] and not st.band.get_visible()
        down.add("CONTROL_MASK"); drag.emit("drag-begin", x, y); drag.emit("drag-update", *mid(2)); down.clear()
        assert marked() == [2]
        st.marks.unpick(); assert marked() == [0, 1] and st.marks.on["gallery"], "Escape takes the frame back"
        drag.emit("drag-end", *mid(2)); assert marked() == [0, 1]
        # a second frame takes the place of the marks, those out of sight too; Shift adds to them
        st.marks.marked["gallery"].add("a99")
        far = lambda i: (boxes[i].get_x() + boxes[i].get_width() / 2, boxes[i].get_y() + 40)
        drag.emit("drag-begin", *far(1)); drag.emit("drag-update", 20, 0)
        assert marked() == [1] and not cards[0].has_css_class("picked") and checks[1].get_active()
        drag.emit("drag-end", 20, 0); assert marked() == [1] and st.marks.anchor["gallery"] == "a1"
        down.add("SHIFT_MASK"); drag.emit("drag-begin", *far(3)); drag.emit("drag-update", 20, 0); down.clear()
        drag.emit("drag-end", 20, 0); assert marked() == [1, 3]
        # a click on the empty place lets the marks go, not one on a file, with a key held or taken away
        click = lambda at, sig=("drag-end", 0, 0): (drag.emit("drag-begin", *at), drag.emit(*sig))
        click(far(1)); assert marked() == [1, 3], "a file answers its own click"
        for key in ("SHIFT_MASK", "CONTROL_MASK"):
            down.add(key); click((x, y)); down.clear(); assert marked() == [1, 3]
        click((x, y), ("cancel", None)); assert marked() == [1, 3]
        click((x, 5)); assert marked() == [1, 3], "the toolbar"
        click((x, y)); assert marked() == [] and not st.marks.on["gallery"]
        assert not cards[1].has_css_class("picked") and not checks[3].get_active()
        for i in (1, 3): checks[i].set_active(True)
        # over no file at all: the bar stays until the frame ends, and Escape brings the marks back
        gap = lambda: (drag.emit("drag-begin", x, y), drag.emit("drag-update", 0, 30))
        gap(); assert marked() == [] and st.marks.bar.get_visible()
        st.marks.unpick(); assert marked() == [1, 3] and st.marks.on["gallery"]
        gap(); drag.emit("drag-end", 0, 30); assert marked() == [] and not st.marks.on["gallery"]
        drag.emit("drag-begin", x, y); drag.emit("drag-update", *mid(1)); drag.emit("drag-end", *mid(1))
        drag.emit("drag-begin", x, 5); drag.emit("drag-update", *mid(2)); assert marked() == [0, 1], "the toolbar"
        drag.emit("drag-end", 0, 0)
        st.files.ask(type="archive")
        assert marked() == [] and not st.marks.on["gallery"], "marks out of sight"
        st.marks.unpick(); st.marks.switch("gallery")      # asked for by its button: it stays without marks
        first = [b for b in found(page, Gtk.CheckButton) if b.has_css_class("station-check")][0]
        first.set_active(True); first.set_active(False)
        assert st.marks.on["gallery"]
        st.marks.unpick()
    finally:
        files.held = real
    st.tasks.show("r9"); settle(st)                        # the task of a file, found among the others
    row = next(w for w in found(st.pages["tasks"], Gtk.Box) if w.has_css_class("station-found"))
    until(lambda: 0 <= row.compute_bounds(st.pages["tasks"].get_parent())[1].get_y() < 300, 2)
    st.win.close()


def paint(st, d, name):
    """The window as a PNG in `d`, at the size it really has."""
    from gi.repository import Gtk
    w, h = st.win.get_width(), st.win.get_height()
    paintable = Gtk.WidgetPaintable(widget=st.win)
    snap = Gtk.Snapshot()
    paintable.snapshot(snap, w, h)
    node = snap.to_node()
    assert node is not None, f"nothing was drawn for {name}"
    path = f"{d}/{name}.png"
    st.win.get_native().get_renderer().render_texture(node, None).save_to_png(path)
    print(path)


def grid_cells(page):
    """The widgets the tile grid really places — its direct children: the selection mode wraps a
    card in an overlay, and the overlay is what the geometry is told about."""
    import gi
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk
    grids = [b for b in found(page, Gtk.Box) if b.get_layout_manager() is not None]
    # the one manager that is the tile grid, by its own type name — the toolbar's is not it
    grid = next((g for g in grids
                 if getattr(type(g.get_layout_manager()), "__gtype_name__", "")
                 == "StationTileGrid"), None)
    out = []
    if grid is not None:
        c = grid.get_first_child()
        while c is not None:
            out.append(c)
            c = c.get_next_sibling()
    return out


def settle(st, rounds=30):
    """~0.3 s of the GTK loop, so the allocated geometry is the real one and not only a plan."""
    for _ in range(rounds):
        ctx = st.GLib.MainContext.default()
        while ctx.pending(): ctx.iteration(False)
        time.sleep(0.01)


def found(page, want):
    """Every widget of one kind under `page`, whatever the containers call their child."""
    out = []
    walk(page, want, out)
    return out


def monitoring_math():
    """The pure half of Monitoring: journals, holes, the mean over time, thinning, the axes."""
    import monitoring as m
    got = m.trend([{"at": "2024-05-17T09:01:00Z", "cpu": 2}, {"at": "2024-05-17T09:00:00Z", "cpu": 1},
                   {"at": "nonsense"}],
                  [{"at": "2024-05-17T09:00:30Z", "outcome": "ok", "target": "e"},
                   {"at": "2024-05-17T09:00:40Z", "outcome": "refused", "target": "e"}])
    assert [r["cpu"] for _, r in got["rows"]] == [1, 2] and len(got["events"]) == 1
    assert m.merged([(1, "j"), (5, "j"), (9, "j")], [(8, "l"), (10, "l")], 2) == [
        (5, "j"), (8, "l"), (10, "l")]                      # no moment is counted twice
    assert m.gap_of([]) == 180 and m.gap_of([(0, 0), (300, 0), (600, 0)]) == 900
    # a dense minute does not outweigh a sparse one, and a hole weighs nothing
    dense = [(0, 0), (60, 0)] + [(60 + i, 100) for i in range(1, 61)]
    assert 49 < m.average(dense, 180) < 52, m.average(dense, 180)
    assert m.average([(0, 10), (60, 10), (9000, 90)], 180) == 10 and m.average([], 180) is None
    assert [len(s) for s in m.segments([(0, 1), (60, 1), (900, 1)], 180)] == [2, 1]
    many = [(i, 0) for i in range(10000)]
    many[5003] = (5003, 99)
    slim = m.thin(many, 300)
    assert len(slim) <= 602 and (5003, 99) in slim and slim == sorted(slim)
    assert m.value_at([(0, 1), (60, 2)], 50, 180) == 2 and m.value_at([(0, 1)], 500, 180) is None
    assert m.value_at([], 0, 180) is None
    assert m.scale("watt", [305]) == (0, 400, 100) and m.scale("gb", [15.9]) == (0, 20, 5)
    assert m.scale("gb", [])[1] > 0 and m.scale("temp", [110])[1] == 120
    marks = m.hours(1000000, 1003600, 400)
    assert marks == [t for t in marks if t % 60 == 0] and 3 <= len(marks) <= 7, marks


def monitoring_ui():
    """--ui: the journal is on the charts at once, the spans switch in place, and pointing at one
    chart puts every legend on that moment and names the change under the pointer."""
    from gi.repository import Gtk
    import monitoring
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    now = time.time()
    rows = [(now - 60 * i, {"cpu": 10, "gpu_busy": 80 if i > 30 else 20, "vram": 2 ** 33,
                            "watts": 100, "gpu_temp": 50}) for i in range(300, 0, -1)]
    st.apply({"status": {}, "devices": {"devices": []}, "runs": {"runs": []}, "tools": {"tools": []},
              "stats": {"cpu": 10, "gpu_busy": 20}, "station": {"engines": [
                  {"engine_id": "e1", "title": "Engine One", "state": "running"}]},
              "trend": {"rows": rows, "events": [(now - 1800, {"kind": "start", "target": "e1"})]}})
    st.win.set_default_size(1400, 900)
    st.win.present()
    st.select("monitoring")
    settle(st)
    page = st.pages["monitoring"]
    first = page.get_first_child()
    texts = lambda: [l.get_text() for l in found(page, Gtk.Label)]
    plots = found(page, monitoring.plot_class()[0])
    assert len(plots) == 4 and len(plots[0].lines[0][0]) >= 59, len(plots)
    assert "80 %" in texts(), texts()                       # the peak of the hour
    st.journals.set_span("15 minutes")
    assert page.get_first_child() is first and st.journals.span == "15 minutes"
    assert "80 %" not in texts(), texts()                   # it was load of half an hour ago
    st.journals.set_span("1 hour")
    motion = [c for c in plots[2].observe_controllers() if isinstance(c, Gtk.EventControllerMotion)][0]
    motion.emit("motion", plots[2].x(now - 1800), 40.0)
    assert any(st.tr("{name}: started", name="Engine One") in t for t in texts()), texts()
    assert st.tr("Now") not in texts() and all(
        c.at is not None for c in found(page, monitoring.plot_class()[1]))
    motion.emit("leave")
    assert texts().count(st.tr("Now")) == 4


def actions_ui():
    """--ui: Actions has a page of its own right below Engines — one row per action, its title and
    its detail — and nothing is sent before the question is answered yes."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Adw, Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    views = [v[0] for v in station.VIEWS]
    assert len(views) == 12 and views.index("tools") == views.index("engines") + 1 == views.index("actions") - 1, views
    assert views.index("hidden") == views.index("gallery") + 1
    assert views.index("storage") == views.index("hidden") + 1
    acts = [{"action_id": "off", "title": "Off", "detail": "d1", "confirm": "Really?", "danger": True},
            {"action_id": "m1", "title": "M1", "group": "mode", "active": True},
            {"action_id": "a2", "title": "A2", "confirm": None},
            {"action_id": "m2", "title": "M2", "group": "mode", "confirm": "Windows close"}]
    log = {"switches": [
        {"id": "s3", "at": "2024-05-17T09:07:00Z", "kind": "action", "target": "a2", "outcome": "refused"},
        {"id": "s2", "at": "2024-05-17T09:06:00Z", "kind": "start", "target": "e1", "outcome": "ok"},
        {"id": "s1", "at": "2024-05-17T09:05:00Z", "kind": "action", "target": "m2", "outcome": "failed",
         "detail": "no way", "duration_ms": 4000}]}
    data = {"status": {}, "devices": {"devices": []}, "runs": {"runs": []}, "tools": {"tools": []},
            "stats": {}, "actions_log": log, "station": {"engines": [], "actions": acts, "busy": None,
                                    "groups": [{"group_id": "mode", "title": "Mode"}]}}
    st.apply(data)
    st.select("engines")     # that page is built, so its labels can really be looked at
    titles = [l.get_text() for l in found(st.pages["engines"], Gtk.Label)]
    assert titles and st.tr("Actions") not in titles                 # no longer on the Engines page
    st.select("actions")
    def buttons():
        return {b.get_tooltip_text(): b for b in found(st.pages["actions"], Gtk.Button)}
    def texts():
        return [l.get_text() for l in found(st.pages["actions"], Gtk.Label)]
    assert list(buttons()) == ["M2", "A2", "Off"], list(buttons())   # the dangerous one is last, the current one is no button
    assert {"Mode", "M1", "d1", "Windows close"} <= set(texts()), texts()
    assert buttons()["Off"].has_css_class("destructive-action")
    marked = [r.get_title() for r in found(st.pages["actions"], Adw.ActionRow)
              if any(i.get_icon_name() == "object-select-symbolic" for i in found(r, Gtk.Image))]
    assert marked == ["M1"], marked
    assert st.tr("Recent actions") in texts() and st.tr("failed") in texts()
    assert st.tr("refused") not in texts()                           # a refusal ran nothing
    asked, sent, toasts = [], [], []
    answers = []
    st.h = dict(st.h)
    st.h["verso_post"] = lambda path, body=None: (sent.append((path, body)), answers.pop(0))[1]
    st.toast = lambda text, *a: toasts.append(text)
    st.confirm = lambda body, yes, danger=False, **kw: asked.append((body, danger, kw.get("agree"), yes))
    buttons()["Off"].emit("clicked")
    assert [a[:3] for a in asked] == [("Really?", True, "Off")] and sent == []   # nothing before a yes
    # the one without a question runs at once: its button spins, every other one waits
    answers.append((200, {**data["station"], "actions": acts[:1]}))
    buttons()["A2"].emit("clicked")
    assert st.acting == "a2" and found(buttons()["A2"], Adw.Spinner)
    assert not any(b.get_sensitive() for b in buttons().values())
    until(lambda: st.acting is None)
    assert sent == [("/station/actions/a2", {})] and len(toasts) == 1 and "A2" in toasts[0]
    assert list(buttons()) == ["Off"]                                # the station of the answer
    # an older server says nothing of questions: its refusal brings one, and the yes is sent then
    st.apply({**data, "station": {**data["station"], "actions": [{"action_id": "old", "title": "Old"}]}})
    answers += [(409, {"code": "confirmation_required", "detail": "Sure?"}), (502, {"detail": "broke"})]
    buttons()["Old"].emit("clicked")
    until(lambda: len(asked) == 2)
    assert asked[1][0] == "Sure?" and st.acting is None and buttons()["Old"].get_sensitive()
    asked[1][3]()
    until(lambda: st.acting is None and st.busy is None)
    assert sent[-1] == ("/station/actions/old", {"confirm": True}) and len(toasts) == 1
    assert "broke" in st.note_label.get_text(), st.note_label.get_text()
    st.apply({**data, "station": {**data["station"], "busy": "a queue runs"}})
    assert not any(b.get_sensitive() for b in buttons().values())
    assert any("a queue runs" in t for t in texts())
    st.apply({**data, "station": {"engines": [], "actions": []}})     # nothing to run
    st.select("actions")
    assert st.tr("Nothing here.") in [l.get_text()
                                      for l in found(st.pages["actions"], Gtk.Label)]
    st.apply({**data, "station": None})                              # and no answer at all
    st.select("actions")
    assert st.tr("The station cannot tell about its engines") in [
        l.get_text() for l in found(st.pages["actions"], Gtk.Label)]


def gallery_geometry():
    """--ui: the tiles keep one geometry whatever the window — equal columns from the width alone,
    the height of the tallest tile for every tile of a page, names and types of mixed lengths on
    one ellipsised line each, and a sparse last page of the same tiles left aligned. The window is
    really resized while the page is open; no tile is read, the picture is in the cache already."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import GdkPixbuf, Gtk, Pango
    import gallery
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.h = dict(st.h)
    def never(*a, **k):
        raise AssertionError("no tile of this page may be read")
    st.h["verso_open"] = never
    _, png = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 64, 32).save_to_bufferv("png",
                                                                                             [], [])
    long = "n" * 90 + ".png"
    arts = [{"artifact_id": "p0", "name": long, "media_type": "image/png", "size": len(png)},
            {"artifact_id": "p1", "name": "odd", "media_type": "application/x-unknown",
             "size": None}]
    arts += [{"artifact_id": f"t{i}", "name": f"long name number {i}.txt",
              "media_type": "text/plain", "size": 1234567} for i in range(11)]
    st.apply({"up": True, "status": {}, "stats": {},
              "runs": {"runs": [R("r9", "succeeded", artifacts=arts)]},
              "tools": {"tools": []}, "station": {}, "devices": {"devices": []},
              "files": {"files": arts, "total": len(arts),
                        "total_size": sum(a["size"] or 0 for a in arts), "hidden": False}})
    gallery.remember(gallery.state(st), "p0", gallery.decode(png, "png", gallery.TILE))
    st.win.set_default_size(640, 600)
    st.win.present()
    settle(st)
    st.select("gallery")
    settle(st)
    # every navigation label of the sidebar fits, whole and not ellipsised, at the narrowest size
    for name, lab in st.side_labels.items():
        assert lab.get_ellipsize() == Pango.EllipsizeMode.NONE, (name, lab.get_ellipsize())
        lay = lab.get_layout()
        assert lay is not None, name
        need = lay.get_pixel_size()[0]
        assert need <= lab.get_allocated_width(), (name, need, lab.get_allocated_width())

    def tiles():
        return grid_cells(st.pages["gallery"])

    seen, width, high = [], 0, 0
    for w in (640, 900, 1400):
        st.win.set_default_size(w, 600)      # a real resize, with the page open
        until(lambda w=w: width_ok(st, w))
        settle(st)
        st.render()          # the page is drawn again with the width it really has
        settle(st)
        page = st.pages["gallery"]
        assert page.get_allocated_width() <= w, (w, page.get_allocated_width())
        cols = gallery.columns(page.get_allocated_width())
        seen.append(cols)
        assert 2 <= cols <= 6, cols
        kids = tiles()
        assert len(kids) == 12, (w, len(kids))   # a full page is 12, whatever cols
        widths = {k.get_allocated_width() for k in kids}
        assert len(widths) == 1, (w, widths)                   # one cell width for the whole row
        width = widths.pop()
        assert width > 100, width
        highs = {k.get_allocated_height() for k in kids}
        assert len(highs) == 1, (w, highs)                     # the tallest decides them all
        high = highs.pop()
        assert high > gallery.PREVIEW, high
    assert seen[0] < seen[-1], seen                            # the columns follow the width
    labs = found(st.pages["gallery"], Gtk.Label)
    texts = [l.get_text() for l in labs]
    assert long in texts and "long name number 0.txt" in texts
    for l in labs:
        if l.get_text() in (long, "long name number 0.txt"):
            assert not l.get_wrap() and l.get_ellipsize() != Pango.EllipsizeMode.NONE
            assert l.get_ancestor(Gtk.Button).get_tooltip_text().startswith(l.get_text() + "\n")   # the whole of it
    assert not any(l.get_wrap() for l in labs if l.get_text().startswith("image/png"))
    # the sparse last page: drawn again, so the tiles are found anew — one tile, left aligned
    assert len(found(st.pages["gallery"], Gtk.Button)) >= 1, "13 files are two pages"
    st.files.go(1)
    settle(st)
    st.render()
    settle(st)
    kids = tiles()
    assert len(kids) == 1, len(kids)                      # nothing is drawn to fill the row
    assert kids[0].get_allocated_width() == width and kids[0].get_allocated_height() == high
    assert gallery.columns(2560) == 6 and gallery.columns(640) == 2   # a wide monitor is no guess


def pick_bar():
    """--ui: opening the bar of a selection moves nothing, and it never covers the page numbers —
    beside them in a wide window, above them in a narrow one."""
    from gi.repository import Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    arts = [{"artifact_id": f"a{i}", "name": f"f{i}.zip", "media_type": "application/zip", "size": 5}
            for i in range(40)]
    def box(w):
        ok, r = w.compute_bounds(st.win)
        assert ok
        return r.get_x(), r.get_y(), r.get_x() + r.get_width(), r.get_y() + r.get_height()
    def pager(): return [box(b) for b in found(st.pager_slot["gallery"], Gtk.Button)]
    for w in (640, 1700):
        st = Mock(application(), ui=True)   # a window of its own: a resize is the system's to delay
        st.win.set_default_size(w, 700)
        st.apply({"up": True, "status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
                  "station": {}, "devices": {"devices": []},
                  "files": {"files": arts, "total": 40, "total_size": 200, "hidden": False}})
        st.select("gallery")
        st.win.present()
        until(lambda st=st, w=w: st.win.get_width() >= w)
        st.files.resized_now(); settle(st)
        before = pager()
        st.marks.switch("gallery"); st.marks.add_all()
        until(lambda: st.marks.bar.get_height() > 0)
        settle(st)
        bar = box(st.marks.bar)
        assert before and pager() == before, (w, "the pager moved")
        assert all(b[2] <= bar[0] or b[3] <= bar[1] or b[1] >= bar[3] for b in before), (w, bar, before)
        beside = bar[3] > before[0][1]
        assert beside == (w == 1700), (w, bar)
        assert (st.pages["gallery"].get_margin_bottom() == 0) == beside
        if beside:                          # and not over the files either
            assert bar[1] >= box(st.pages["gallery"].get_ancestor(Gtk.ScrolledWindow))[3], (bar, box(st.pager_slot["gallery"]))
        if not beside:
            st.marks.unpick()
            assert st.pages["gallery"].get_margin_bottom() == 0
    # a click on a file shows at once, in the tiles and in the list: no read of the station between
    for layout, css in (("grid", "station-card"), ("list", "station-row")):
        st.files.lay_out(layout)
        one = next(b for b in found(st.pages["gallery"], Gtk.Button) if b.has_css_class(css))
        for want in (False, True):
            one.emit("clicked")
            assert one.has_css_class("picked") == want == ("a0" in st.marks.marked["gallery"]), (layout, want)
            if layout == "grid":
                assert one.get_next_sibling().get_active() == want
    # the titles of the list sort it, and a second press turns the order round
    for want in ("size_desc", "size_asc", "name"):
        heads = next(b for b in found(st.pages["gallery"], Gtk.Box) if b.has_css_class("station-heads"))
        title = st.tr("Name" if want == "name" else "Size")
        next(b for b in found(heads, Gtk.Button) if title in [l.get_text() for l in found(b, Gtk.Label)]).emit("clicked")
        assert st.files.sort == want


def devices_ui():
    """--ui: devices — a row says who, when and with what access; the rename dialog opens on the name
    the device has and sends the trimmed edit; removing it is asked for first."""
    from gi.repository import Adw, Gtk
    import devices
    now = time.time()
    ago = lambda s: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now - s))
    plain = lambda text, **kw: text.format(**kw)
    assert [devices.seen(plain, ago(s) if s is not None else None, now) for s in (None, 60, 600, 7300, 90000)] == \
        ["Never used", "Active now", "Active 10 min ago", "Active 2 h ago", "Active 1 d ago"]
    assert devices.level_of(["stats", "chat", "runs.all", "tools.run:*"]) == "usual"
    assert devices.level_of(devices.USE + devices.MANAGE) == "full" and devices.level_of([]) == "custom"
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    base = {"status": {}, "runs": {"runs": []}, "tools": {"tools": []}, "stats": {}, "station": {}}
    one_device = {"device_id": "d 1", "name": "  <Old> Name ", "permissions": list(devices.USE),
                  "last_used_at": ago(7300), "created_at": ago(9000)}
    st.apply({**base, "devices": {"devices": [one_device]}})
    st.select("devices")
    page = st.pages["devices"]
    row, = found(page, Adw.ActionRow)
    assert row.get_title() == "  <Old> Name " and not row.get_use_markup()
    assert st.tr("Active {n} h ago", n=2) in row.get_subtitle() and "ID" not in row.get_subtitle()
    assert row.get_subtitle().startswith(st.tr("Usual access"))
    sent = []
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    pop = found(row, Gtk.MenuButton)[0].get_popover()
    def press(text):
        next(b for b in found(pop, Gtk.Button) if b.get_label() == st.tr(text)).emit("clicked")
    press("Rename")
    assert st.dialog is not None                              # a dialog of its own is open
    entry = st.dialog.get_extra_child()
    assert entry.get_text() == "  <Old> Name "                # prefilled with the name it has
    entry.set_text("  Renamed  ")
    st.dialog.emit("response", "save")
    assert st.dialog is None
    assert sent == [("/admin/devices/d%201/name", "PATCH", {"name": "Renamed"})], sent
    asked = []
    st.confirm = lambda body, yes, danger=False, **kw: asked.append((body, danger, yes))
    press("Remove device")
    assert len(sent) == 1 and asked[0][1] and "<Old> Name" in asked[0][0]      # plainly asked for
    asked[0][2]()
    assert sent[-1] == ("/admin/devices/d%201", "DELETE", None)
    # who added a device is said in its row, and what goes with a device is said before it goes
    chain = [{**one_device, "device_id": "d1", "name": "Boss"},
             {**one_device, "device_id": "d2", "name": "<Aide>", "added_by": "d1"},
             {**one_device, "device_id": "d3", "name": "Third", "added_by": "d2"},
             {**one_device, "device_id": "d4", "name": "Orphan", "added_by": "gone"}]
    assert [d["name"] for d in devices.added_by(chain, chain[0])] == ["<Aide>", "Third"]
    assert devices.added_by(chain, chain[2]) == [] == devices.added_by([one_device], one_device)
    st.apply({**base, "devices": {"devices": chain}})
    says = [r.get_subtitle() for r in found(page, Adw.ActionRow)]
    by = lambda name: st.tr("added by {name}", name=name)
    assert by("Boss") in says[1] and by("<Aide>") in says[2] and by("") not in says[0] + says[3], says
    devices.revoke(st, chain[0])
    assert "<Aide>, Third" in asked[-1][0]
    devices.revoke(st, chain[2])
    assert st.tr("Devices it added are removed with it: {names}.", names="")[:20] not in asked[-1][0]
    st.apply({**base, "devices": {"devices": [one_device]}})
    row = found(page, Adw.ActionRow)[0]
    # another use of the device that reads the same does not draw the page again
    st.apply({**base, "devices": {"devices": [{**one_device, "last_used_at": ago(7290)}]}})
    assert found(page, Adw.ActionRow)[0] is row
    # two of one name are told apart, nobody at all is a way in, and a refusal is not a silence
    st.apply({**base, "devices": {"devices": [one_device, {**one_device, "device_id": "d2"}]}})
    assert all("ID" in r.get_subtitle() for r in found(page, Adw.ActionRow))
    st.apply({**base, "devices": {"devices": []}})
    assert found(page, Adw.StatusPage) and len([b for b in found(page, Gtk.Button)]) == 1
    st.apply({**base, "devices": None, "devices_error": "denied"})
    assert st.tr("Verso Station is not answering") not in [l.get_text() for l in found(page, Gtk.Label)]


def denials_ui():
    """--ui: the tools of a device in each of the three modes — everything, everything but the ones
    switched off, only the chosen ones. A switch that is off forbids that tool, a built-in of the
    station too, and a forbidden pattern is kept whatever else is changed."""
    from gi.repository import Adw, Gtk
    import devices
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.data["tools"] = {"tools": [{"tool_id": "a/one", "title": "One"}, {"tool_id": "a/two", "title": "Two"}]}
    sent = []
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))

    def opened(have):
        devices.permissions(st, {"device_id": "d9", "name": "Scoped", "permissions": have})
        top = st.dialog.get_child()
        return ({r.get_tooltip_text(): r for r in found(top, Adw.SwitchRow)}, found(top, Adw.ToggleGroup)[0],
                next(b for b in found(top, Gtk.Button) if b.get_label() == st.tr("Save")),
                next(c for c in found(top, Adw.ComboRow)))

    def saved(save):
        save.emit("clicked")
        until(lambda: st.dialog is None)
        return sorted(sent.pop()[2]["permissions"]) if sent else None

    tools = [*devices.USE, "tools.deny:other/*"]
    # no `tools.run:*` of its own: a list on its own, whatever is forbidden beside it
    by_id, levels, save, which = opened(["tools.run:a/one", "tools.deny:a/two", "chat"])
    assert which.get_selected() == devices.ONLY and not save.get_sensitive()
    by_id["station/my_runs"].set_active(False)
    got = saved(save)
    assert got == sorted(["tools.run:a/one", "chat", "tools.deny:a/two", "tools.deny:station/my_runs"]), got
    # a scoped grant beside every tool is covered by it, and no tool to forbid by itself
    by_id, levels, save, which = opened([*devices.USE, "tools.run:other/*"])
    assert which.get_selected() == devices.ALL
    which.set_selected(devices.EXCEPT)
    assert by_id["tools.run:other/*"].get_active() and not save.get_sensitive()
    by_id["tools.run:a/two"].set_active(False)
    got = saved(save)
    assert got == sorted([*devices.USE, "tools.deny:a/two"]), got
    # a list on its own: only the chosen ones, and the rest of them not marked
    by_id, levels, save, which = opened(["tools.run:a/one", "chat"])
    assert which.get_selected() == devices.ONLY and not by_id["tools.run:a/two"].get_active()
    by_id["tools.run:a/two"].set_active(True)
    got = saved(save)
    assert got == sorted(["tools.run:a/one", "tools.run:a/two", "chat"]), got
    # everything and nothing forbidden: All, and nothing there to switch yet
    by_id, levels, save, which = opened(list(devices.USE))
    group, asks = (by_id[g].get_ancestor(Adw.PreferencesGroup) for g in ("tools.run:a/one", "station/my_runs"))
    assert which.get_selected() == devices.ALL and not save.get_sensitive()
    assert not group.get_visible() and not asks.get_visible()
    which.set_selected(devices.EXCEPT)                  # every one on, so nothing is let go
    assert group.get_visible() and asks.get_visible()
    assert by_id["tools.run:a/one"].get_active() and by_id["station/my_runs"].get_active()
    assert not save.get_sensitive(), "as it is: the very same permissions"
    by_id["tools.run:a/two"].set_active(False)
    assert save.get_sensitive()
    got = saved(save)
    assert got == sorted([devices.ANY, "runs.all", "chat", "stats", "tools.deny:a/two"]), got
    # one of the tools of the station itself, forbidden by its switch
    by_id, levels, save, which = opened([*devices.USE, "tools.deny:station/my_runs"])
    assert which.get_selected() == devices.EXCEPT and not by_id["station/my_runs"].get_active()
    assert by_id["station/read_file"].get_active() and not save.get_sensitive()
    assert by_id["station/my_runs"].get_tooltip_text() == "station/my_runs"
    by_id["station/read_file"].set_active(False)
    got = saved(save)
    assert got == sorted([*devices.USE, "tools.deny:station/my_runs", "tools.deny:station/read_file"]), got
    # a denial of a tool of the station itself has that switch, and turning it on lets it go
    by_id, levels, save, which = opened([*devices.USE, "tools.deny:station/my_runs"])
    by_id["station/my_runs"].set_active(True)
    assert save.get_sensitive() and levels.get_active_name() == "usual"
    got = saved(save)
    assert got == sorted(devices.USE), got
    # a forbidden pattern has a switch of its own, on, and it stays through another change
    by_id, levels, save, which = opened(tools)
    kept = by_id["tools.deny:other/*"]
    assert which.get_selected() == devices.EXCEPT and kept.get_active()
    assert kept.get_title() == st.tr("Not allowed: {tool}", tool="other/*")
    by_id["tools.run:a/two"].set_active(False)
    got = saved(save)
    assert got == sorted([*tools, "tools.deny:a/two"]), got
    # a level gives every tool back and drops the denials with them
    by_id, levels, save, which = opened(tools)
    group = by_id["tools.run:a/one"].get_ancestor(Adw.PreferencesGroup)
    by_id["tools.run:a/two"].set_active(False)
    assert save.get_sensitive() and levels.get_active_name() == "custom"
    levels.set_active_name("usual")
    assert which.get_selected() == devices.ALL and not group.get_visible() and save.get_sensitive()
    got = saved(save)
    assert got == sorted(devices.USE) and sent == [], (got, sent)
    # the row of a device that forbids something says how much
    st.apply({"status": {}, "runs": {"runs": []}, "stats": {}, "station": {}, "tools": st.data["tools"],
              "devices": {"devices": [{"device_id": "d9", "name": "D9", "permissions": tools}]}})
    st.select("devices")
    assert st.tr("forbidden: {n}", n=1) in found(st.pages["devices"], Adw.ActionRow)[0].get_subtitle()




def package_updates_ui():
    """--ui: a window from a package asks the station: the command where it may not install by itself, one step where
    it may, and the end of it told once, also when the station came back as another version."""
    import updates
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    asked, said, sent = [], [], []
    st.confirm = lambda body, yes, danger=False, **kw: asked.append((body, yes, kw["agree"]))
    st.toast = lambda text, *a: said.append(st.tr(text))
    st.h = {**st.h, "verso_post": lambda path, body: sent.append(path) or (202, {})}
    def told(version="0.1.0", **more):
        st.apply({"status": {"server_version": version, **more}, "runs": {"runs": []}, "tools": {"tools": []}, "stats": {},
                  "station": {}, "devices": {"devices": []}})
    label = lambda: st.update_button.get_child().get_text()
    new = {"version": "0.2.0", "url": "https://example.invalid/", "package_manager": "apt"}
    told(); st.update_button.emit("clicked")
    assert said == [st.tr("No new version. The station looks for one once a day")] and not asked, said
    told(update_available=new)                          # on the button without a press
    assert label() == st.tr("Update Verso Station")
    st.update_button.emit("clicked")
    assert updates.COMMAND in asked[-1][0] and "0.2.0" in asked[-1][0] and asked[-1][2] == "Copy the command" and not sent
    told(update_available={**new, "one_step": True})
    st.update_button.emit("clicked"); assert not sent
    asked[-1][1](); until(lambda: sent == ["/station/update"] and st.update_from == "0.1.0")
    told(update_available=new, update={"running": True})
    assert not st.update_button.get_sensitive() and label() == st.tr("Checking\u2026")
    st.apply({"status": None, "runs": None}); assert not st.update_button.get_sensitive()       # it restarts
    said.clear(); told("0.2.0"); told("0.2.0")
    assert said == [st.tr("Updated. Close this window and open it again")] and st.update_button.get_sensitive(), said
    st.update_from = "0.2.0"; told("0.2.0", update={"running": False, "error": "E: no space {left}"})
    assert "E: no space {left}" in said[-1] and st.update_from is None


def pairing_ui():
    """--ui: pairing inside the window — a refusal comes back to the form with the name kept, the code
    is shown with its QR and its time, a device that uses it is announced, and a late code says so."""
    from gi.repository import Adw, Gtk
    import devices
    # the CLI draws two rows of modules in a line; the odd last row has nothing under it
    size = 25
    want = [[1 < x < size - 2 and 1 < y < size - 2 and (x * y + x) % 3 == 0 for x in range(size)] for y in range(size)]
    glyph = {(0, 0): "\u2588", (1, 0): "\u2584", (0, 1): "\u2580", (1, 1): " "}    # light is drawn, dark is not
    text = "\n".join("".join(glyph[want[y][x], want[y + 1][x] if y + 1 < size else True] for x in range(size))
                     for y in range(0, size, 2))
    assert devices.qr_matrix("code for X\n" + text + "\nscan it") == want and devices.qr_matrix("no code") == []
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    base = {"status": {}, "runs": {"runs": []}, "tools": {"tools": []}, "stats": {}, "station": {}}
    st.apply({**base, "devices": {"devices": []}})
    asked = []
    def answer(_st, name, level, grants):
        asked.append((name, level, grants))
        left = {1: None, 2: 600, 3: -1, 4: 600}[len(asked)]
        if left is None:
            return {"error": "no <answer>"}
        return {"code": "AB-12", "name": name, "before": {"old"}, "link": "verso://pair?x", "qr": want,
                "expires_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + left)),
                "https": {"urls": ["https://10.0.0.1:8443"], "fingerprint": "sha256:x"}}
    real, devices.request_code = devices.request_code, answer
    try:
        st.pair()
        d = st.dialog
        texts = lambda: [l.get_text() for l in found(d.get_child(), Gtk.Label)]
        button = lambda text: next(b for b in found(d.get_child(), Gtk.Button) if b.get_label() == st.tr(text))
        assert st.selected == "devices" and not button("Create code").get_sensitive()
        found(d.get_child(), Adw.EntryRow)[0].set_text(" Phone ")
        button("Create code").emit("clicked")
        until(lambda: any("no <answer>" in t for t in texts()))
        assert found(d.get_child(), Adw.EntryRow)[0].get_text() == "Phone"
        found(d.get_child(), Adw.ToggleGroup)[0].set_active_name("full")
        button("Create code").emit("clicked")
        until(lambda: "AB-12" in texts())
        assert [a[:2] for a in asked] == [("Phone", "usual"), ("Phone", "full")] and button("Copy link")
        st.apply({**base, "devices": {"devices": [{"device_id": "old", "name": "Phone"}]}})
        time.sleep(1.1); settle(st)
        assert "AB-12" in texts()                     # that one was there before the code
        st.apply({**base, "devices": {"devices": [{"device_id": "new", "name": "Phone",
                                                   "permissions": list(devices.LEVELS["full"])}]}})
        until(lambda: st.tr("{name} is connected", name="Phone") in texts())
        assert st.tr("Full access") in texts()
        d.force_close(); until(lambda: st.dialog is None)
        st.pair(); d = st.dialog
        found(d.get_child(), Adw.EntryRow)[0].set_text("Late")
        button("Create code").emit("clicked")
        until(lambda: st.tr("The code has expired") in texts())
        button("New code").emit("clicked")
        assert found(d.get_child(), Adw.EntryRow)[0].get_text() == "Late"
        # Custom opens the switches on what was chosen, keeps them open, and sends exactly them
        rows = {r.get_tooltip_text(): r for r in found(d.get_child(), Adw.SwitchRow)}
        assert not rows["chat"].get_mapped() and not rows["chat"].get_ancestor(Adw.PreferencesGroup).get_parent().get_visible()
        levels = found(d.get_child(), Adw.ToggleGroup)[0]
        levels.set_active_name("custom")
        assert rows["chat"].get_ancestor(Adw.PreferencesGroup).get_parent().get_visible() and rows["chat"].get_active()
        rows["stats"].set_active(False); rows["stats"].set_active(True)
        assert levels.get_active_name() == "custom"                # the same as Usual, and still open
        found(d.get_child(), Adw.ComboRow)[0].set_selected(2)      # no tool is installed: none of them
        for g in ("runs.all", "stats", "chat"):
            rows[g].set_active(False)
        assert not button("Create code").get_sensitive()           # a device that may do nothing
        rows["chat"].set_active(True)
        button("Create code").emit("clicked")
        until(lambda: "AB-12" in texts())
        assert asked[-1] == ("Late", "custom", ["chat"]), asked[-1]
        d.force_close()
    finally:
        devices.request_code = real


def theme_persist():
    """The saved scheme: one word in XDG_CONFIG_HOME/verso, read back again; a stray or unknown
    file means "with the system". Only a temporary folder is ever touched."""
    import tempfile
    old = os.environ.get("XDG_CONFIG_HOME")
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["XDG_CONFIG_HOME"] = tmp
        try:
            assert station.config_dir() == os.path.join(tmp, "verso")
            assert station.load_theme() == "system"               # nothing saved yet
            station.save_theme("dark")
            assert station.load_theme() == "dark"
            assert os.listdir(station.config_dir()) == [station.THEME_FILE]   # no .tmp left
            station.save_theme("neon")
            assert station.load_theme() == "dark"                 # an unknown mode is refused
            path = os.path.join(station.config_dir(), station.THEME_FILE)
            with open(path, "w", encoding="utf-8") as f:
                f.write("  light \n")
            assert station.load_theme() == "light"                # trimmed
            with open(path, "w", encoding="utf-8") as f:
                f.write("neon")
            assert station.load_theme() == "system"               # unknown: the system's own
        finally:
            if old is None:
                os.environ.pop("XDG_CONFIG_HOME", None)
            else:
                os.environ["XDG_CONFIG_HOME"] = old


def run_guards():
    """A running, a waiting and a finished task: the question comes first, and not one request
    leaves before it is answered yes. A finished one asks through the one deletion dialog, mocked
    here; selection_ui() checks that dialog and what it then sends."""
    st = station.Station(ui=False)
    st.h = dict(st.h)
    sent, asked, deleted, said = [], [], [], []
    st.tasks.post = lambda run, verb: sent.append((run["run_id"], verb))
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    st.confirm = lambda body, yes, danger=False, **kw: (asked.append((body, danger, yes)), said.append(kw))
    st.ask_delete = lambda kind, ids, name=None, sizes=None: deleted.append((kind, tuple(ids), name))
    st.tasks.stop(R("r1", "running")); st.tasks.cancel(R("r3", "queued")); st.tasks.delete(R("r4", "failed"))
    assert len(asked) == 2 and all(danger for _, danger, _ in asked) and sent == []
    st.tasks.allow(R("r2", "queued")); asked.pop()
    # no button of a question about a task is a bare Cancel: it would read as either answer
    assert all(kw["heading"].endswith("?") and "Cancel" not in (kw["agree"], kw["refuse"]) for kw in said), said
    assert deleted == [("tasks", ("r4",), "r4")], deleted       # one batch, named by its id
    for _, _danger, yes in asked:
        yes()
    assert sent == [("r1", "cancel"), ("r3", "cancel")], sent


def merged_runs():
    """A running task older than the recent ones stays on the list, and the newer word on a task wins."""
    recent = {"runs": [R("q9", "queued"), R("r2", "succeeded"), R("d1", "failed")], "next_cursor": "c"}
    active = {"runs": [R("q9", "queued"), R("q3", "queued"), R("r2", "running"), R("r1", "running")]}
    got = tasks.merge_runs(active, recent)
    assert [r["run_id"] for r in got["runs"]] == ["r1", "q9", "q3", "r2", "d1"], got
    assert tasks.run_counts(got["runs"]) == {"running": 1, "queued": 2, "done": 2, "failed": 1, "all": 5}
    assert tasks.merge_runs(None, recent) is None and tasks.merge_runs(active, None) is None
    ended = [{**R(i, "failed"), "finished_at": at} for i, at in (("b", "2026-12-20T10"), ("a", "2026-12-21T10"))]
    assert [r["run_id"] for r in tasks.merge_runs({"runs": []}, {"runs": ended})["runs"]] == ["a", "b"]
    # the depth is read page by page, by the cursor of the server, and never past its end
    every, asked = [R(f"n{i}", "failed") for i in range(250)], []
    def read(path):
        q = dict(station.urllib.parse.parse_qsl(path.partition("?")[2])); asked.append(q)
        at = int(q.get("cursor", 0)); end = at + int(q["limit"])
        return {"runs": every[at:end], "next_cursor": str(end) if end < len(every) else None}
    assert len(tasks.recent_runs(read, 40)["runs"]) == 40 and asked == [{"status": ",".join(tasks.OVER), "limit": "40"}]
    got = tasks.recent_runs(read, 240); assert got["runs"] == every[:240] and got["next_cursor"] == "240"
    got = tasks.recent_runs(read, 340); assert got["runs"] == every and got["next_cursor"] is None
    assert got["depth"] == 340 and len(asked) == 6, asked
    # the deep ones are read again only when a task ended, came or went, or another depth is asked for
    going = lambda *ids: {"runs": [R(i, "running") for i in ids]}
    held = tasks.recent_runs(read, 240, going("g"))
    del asked[:]; assert tasks.recent_runs(read, 240, going("g"), held) is held and len(asked) == 1
    for depth, active in ((240, going()), (240, going("g", "h")), (280, going("g"))):
        del asked[:]; got = tasks.recent_runs(read, depth, active, held)
        assert got is not held and len(got["runs"]) == min(depth, 250) and len(asked) > 1, (depth, asked)
    every.insert(0, R("fresh", "succeeded")); got = tasks.recent_runs(read, 240, going("g"), held)
    assert got["runs"] == every[:240]


def task_words():
    """What a card says: the subject, the reason of a failure, the time it took, the place in the queue,
    and whether the task can be repeated at all."""
    tr = lambda text, **kw: text.format(**kw)
    ask = {"input": {"prompt": "a red\nfox in the snow", "format": "txt", "image": {"upload_id": "upl_1"}}}
    assert tasks.subject(ask) == "a red fox in the snow"
    assert tasks.subject({"input": {"language": "auto"}, "artifacts": [{"name": "a.png"}]}) == ""   # a setting
    assert tasks.subject({"input": {"urls": ["https://example.org/x"]}}) == "https://example.org/x"
    assert tasks.subject({"input": None}) == ""
    err = lambda m: {"error": {"code": "tool_failed", "message": m}}
    assert tasks.reason(tr, err("step 1\nno room on the disk")) == "no room on the disk"
    assert "KeyError" not in tasks.reason(tr, err("Traceback (most recent call last):\n  x\nKeyError: 1"))
    assert tasks.reason(tr, {}) == "The tool gave no reason"
    assert [tasks.lasted(tr, s) for s in (-3, 35.9, 61, 3725)] == ["0 s", "35 s", "1 min 1 s", "1 h 2 min"]
    line = [R("q3", "queued"), R("x", "running"), R("q1", "queued")]        # newest first
    assert tasks.place(line, line[2]) == (1, 2) and tasks.place(line, line[1]) is None
    made = {**ask, "created_at": "2026-12-21T20:00:00.123Z"}
    at = tasks.moment(made["created_at"])
    assert tasks.repeatable(made, at + 3600) and not tasks.repeatable(made, at + 25 * 3600)
    assert tasks.repeatable({"input": {"prompt": "x"}}, at) and tasks.moment(None) is None
    now = time.mktime((2026, 12, 24, 0, 30, 0, 0, 0, -1))        # half past midnight, by the local clock
    ended = lambda ago: {**R("d", "failed"), "finished_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now - ago))}
    assert [tasks.day(tr, ended(s), now) for s in (60, 3600, 86400, 2 * 86400)] == \
        ["Today", "Yesterday", "Yesterday", link.day((2026, 12, 22, 0, 0, 0, 0, 0, -1), True)]
    assert tasks.day(tr, R("d", "queued"), now) == "Now" and tasks.day(tr, R("d", "failed") | {"created_at": None}, now) == "Earlier"


def tasks_ui():
    """--ui: a redraw of Tasks keeps the open folds, the keyboard and the place of the page; a mark
    redraws nothing; a stop goes out while something else is busy, once, and a failure is told."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.h = {**st.h, "verso": lambda *a, **k: {"runs": [], "next_cursor": None}}     # a search finds nothing more
    art = lambda i: [{"artifact_id": f"x{i}", "name": f"f{i}.png", "size": 5}]
    def rows(first="running"):
        return {"runs": [R("r0", first)] + [R(f"r{i}", "failed", artifacts=art(i), error={"code": "x", "message": "one\nno model"}) for i in range(1, 25)]}
    st.apply({"status": {}, "devices": {"devices": []}, "runs": rows(), "tools": {"tools": []},
              "stats": {}, "station": {}})
    st.win.present(); st.select("tasks"); settle(st)
    page = st.pages["tasks"]
    def at(name): return next((w for w in found(page, Gtk.Widget) if w.get_name() == name), None)
    def shown(): return [r for r in found(page, Gtk.Revealer) if r.get_reveal_child()]
    at("task:r3:error").emit("clicked"); at("task:r3:error").grab_focus(); settle(st)
    adj = page.get_parent().get_parent().get_vadjustment()
    adj.set_value(900); settle(st)
    old, top = at("task:r3:error"), adj.get_value()
    assert top > 0 and len(shown()) == 1
    st.apply({**st.data, "runs": rows("succeeded")}); settle(st)
    assert at("task:r3:error") is old and len(shown()) == 1     # another card's change leaves it alone
    assert st.win.get_focus() is old
    assert abs(adj.get_value() - top) < 60, (adj.get_value(), top)   # the first card changed its height
    again = rows("succeeded"); again["runs"][3]["artifacts"] = []
    st.apply({**st.data, "runs": again}); settle(st)            # and its own makes it anew, open and with the keyboard
    assert at("task:r3:error") is not old and len(shown()) == 1
    assert st.win.get_focus() is at("task:r3:error")
    at("task:r3:error").emit("clicked"); assert not shown() and not st.unfolded
    # a mark leaves the page as it is, and the boxes follow what is marked
    st.marks.switch("tasks"); settle(st)
    box = at("task:r2:check"); box.grab_focus(); box.set_active(True)
    st.apply({**st.data, "runs": rows("succeeded")}); settle(st)
    assert at("task:r2:check") is box and st.win.get_focus() is box and st.marks.marked["tasks"] == {"r2"}
    st.marks.add_all(); assert all(b.get_active() for b in found(page, Gtk.CheckButton))
    st.marks.unpick()
    # an open menu is not torn down
    st.apply({**st.data, "runs": rows()}); settle(st)
    menu = at("task:r1:menu"); menu.popup(); settle(st)
    st.apply({**st.data, "runs": rows("succeeded")}); settle(st)
    assert at("task:r1:menu") is menu and menu.get_active()
    menu.popdown(); settle(st)
    # busy with something else: the stop goes out all the same, and only once
    st.apply({**st.data, "runs": rows()}); settle(st)
    calls, hold, told = [], threading.Event(), []
    st.h["verso_post"] = lambda path, body, timeout=0: (calls.append(path), hold.wait(5), (500, {"detail": "no"}))[2]
    st.toast = lambda text, *a: told.append(text)
    st.busy = True
    st.tasks.post(R("r0", "running"), "cancel"); st.tasks.post(R("r0", "running"), "cancel")
    until(lambda: calls)
    assert not at("task:r0:stop").is_sensitive()
    hold.set(); until(lambda: told)
    assert calls == ["/runs/r0/cancel"] and "no" in told[0] and st.busy is True and not st.tasks.sending
    settle(st); assert at("task:r0:stop").is_sensitive()
    st.busy = None
    # repeating sends the same input and no consent; a failure of the inputs is told in words
    calls, told[:] = [], []
    st.h["verso_post"] = lambda path, body, timeout=0: (calls.append((path, body)), (422, {"code": "upload_not_found"}))[1]
    lost = {**R("r9", "failed"), "input": {"prompt": "x"}}
    st.tasks.repeat(lost); until(lambda: told)
    assert calls == [("/runs", {"tool_id": lost["tool_id"], "input": {"prompt": "x"}})], calls
    assert told == ["The files given to this task are gone from the station: start it anew"], told
    # a bar only over a number: it comes with the first one, on the card that is there already
    st.apply({**st.data, "runs": rows()}); settle(st)
    bar = found(page, Gtk.ProgressBar)[0]; assert not bar.get_visible()
    live = rows(); live["runs"][0]["progress"] = {"value": 0.5}
    st.apply({**st.data, "runs": live}); settle(st)
    assert found(page, Gtk.ProgressBar)[0] is bar and bar.get_visible() and bar.get_fraction() == 0.5
    # seven results show six and "+1"; a press opens one of them among its own
    import viewer
    many = [{"artifact_id": f"m{i}", "name": f"m{i}.png", "media_type": "image/png", "size": 5} for i in range(7)]
    st.tasks.only("failed"); assert len(st.tasks.rows()) == 24
    st.tasks.only("all")
    st.apply({**st.data, "runs": {"runs": [R("r1", "succeeded", artifacts=many)]}}); settle(st)
    chips = lambda: [b for b in found(page, Gtk.Button) if b.has_css_class("station-result")]
    assert len(chips()) == 6
    at("task:r1:more").emit("clicked"); settle(st); assert len(chips()) == 7
    shown_files, viewer_show = [], viewer.show
    viewer.show = lambda _st, a, among=None: shown_files.append((a["artifact_id"], len(among)))
    try:
        chips()[2].emit("clicked")
    finally:
        viewer.show = viewer_show
    assert shown_files == [("m2", 7)]
    around = viewer.Neighbours(st, many[2], many)
    assert around.has(4) and not around.has(5) and around.read(3) is many[3]
    # the search holds every word, the tool narrows it, the counts follow; the keyboard stays in the field
    label = lambda: [b.get_label() for b in found(page, Gtk.Button) if b.get_label()]
    said = lambda: [x.get_text() for x in found(page, Gtk.Label)]
    ids = lambda: [r["run_id"] for r in st.tasks.rows()]
    runs = [{**R("a", "succeeded"), "tool_id": "t/one", "input": {"prompt": "a red fox"}},
            {**R("b", "failed"), "tool_id": "t/two", "input": {"prompt": "a red house"}}]
    tools = {"tools": [{"tool_id": "t/one", "title": "Painter"}, {"tool_id": "t/two", "title": "Builder"}]}
    st.apply({**st.data, "tools": tools, "runs": {"runs": runs, "next_cursor": "c", "depth": 40}}); settle(st)
    st.files_find(); entry = st.search["tasks"]
    for q, want in (("RED", ["a", "b"]), ("fox red", ["a"]), ("builder", ["b"]), ("red cat", [])):
        entry.set_text(q); until(lambda: st.tasks.find["q"] == q); settle(st); assert ids() == want, (q, ids())
        assert st.win.get_focus().is_ancestor(entry) and entry.get_text() == q
    until(lambda: not st.tasks.seeking()); settle(st); assert st.tr("Nothing found.") in said()
    next(b for b in found(page, Gtk.Button) if b.get_label() == st.tr("Clear the search")).emit("clicked")
    settle(st); assert entry.get_text() == "" and ids() == ["a", "b"]
    st.marks.switch("tasks"); st.marks.add_all(); assert st.marks.marked["tasks"] == {"a", "b"}
    drop = found(page, Gtk.DropDown)[0]; drop.set_selected(1); settle(st)   # Builder, by the alphabet
    assert ids() == ["b"] and not st.marks.marked["tasks"] and found(page, Gtk.DropDown)[0].get_selected() == 1
    assert f"{st.tr('All')} \u00b7 1" in label(), label()
    st.marks.unpick()
    # an open list of tools is not torn down by a poll
    drop = found(page, Gtk.DropDown)[0]; drop.activate(); settle(st)
    st.apply({**st.data, "runs": {**st.data["runs"], "runs": runs[1:]}}); settle(st)
    assert found(page, Gtk.DropDown)[0] is drop
    found(drop, Gtk.ToggleButton)[0].set_active(False); settle(st)
    # a file leads to its task whatever was searched; older tasks are asked for once, until they come
    st.apply({**st.data, "runs": {"runs": runs, "next_cursor": "c", "depth": 40}}); settle(st)
    st.tasks.show("a"); settle(st); assert ids() == ["a", "b"] and st.tasks.find == {"q": "", "tool": ""}
    # a notification leads to it too, from any page, once a list read after the click is here
    st.select("overview"); read, st.read_soon = st.read_soon, lambda: None
    st.tasks.reveal("b"); st.read_again = True; st.apply(dict(st.data)); assert st.tasks.wanted == "b"
    st.apply({**st.data, "runs": None}); assert st.tasks.wanted == "b" and st.tasks.found != "b"
    st.apply({**st.data, "runs": {"runs": runs, "next_cursor": "c", "depth": 40}})
    assert st.selected == "tasks" and st.tasks.found == "b" and st.tasks.wanted is None
    st.tasks.reveal("a"); st.select("overview"); st.apply(dict(st.data)); assert st.selected == "overview" and st.tasks.wanted is None
    st.read_soon = read; st.select("tasks"); settle(st)
    st.apply(dict(st.data)); assert st.side_counts["tasks"].get_text() == "2+"
    if at("task:older:more").is_sensitive():        # else the scroll to that task has asked for them already
        at("task:older:more").emit("clicked"); settle(st)
    assert st.tasks.depth == tasks.RECENT + tasks.OLDER and not at("task:older:more").is_sensitive()
    st.apply({**st.data, "runs": {"runs": runs, "next_cursor": None, "depth": st.tasks.depth}}); settle(st)
    assert at("task:older:more") is None
    # every empty list says why, and a server that does not answer can be started from here
    st.tasks.only("queued"); settle(st); assert st.tr("Nothing is waiting") in said()
    next(b for b in found(page, Gtk.Button) if b.get_label() == st.tr("Show all")).emit("clicked")
    settle(st); assert st.tasks.filter == "all" and ids() == ["a", "b"]
    st.apply({**st.data, "runs": {"runs": []}}); settle(st)
    assert st.tr("Devices") in label() and not found(page, Gtk.SearchEntry)
    st.apply({**st.data, "status": None, "runs": None}); settle(st)
    assert st.tr("Start Verso Station") in label() and not any(
        b.get_visible() for b in found(page, Gtk.Button) if b.get_label() == st.tr("Select"))
    st.win.close()


def cut_answer():
    """An answer cut off midway is no answer: the helpers say so instead of raising in a thread."""
    import http.client
    kept, st = os.environ.get("VERSO_DATA_DIR"), station.shared()
    def cut(*a, **k): raise http.client.IncompleteRead(b"")
    whole, station.urllib.request.urlopen = station.urllib.request.urlopen, cut
    home = tempfile.TemporaryDirectory(); os.environ["VERSO_DATA_DIR"] = home.name
    try:
        for name in ("token", "admin-token"):
            with open(os.path.join(home.name, name), "w") as f:
                f.write("t")
        assert st["verso"]("/runs") is None and st["verso_post"]("/runs/a/cancel", {})[0] == 0
    finally:
        station.urllib.request.urlopen = whole
        home.cleanup(); del os.environ["VERSO_DATA_DIR"]
        if kept is not None:
            os.environ["VERSO_DATA_DIR"] = kept


def tasks_live():
    """--ui: Tasks over a pretended server, read by the real poll(): what a press asks for, what the next
    read brings, and what a read that failed must leave alone."""
    import gi, io, json
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import GdkPixbuf, Gtk
    import overview
    over = lambda i, s="succeeded", **k: R(i, s, finished_at=now, created_at=now, **k)
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    runs, broken, sent, reads, done = [], set(), [], [], []              # newest first, as the server keeps them
    gate, slow = threading.Event(), threading.Event(); gate.set()
    def verso(path, **kw):
        where, _, query = path.partition("?")
        if where != "/runs":
            return {"/status": {"runs": {"running": 0, "queued": 0}}, "/stats": {},
                    "/tools": {"tools": [{"tool_id": "t1", "title": "t1", "input_schema": {}}]}}.get(where)
        q = dict(station.urllib.parse.parse_qsl(query))
        words = "" if "q" in broken else q.get("q", "").casefold()       # as they were when it was asked
        rows = [r for r in runs if r["status"] in q["status"].split(",") and q.get("tool_id", r["tool_id"]) == r["tool_id"]
                and all(w in str((r.get("input"), r["run_id"])).casefold() for w in words.split())]
        reads.append(query); (slow if words == "wolf" else gate).wait(5); done.append(words)
        if broken & {"runs", "older" if "cursor" in q else ""}:
            return None
        at = int(q.get("cursor", 0)); end = at + int(q["limit"])
        return {"runs": rows[at:end], "next_cursor": str(end) if end < len(rows) else None}
    def opener(path, method="GET", **kw):
        if path == "/station":
            return io.BytesIO(b'{"engines": [{"engine_id": "e", "state": "stopped"}], "controllable": true}')
        if method != "DELETE":
            raise OSError
        sent.append(path); runs[:] = [r for r in runs if r["run_id"] != path.split("/")[-1]]
        answer = io.BytesIO(b"{}"); answer.status = 204
        return answer
    st = station.Station(application(), ui=True, helpers={**station.shared(), "verso": verso, "verso_open": opener,
                         "verso_post": lambda path, body, timeout=0: (sent.append(path), (200, {}))[1]})
    page = st.pages["tasks"]
    def at(name): return next((w for w in found(page, Gtk.Widget) if w.get_name() == name), None)
    def read():
        until(lambda: not st.polling); st.poll(); until(lambda: not st.polling); settle(st)
    said = lambda: [w.get_text() for w in found(page, Gtk.Label) if w.get_visible()]
    try:
        # the oldest task fails behind a queue longer than what is read: it stays, here and on Overview
        runs[:] = [R(f"q{i}", "queued") for i in range(59)] + [R("r0", "running")]
        st.win.present(); st.select("tasks"); read()
        assert st.tasks.rows()[0]["run_id"] == "r0" and at("task:r0:stop")
        runs[-1] = over("r0", "failed", error={"message": "x"}); read()
        assert at("task:r0:repeat") and len(overview.failed_lately(st.data["runs"]["runs"])) == 1
        # the filter pressed by the keyboard keeps it, whoever draws the page after
        for name, key in (("task:filter:done", "done"), ("task:filter:all", "all")):
            at(name).grab_focus(); at(name).emit("clicked"); settle(st)
            assert st.tasks.filter == key and st.win.get_focus() is at(name), st.win.get_focus()
        # one read of the list fails: the page stays with a word about it, and nothing waiting starts on it
        runs[:] = [over(f"d{i}") for i in range(130)]; read()
        assert len(st.tasks.rows()) == 40
        late = st.tr("The list could not be read again; this is how it was")
        view, field = page.get_parent().get_parent().get_vadjustment(), st.search["tasks"]
        field.grab_focus(); view.set_value(300); settle(st)
        started, st.start_engine = [], lambda *a, **k: started.append(a)
        st.pending = {"engine": {"engine_id": "e"}, "preset": None}
        broken.add("runs"); read()
        assert late in said() and len(st.tasks.rows()) == 40 and not started
        assert view.get_value() == 300 and st.win.get_focus().is_ancestor(field)
        assert overview.unread(st.data)
        broken.clear(); read(); assert late not in said() and len(started) == 1
        # the older ones: a failure gives the button back, and leaving the page gives the depth back
        broken.add("older"); st.tasks.depth = 240; read()
        assert st.tasks.depth == 40 and at("task:older:more").is_sensitive() and len(st.tasks.rows()) == 40
        broken.clear(); at("task:older:more").emit("clicked")
        until(lambda: len(st.tasks.rows()) == 80); settle(st)
        # a scroll to the end brings the next ones, once each, and the place on the page stays; the top asks for nothing
        until(lambda: not st.polling); view.set_value(200); settle(st); assert st.tasks.depth == 80
        st.tasks.only("failed"); settle(st); assert view.get_value() == 0 and st.tasks.depth == 80      # short: no scroll
        st.tasks.only("all"); settle(st); gate.clear(); view.set_value(view.get_upper()); settle(st)
        view.set_value(view.get_value() - 9); settle(st); assert st.tasks.depth == 120       # asked for once
        at_ = view.get_value(); gate.set(); until(lambda: len(st.tasks.rows()) == 120); settle(st)
        assert abs(view.get_value() - at_) < 80 and st.tasks.depth == 120, (view.get_value(), at_, st.tasks.depth)
        until(lambda: not st.polling); view.set_value(view.get_upper())
        until(lambda: len(st.tasks.rows()) == 130); settle(st); assert at("task:older:more") is None
        view.set_value(0); view.set_value(view.get_upper()); settle(st); assert st.tasks.depth == 160     # there is no more
        # the poll reads the last ones and keeps the rest; a deep task that ends or goes is seen all the same
        read(); reads.clear(); read(); assert len([p for p in reads if "succeeded" in p]) == 1, reads
        runs[100] = R("d100", "running"); read(); assert st.tasks.rows()[0]["run_id"] == "d100"
        runs[100] = over("d100", "failed"); read()
        assert len(st.tasks.rows()) == 130 and any(r["run_id"] == "d100" and r["status"] == "failed" for r in st.tasks.rows())
        st.delete_many("tasks", ["d110"], False); until(lambda: st.busy is None)
        until(lambda: len(st.tasks.rows()) == 129, 2); until(lambda: not st.polling)
        gate.clear(); st.poll(); st.delete_many("tasks", ["d111"], False); until(lambda: st.busy is None)
        # the read under way took its list before the deletion: it is shown, but not kept
        gate.set(); until(lambda: len(st.tasks.rows()) == 128, 2); sent.clear()
        # deleted while a read with the old list is on its way: gone at once, not at the next tick
        gate.clear(); st.poll(); st.delete_many("tasks", ["d5"], False); until(lambda: st.busy is None)
        gate.set(); until(lambda: all(r["run_id"] != "d5" for r in st.tasks.rows()), 2)
        assert sent == ["/runs/d5"], sent
        st.select("overview"); assert st.tasks.depth == tasks.RECENT
        # the menu of a card: each line does what it says
        art = [{"artifact_id": "x1", "name": "f.png", "media_type": "image/png", "size": 5}]
        runs[:] = [R("w", "queued", wait_reason="engine_switch_needed"), over("m", artifacts=art, input={"prompt": "x"})]
        st.select("tasks"); read()
        copied, asked, st.copy_text = [], [], lambda text: copied.append(text)
        st.ask_delete = lambda kind, ids, **k: asked.append((kind, ids))
        for text in ("Copy identifier", "Repeat", "Repeat with changes\u2026", "Delete task\u2026"):
            at("task:m:menu").popup(); settle(st)
            next(b for b in found(at("task:m:menu"), Gtk.Button) if st.tr(text) in
                 [w.get_text() for w in found(b, Gtk.Label)]).emit("clicked"); settle(st)
            if text.endswith("changes\u2026"):
                assert "/runs" in sent and st.win.get_visible_dialog().get_title() == "t1"      # a form, not a task yet
                st.win.get_visible_dialog().force_close(); settle(st)
        until(lambda: "/runs" in sent)
        assert copied == ["m"] and asked == [("tasks", ["m"])], (copied, asked)
        agreed, st.confirm = [], lambda body, yes, *a, **k: (agreed.append(body), yes())
        until(lambda: not st.polling); runs[0] = R("w", "queued")      # the server took the consent
        at("task:w:allow").emit("clicked"); until(lambda: at("task:w:allow") is None, 1.5)     # read at once
        assert agreed and "/runs/w/allow-engine-switch" in sent
        # before the cards have their places no picture is asked for, and then only the ones near
        until(lambda: not st.tasks.sending); wanted, fill = [], gallery.fill
        gallery.fill = lambda _st, _s, a, _draw: wanted.append(a["artifact_id"])
        try:
            runs[:] = [over(f"p{i}", artifacts=[{**art[0], "artifact_id": f"p{i}"}]) for i in range(40)]
            until(lambda: not st.polling)
            st.apply({**st.data, "runs": tasks.merge_runs(verso(station.ACTIVE), tasks.recent_runs(verso, 40))})
            assert len(st.tasks.thumbs) == 40
            assert tasks.read_thumbs(st) is True and not wanted, wanted
            until(lambda: wanted); settle(st); assert wanted[0] == "p0" and len(wanted) < 25, wanted
        finally:
            gallery.fill = fill
        # one task ends, one is new, one is gone: the other cards stay the widgets they were, each in its place
        def cards():
            kids, w = [], st.tasks.list.get_first_child()
            while w is not None:
                kids.append(w); w = w.get_next_sibling()
            return {next(n.split(":")[1] for n in (x.get_name() for x in found(k, Gtk.Widget)) if n.startswith("task:")): k
                    for k in kids if any(w.has_css_class("card") for w in found(k, Gtk.Box))}
        def drawn(): return list(cards()) == [r["run_id"] for r in st.tasks.rows()]
        old = "2026-01-02T10:00:00Z"
        runs[:] = [R("n1", "queued"), R("n2", "running", progress={"value": .2})] + [
            over(f"k{i}", "failed" if i == 1 else "succeeded", input={"prompt": "x"}, error={"message": "boom"} if i == 1 else None,
                 artifacts=[{**art[0], "artifact_id": f"k{i}"}]) for i in range(4)] + [
            R("old", "succeeded", finished_at=old, created_at=old)]
        jobs, fill = {}, gallery.fill
        gallery.fill = lambda _st, _s, a, draw: jobs.update({a["artifact_id"]: draw})
        try:
            read(); until(lambda: len(jobs) == 4); was = cards(); assert drawn() and len(was) == 7
            at("task:k1:error").emit("clicked"); settle(st)
            words = next(w for w in found(was["k1"], Gtk.Label) if w.get_text() == "boom")
            words.grab_focus(); words.select_region(0, 2)
            runs[1] = over("n2"); runs[0] = R("n1", "running", progress={"value": .4}); del runs[2]
            runs.insert(0, R("n0", "queued")); read(); new = cards()
            assert drawn() and list(new)[:3] == ["n1", "n0", "n2"], list(new)
            assert {k for k in new if new[k] is was.get(k)} == {"k1", "k2", "k3", "old"}
            assert st.win.get_focus() is words and words.get_selection_bounds(), st.win.get_focus()
            pic = next(w for w in found(new["k2"], Gtk.Image) if w.get_pixel_size() == 24)
            jobs["k2"](GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 4, 4)); assert pic.get_paintable() is not None      # asked for before the redraw
            # what a card that stayed follows in place: its place in the queue, the bar of its task
            runs.insert(0, R("n9", "queued")); read(); assert cards()["n0"] is new["n0"]
            assert any("1" in t and "2" in t for t in (w.get_text() for w in found(new["n0"], Gtk.Label)))
            runs[2]["progress"] = {"value": .7}; read()
            assert abs(found(new["n1"], Gtk.ProgressBar)[0].get_fraction() - .7) < .01 and cards()["n1"] is new["n1"]
            # two that stay change places, and nobody takes away the pictures they wait for
            left, leave = [], gallery.leave; gallery.leave = lambda _st: left.append(1)
            try:
                runs[0], runs[1] = runs[1], runs[0]; read(); assert drawn() and cards()["n0"] is new["n0"] and not left
                st.select("tasks"); assert left
            finally:
                gallery.leave = leave
            new = cards()
            # a filter and back, a card of a changed task, a language: never an old card
            st.tasks.only("failed"); assert list(cards()) == ["k1"] and cards()["k1"] is new["k1"]
            st.tasks.only("all"); assert drawn()
            st.tasks.sending.add("k1"); st.render(); assert not at("task:k1:repeat").is_sensitive()
            st.tasks.sending.clear(); st.render(); assert at("task:k1:repeat").is_sensitive()
            st.saved["k2"] = "/x"; st.render(); assert any("\u2713" in w.get_text() for w in found(cards()["k2"], Gtk.Label))
            st.tasks.show("old"); assert cards()["old"].has_css_class("station-found")
            until(lambda: st.tasks.found is None, 5); assert not cards()["old"].has_css_class("station-found")
            # the marks of a card that stayed: cleared by the bar, by a filter, and set again by the bar
            st.marks.switch("tasks"); ticks = lambda: [b.get_active() for b in found(page, Gtk.CheckButton)]
            st.marks.all_or_none(); assert all(ticks()) and len(ticks()) == 5
            st.marks.all_or_none(); assert not any(ticks())
            st.marks.all_or_none(); assert all(ticks())
            st.tasks.only("done"); assert len(ticks()) == 5 and not any(ticks())
            st.tasks.only("all"); st.marks.switch("tasks"); assert not any(ticks()) and not page.has_css_class("picking")
            st.set_language("en"); assert at("task:k1:repeat").get_label() == "Repeat"
            st.set_language("ru"); assert at("task:k1:repeat").get_label() == st.tr("Repeat") != "Repeat"
        finally:
            gallery.fill = fill
        runs[:] = [over(f"p{i}") for i in range(40)]; read()
        # a search goes through all the tasks of the station, not only the ones on the list
        fox = lambda i: over(f"p{i}", "failed" if i % 50 == 9 else "succeeded",
                             input={"list": [{"prompt": "a red Fox" if i > 60 else "a wolf"}]})
        runs[:] = [R("go", "running", input={"prompt": "fox"})] + [fox(i) for i in range(160)]
        read(); reads.clear(); pill = lambda key: at("task:filter:" + key).get_label().partition(" \u00b7 ")[2]
        assert (pill("all"), pill("running"), pill("failed")) == ("41+", "1", "1+"), pill("all")
        gate.clear(); st.tasks.search(q="FOX"); settle(st)
        assert [r["run_id"] for r in st.tasks.rows()] == ["go"] and st.tasks.seeking()      # the loaded ones meanwhile
        gate.set(); until(lambda: len(st.tasks.rows()) == 41); settle(st)
        assert pill("all") == "41+" and st.tasks.rows()[1]["run_id"] == "p61" and drawn()
        asks = lambda: [p for p in reads if "q=" in p]
        assert len(asks()) == 1; read(); read(); assert len(asks()) == 1, asks()    # nothing changed: not asked again
        view.set_value(view.get_upper()); until(lambda: len(st.tasks.rows()) == 81); settle(st)
        until(lambda: st.tasks.asked is None); view.set_value(view.get_upper())
        until(lambda: len(st.tasks.rows()) == 100); settle(st); assert pill("all") == "100" and at("task:older:more") is None
        assert st.tasks.depth == 40
        # a new task and a deletion are seen by the search too, wherever they are
        runs.insert(1, over("p500", input={"prompt": "fox"})); read(); until(lambda: len(st.tasks.rows()) == 101)
        st.delete_many("tasks", ["p150"], False); until(lambda: st.busy is None)
        until(lambda: len(st.tasks.rows()) == 100, 2); assert all(r["run_id"] != "p150" for r in st.tasks.rows())
        # the filter of the failed goes through all of them as well; what is not over needs no search
        st.tasks.search(q=""); st.tasks.only("failed"); until(lambda: len(st.tasks.rows()) == 4); settle(st)
        assert pill("failed") == "4" and pill("all").endswith("+") and at("task:older:more") is None
        reads.clear(); st.tasks.only("running"); settle(st); assert not [p for p in reads if "failed&" in p] and drawn()
        st.tasks.only("all"); assert pill("all") == "41+" or pill("all") == "42+", pill("all")
        # an answer to the search before is dropped; one that failed comes with a later poll
        st.tasks.search(q="wolf"); settle(st); st.tasks.search(q="p159"); until(lambda: not st.tasks.seeking())
        slow.set(); until(lambda: "wolf" in done); settle(st)
        assert [r["run_id"] for r in st.tasks.rows()] == ["p159"] and not st.tasks.seeking()
        broken.add("runs"); st.tasks.search(q="p158"); until(lambda: st.tasks.asked is None); settle(st)
        assert st.tr("Searching all tasks\u2026") in said() and st.tr("Nothing found.") not in said()
        broken.clear(); read(); until(lambda: st.tasks.rows()); assert st.tasks.rows()[0]["run_id"] == "p158"
        st.tasks.search(q="nobody"); until(lambda: not st.tasks.seeking()); settle(st); assert st.tr("Nothing found.") in said()
        # a server before the search answers with any task: only the ones that match are shown
        broken.add("q"); st.tasks.search(q="p20"); until(lambda: not st.tasks.seeking()); settle(st)
        assert [r["run_id"] for r in st.tasks.rows()] == ["p20"]
        broken.clear(); sent.clear(); st.select("overview"); assert not st.tasks.finds
        st.select("tasks"); until(lambda: not st.tasks.seeking()); settle(st); assert len(st.tasks.rows()) == 1
        st.tasks.search(q=""); runs[:] = [over(f"p{i}") for i in range(40)]; read()
        # the marks and their bar go with the list, and wait for a server that is away
        st.marks.switch("tasks"); st.marks.add_all(); assert st.marks.bar.get_visible()
        whole = dict(st.data)
        st.apply({"status": None}); assert not st.marks.bar.get_visible() and len(st.marks.marked["tasks"]) == 40
        st.apply(whole); assert st.marks.bar.get_visible() and len(st.marks.marked["tasks"]) == 40
        runs.clear(); read(); assert not st.marks.bar.get_visible() and not st.marks.marked["tasks"]
    finally:
        gate.set()
        st.win.close()


def tasks_pick():
    """--ui: a task is marked like a file — its check, Ctrl, Shift, the frame, a click on the empty place,
    Ctrl+A — and no mark makes a card anew or moves one."""
    from gi.repository import Gtk
    import files
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    over = lambda i, s="succeeded", **k: R(i, s, finished_at="2026-01-02T10:00:00Z", **k)
    # on the page: go, a, then the pipeline (b, d and two folded steps), then c and e
    runs = [R("go", "running"), over("a", "failed"), over("b", pipeline_id="p"), over("c"),
            over("s1", pipeline_id="p"), over("s2", pipeline_id="p"),
            over("d", "failed", pipeline_id="p"), over("e", artifacts=[{"artifact_id": "x", "name": "x.zip", "size": 5}])]
    st.apply({"up": True, "status": {}, "devices": {"devices": []}, "runs": {"runs": runs}, "tools": {"tools": []},
              "stats": {}, "station": {}})
    st.win.present(); st.select("tasks"); settle(st)
    page, down, real = st.pages["tasks"], set(), files.held
    files.held = lambda _st, name: name in down
    at = lambda name: next((w for w in found(page, Gtk.Widget) if w.get_name() == name), None)
    marked = lambda: "".join(sorted(st.marks.marked["tasks"]))
    line = lambda i: st.spots["tasks"][i]
    body = lambda i: line(i).get_last_child()
    def press(i, *keys):
        down.update(keys)
        next(c for c in body(i).observe_controllers() if isinstance(c, Gtk.GestureClick)
             and c.get_button() == 1).emit("released", 1, 5, 5)
        down.clear()
    def places():
        return {i: (w, w.compute_bounds(page)[1].get_y(), w.get_height()) for i, w in st.spots["tasks"].items()}
    try:
        assert st.tasks.picks == ["a", "b", "d", "c", "e"] and at("task:p:steps") and at("task:go:check") is None
        was = places()
        press("a"); assert marked() == "" and not st.marks.on["tasks"], "a plain click outside the mode"
        at("task:a:check").set_active(True); settle(st)
        assert marked() == "a" and st.marks.on["tasks"] and st.marks.bar.get_visible() and body("a").has_css_class("picked")
        assert at("task:mode:pick").get_label() == st.tr("Done") and page.has_css_class("picking")
        assert not at("task:a:repeat").is_sensitive() and not at("task:a:menu").is_sensitive()
        st.apply(dict(st.data)); st.render(); settle(st)
        assert places() == was, "a mark moved the page"
        press("c", "SHIFT_MASK"); assert marked() == "abcd", "a span goes as the cards stand"
        press("b"); assert marked() == "acd"
        press("a", "CONTROL_MASK"); press("c"); press("d"); settle(st)
        assert marked() == "" and not st.marks.on["tasks"] and at("task:mode:pick").get_label() == st.tr("Select")
        assert at("task:a:menu").is_sensitive() and at("task:e:menu").get_opacity() == 1 and places() == was
        # the frame, and a click between the cards
        scroll = page.get_ancestor(Gtk.ScrolledWindow)
        drag = next(c for c in scroll.observe_controllers() if isinstance(c, Gtk.GestureDrag)
                    and c.get_propagation_phase() == Gtk.PropagationPhase.CAPTURE and c.get_button() == 1)
        def frame(a, b, *keys):
            """From the middle of one card to the middle of another."""
            (x, y), (x1, y1) = [(r.get_x() + 60, r.get_y() + r.get_height() / 2)
                                for r in (line(i).compute_bounds(scroll)[1] for i in (a, b))]
            down.update(keys); drag.emit("drag-begin", x, y); down.clear()
            drag.emit("drag-update", x1 - x + 30, y1 - y); drag.emit("drag-end", x1 - x + 30, y1 - y)
        frame("a", "b"); assert marked() == "ab" and st.marks.on["tasks"]
        frame("d", "c"); assert marked() == "cd", "a new frame takes the place of the marks"
        frame("a", "a", "SHIFT_MASK"); assert marked() == "acd"
        frame("d", "c", "CONTROL_MASK"); assert marked() == "a"
        r = line("e").compute_bounds(scroll)[1]
        low = r.get_y() + r.get_height()
        def click(x, y): drag.emit("drag-begin", x, y); drag.emit("drag-end", 0, 0)
        go = st.tasks.list.compute_bounds(scroll)[1]
        gone = body("a").compute_bounds(scroll)[1]
        running = next(w for w in found(page, Gtk.Box) if w.has_css_class("card")).compute_bounds(scroll)[1]
        assert abs(running.get_x() - gone.get_x()) < 1, "the cards stand in one column"
        click(running.get_x() + 60, running.get_y() + 9); assert marked() == "a", "a card is no empty place"
        click(60, 30); assert marked() == "a", "the toolbar"
        click(300, low + 6); assert marked() == "" and not st.marks.on["tasks"]
        # Ctrl+A shows the folded steps first: only what is in sight is deleted
        assert st.marks.actions[0].get_enabled() or st.win.get_focus() is not None
        st.marks.add_all(); settle(st)
        assert st.marks.marked["tasks"] == {"a", "b", "c", "d", "e", "s1", "s2"} and at("task:s1:check").get_active()
        at("task:p:steps").emit("clicked"); settle(st)
        assert marked() == "abcde", "a step that was folded again is let go"
        st.marks.unpick(); assert marked() == "" and not at("task:a:check").get_active()
        # "Select" stays without marks and shows the steps itself
        st.marks.switch("tasks"); settle(st)
        assert "s1" in st.tasks.picks and at("task:p:steps") is None
        press("a"); press("a"); assert st.marks.on["tasks"]
        st.marks.unpick()
        # Overview has cards without checks, whatever the mode
        press("a", "CONTROL_MASK"); st.select("overview"); settle(st)
        assert not found(st.pages["overview"], Gtk.CheckButton)
    finally:
        files.held = real
    st.win.close()


def selection_ui():
    """--ui, nothing written anywhere: the selection mode of the three pages. Only tasks over
    for good may be marked, the mode leaves with Escape, "Select all" takes the page on screen,
    the marks survive the pages, the deletion dialog asks first and its cancel
    sends nothing, and a batch that partly fails keeps what failed marked."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Gtk
    import files
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.h = {**st.h, "verso": lambda *a, **k: None}
    called = []
    def never(*a, **k):
        called.append(a)
        raise AssertionError("nothing may be sent before the answer")
    st.h["verso_open"] = never
    st.apply({"up": True, "status": {}, "devices": {"devices": []},
              "runs": {"runs": [R("r1", "running"), R("r2", "queued"),
                                R("r3", "failed"), R("r4", "succeeded")]},
              "tools": {"tools": []}, "stats": {}, "station": {}})
    st.select("tasks")
    assert not st.marks.on["tasks"] and not st.marks.bar.get_visible()
    # the ordinary mode: the checks wait under the pointer
    assert not st.pages["tasks"].has_css_class("picking")
    st.marks.switch("tasks")                       # "Select"
    assert st.marks.on["tasks"] and st.marks.bar.get_visible()
    checks = found(st.pages["tasks"], Gtk.CheckButton)
    assert len(checks) == 2                      # only what is over for good gets a box
    assert not any(c.get_active() for c in checks)
    menus = [w for w in found(st.pages["tasks"], Gtk.MenuButton) if w.get_name().endswith(":menu")]
    assert len(menus) == 2 and not any(w.is_sensitive() or w.get_opacity() for w in menus)      # its delete too
    st.marks.add_all()                          # Ctrl+A
    assert st.marks.marked["tasks"] == {"r3", "r4"}
    assert st.marks.count.get_text() == st.tr("Tasks selected: {n}", n=2), st.marks.count.get_text()
    # the dialog counts the files of the marked tasks only, and never says that they stay and go at once
    runs = [R("r2", "queued"), R("r3", "failed", artifacts=[{"artifact_id": "x1", "size": 1024}]),
            R("r4", "succeeded", artifacts=[{"artifact_id": "x2", "size": 1024}, {"artifact_id": "x3", "size": 0}])]
    st.apply({**st.data, "runs": {"runs": runs}})
    st.marks.marked["tasks"] = {"r4"}
    st.marks.sizes["other"] = 5                        # left by another page
    st.marks.delete_marked()
    stay = st.dialog.get_body()
    st.dialog.get_extra_child().set_active(True)
    goes = st.tr("Gone for good with the history, the hidden files too. Files: {n}{size}. "
                 "Downloads you made stay.", n=2, size=" \u00b7 " + gallery.human(st, 1024))
    assert st.dialog.get_body() == goes and stay not in goes, st.dialog.get_body()
    st.dialog.emit("response", "cancel")
    st.tasks.only("queued")                      # nothing there may be marked: nothing is offered
    assert st.marks.pickable("tasks") == [] and not st.marks.all.get_sensitive()
    st.tasks.only("all")
    st.marks.unpick()                            # Escape
    assert not st.marks.on["tasks"] and st.marks.marked["tasks"] == set()
    assert not st.marks.bar.get_visible()
    st.tasks.only("done")                        # another filter: the marks are let go
    st.select("gallery")
    arts = [{"artifact_id": f"a{i}", "name": f"f{i}.txt", "media_type": "application/zip", "size": 5}
            for i in range(14)]
    st.apply({**st.data, "files": {"files": arts, "total": 14, "total_size": 70, "hidden": False}})
    st.marks.switch("gallery")
    st.marks.add_all()
    assert st.marks.marked["gallery"] == {f"a{i}" for i in range(files.PER_PAGE)}
    st.files.go(1)                               # the next page of files
    assert st.files.page["gallery"] == 1 and not called
    assert st.marks.marked["gallery"] == {f"a{i}" for i in range(files.PER_PAGE)}  # page one keeps its marks
    st.marks.delete_marked()                   # the one dialog of the station
    assert st.dialog is not None
    assert st.dialog.get_extra_child() is None        # a file goes for good, or stays
    st.dialog.emit("response", "cancel")
    assert st.dialog is None and called == []         # cancel sends nothing at all
    assert (st.delete_path("tasks", "r3", False), st.delete_path("tasks", "r3", True),
            st.delete_path("gallery", "a0", False), st.delete_path("gallery", "a0", True)) == (
        "/runs/r3", "/admin/runs/r3/with-files", "/admin/gallery/a0", "/artifacts/a0")
    assert st.delete_path("tasks", "a b", False) == "/runs/a%20b"     # an id is quoted
    class Resp:                          # one answer of the server: a code, and nothing else
        def __init__(self, code):
            self.status = code
        def __enter__(self):
            return self
        def __exit__(self, *exc):
            return False
    called = []
    st.h["verso_open"] = lambda path, **kw: (called.append(path),
                                             Resp(500 if path.endswith("a1") else 204))[1]
    ids = sorted(f"a{i}" for i in range(14))
    st.delete_many("gallery", ids, False)      # one worker, the ids one after another
    until(lambda: st.busy is None and st.marks.marked["gallery"] == {"a1"})
    assert called == ["/admin/gallery/" + i for i in ids], called
    assert st.note_label.get_text() == st.tr("Deleted {ok} \u00b7 failed {bad}", ok=13, bad=1)
    called = []
    st.delete_many("tasks", ["r3"], True)      # checked: the files go with the record
    until(lambda: st.busy is None)
    # the mode was left before this, so nothing is marked; what went must not come back
    assert called == ["/admin/runs/r3/with-files"] and "r3" not in st.marks.marked["tasks"], called
    # the hidden page restores instead of deleting, and says the disk keeps its files
    st.select("hidden")
    st.apply({**st.data, "files": {"files": [{"artifact_id": "h1", "name": "h.txt",
                                              "media_type": "text/plain", "size": 5}],
                                   "total": 1, "total_size": 5, "hidden": True}})
    st.marks.switch("hidden")
    st.marks.add_all()
    st.marks.delete_marked()
    box = st.dialog.get_extra_child()
    assert box is None, "from the Hidden page there is no box: only the disk"
    st.dialog.emit("response", "cancel")
    called = []
    st.delete_many("gallery", ["h1"], True, undoable=False)   # the permanent delete of a hidden file
    until(lambda: st.busy is None)
    assert called == ["/artifacts/h1"], called

def storage_ui():
    """--ui: the Storage page over a mock summary — a category leads into Files, a longer span goes
    at once, a shorter one asks with the server's own count, and a no puts the old one back."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Adw, Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.apply({"status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
              "station": {}, "devices": {"devices": []}, "oldest": time.time() * 1000,
              "history": {"policy": {"requests": True, "perf": True, "switches": True,
                                     "journal_days": 45, "task_days": 0, "file_days": 14},
                          "requests_available": True, "perf_every": 60},
              "storage": {"files": 4, "bytes": 4096, "hidden_files": 1, "hidden_bytes": 10, "free_bytes": 2 ** 41,
                          "categories": [{"kind": "image", "bytes": 1000}, {"kind": "video", "bytes": 3096},
                                         {"kind": "audio", "bytes": 0}],
                          "purge": {"file_days": 14, "files": 0, "bytes": 0, "blocked": False}}})
    st.select("storage")
    page = st.pages["storage"]
    def rows(): return [r.get_title() for r in found(page, Adw.ActionRow)]
    assert rows()[:3] == [st.tr("Video"), st.tr("Images"), st.tr("Hidden")], rows()   # the biggest first
    assert any(r.startswith(st.tr("The first files go on {day}", day="")) for r in rows()), rows()
    assert any(gallery.human(st, 2 * 2 ** 40) in lab.get_text() for lab in found(page, Gtk.Label))
    def drop(i): return found(page, Gtk.DropDown)[i]
    def text(i): return drop(i).get_selected_item().get_string()
    def pick(i, days):
        d = drop(i)
        want = storage.span_text(st, days)
        d.set_selected(next(n for n in range(d.get_model().get_n_items()) if d.get_model().get_string(n) == want))
    import storage
    assert [text(i) for i in range(3)] == [storage.span_text(st, d) for d in (14, 0, 45)]   # a number of one's own too
    sent, asked = [], []
    st.admin_call = lambda path, method, body=None, ok="", done="", undo=None: sent.append((path, body))
    st.confirm = lambda body, yes, danger=False, heading="", agree="", on_no=None: asked.append((body, danger, yes, on_no))
    st.storage_preview = lambda days, use: use({"files": 3, "bytes": 2048} if days == 7 else {})
    policy = st.data["history"]["policy"]
    pick(0, 30)                                   # longer: no question
    until(lambda: sent)
    assert not asked and sent == [("/admin/history", {**policy, "file_days": 30})], sent
    pick(0, 7)                                    # shorter: the count first
    assert len(asked) == 1 and asked[0][1] and gallery.human(st, 2048) in asked[0][0] and len(sent) == 1, asked
    asked[0][3]()                                 # no
    assert text(0) == storage.span_text(st, 30) and st.policy("history")["file_days"] == 30
    pick(0, 1)
    assert st.tr("The station does not answer; the estimate is unknown.") in asked[1][0]
    pick(1, 90)                                   # forever to ninety days trims as well
    assert asked[2][1] and len(sent) == 1
    asked[2][2]()                                 # yes
    until(lambda: len(sent) == 2)
    assert sent[1][1] == {**policy, "file_days": 30, "task_days": 90}, sent
    st.files.q = "old search"
    next(r for r in found(page, Adw.ActionRow) if r.get_title() == st.tr("Video")).activate()
    assert st.selected == "gallery" and st.files.type == "video" and st.files.q == ""


def permissions_ui():
    """--ui: a device with one scoped grant — the switches open with exactly that, the broad grant
    beside it left alone, and saving keeps the scoped one. A level sets its switches, power over the
    station is asked for with what changes, and anything less goes at once."""
    from gi.repository import Adw, Gtk
    import devices
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    asked, sent = [], []
    st.confirm = lambda body, yes, danger=False, **kw: asked.append((body, danger, yes))
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    st.data["tools"] = {"tools": [{"tool_id": t, "title": t.upper(), "summary": "s"} for t in ("a/one", "a/two")]}
    def opened(have):
        devices.permissions(st, {"device_id": "d9", "name": "Scoped", "permissions": have})
        top = st.dialog.get_child()
        return ({r.get_tooltip_text(): r for r in found(top, Adw.SwitchRow)}, found(top, Adw.ToggleGroup)[0],
                next(b for b in found(top, Gtk.Button) if b.get_label() == st.tr("Save")),
                next(c for c in found(top, Adw.ComboRow)))
    path = "/admin/devices/d9"
    def saved(save):
        """What Save sends, the dialog closed."""
        save.emit("clicked")
        until(lambda: st.dialog is None)
        return sorted(sent.pop()[2]["permissions"]) if sent else None
    # a tool that is not installed any more is kept, the ones that are stand beside it unmarked
    by_id, levels, save, which = opened(["tools.run:test/x", "chat"])
    assert by_id["tools.run:test/x"].get_active() and not by_id["tools.run:a/one"].get_active()
    assert by_id["tools.run:a/one"].get_title() == "A/ONE" and which.get_selected() == 2
    assert levels.get_active_name() == "custom" and not save.get_sensitive()      # nothing to save yet
    by_id["stats"].set_active(True); by_id["stats"].set_active(False)
    assert not save.get_sensitive()                                              # back to what it was
    by_id["stats"].set_active(True)
    assert saved(save) == ["chat", "stats", "tools.run:test/x"] and asked == []
    # from every tool to all but one, and back by a level
    by_id, levels, save, which = opened(list(devices.USE))
    group = by_id["tools.run:a/one"].get_ancestor(Adw.PreferencesGroup)
    assert levels.get_active_name() == "usual" and not group.get_visible()
    which.set_selected(2)
    assert group.get_visible() and by_id["tools.run:a/two"].get_active() and levels.get_active_name() == "custom"
    by_id["tools.run:a/two"].set_active(False)
    levels.set_active_name("usual")
    assert which.get_selected() == 0 and not group.get_visible() and not save.get_sensitive()
    which.set_selected(2)
    assert saved(save) == ["chat", "runs.all", "stats", "tools.run:a/one"] and asked == []
    # power over the station is asked for, with what changes
    by_id, levels, save, which = opened(["tools.run:test/x", "chat"])
    levels.set_active_name("full")
    assert which.get_selected() == 0 and all(by_id[g].get_active() for g in devices.LEVELS["full"][1:])
    assert not by_id[devices.TRUST].get_active()
    by_id["stats"].set_active(False)
    assert levels.get_active_name() == "custom"
    levels.set_active_name("full")
    assert saved(save) is None and len(asked) == 1 and asked[0][1]
    added, removed = asked[0][0].split(st.tr("Removed:"))
    assert st.tr("Control the station") in added and st.tr("Chat") not in added and "test/x" in removed
    asked[0][2]()
    assert sent[0][:2] == (path, "PATCH") and sorted(sent[0][2]["permissions"]) == sorted(devices.LEVELS["full"])


def insights_math():
    """The pure half of Statistics: what is counted, over what, and the bars of days and hours."""
    import insights
    ok = lambda ms, **kw: {"outcome": "ok", "duration_ms": ms, **kw}
    s = insights.summary([ok(1000, prompt_tokens=10, completion_tokens=5), ok(3000), {"outcome": "error", "duration_ms": 1},
                          {"outcome": "cancelled", "duration_ms": 90000}])
    assert (s["all"], s["done"], s["cancelled"], s["error"]) == (4, 2, 1, 1) and s["median"] == 2.0, s
    assert (s["counted"], s["in"], s["out"], s["slow"]) == (1, 10, 5, None), s
    assert insights.summary([])["median"] is None
    # a stop and a refusal are no start, whatever they took
    n = insights.engine_numbers([ok(10000, kind="start"), ok(20000, kind="start"), ok(100, kind="stop"),
                                 {"kind": "start", "outcome": "refused", "duration_ms": 1}, {"kind": "action", "outcome": "failed"}])
    assert n == {"starts": 2, "average": 15.0, "failed": 1, "refused": 1}, n
    # every row is in the split: the names, the rest of them, the nameless
    rows = [{"model": f"m{i}"} for i in range(8) for _ in range(9 - i)] + [{}]
    named, others, nameless = insights.split(rows, "model")
    assert len(named) == insights.TOP and nameless == 1 and sum(c for _, c in named) + others + nameless == len(rows)
    assert insights.split([{"model": f"m{i}"} for i in range(6)], "model")[1] == 0      # one more is told by name
    # the speed is of all tokens over all the time; what tells nothing is out, and an older record harms nothing
    said = lambda hour, read, wrote, model="m": {"model": model, "created_at": f"2026-01-01T{hour:02}:00:00Z", "outcome": "ok",
                                                 "read_tokens": read[0], "read_ms": read[1], "generated_tokens": wrote[0], "generated_ms": wrote[1]}
    rows = [said(1, (4000, 2000.0), (100, 1000.0)), said(2, (100, 900.0), (900, 9000.0)), said(5, (None, None), (300, 2000.0)),
            said(6, (0, 5.0), (3, 0.0)), {"model": "old", "outcome": "ok"}, said(3, (3000, 1000.0), (5, 1.0), "n")]
    at = "2026-01-01T04:00:00Z"
    got = insights.speeds(rows, ["2026-01-01T07:00:00Z", at])
    assert [m[0] for m in got] == ["m", "n"] and got[0][1] == {"read": 2000.0, "generated": 1300 / 12, "count": 3}, got
    assert got[0][2][0] == at and (got[0][2][1]["generated"], got[0][2][2]["generated"]) == (100.0, 150.0), got
    assert got[1][1] == {"read": 3000.0, "generated": None, "count": 1} and got[1][2] is None, got
    assert insights.speeds([{"model": "old"}]) == [] == insights.speeds([])
    now = time.time()
    stamp = lambda t: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t))
    for period, back in (("24 hours", 23 * 3600), ("7 days", 6 * 86400), ("30 days", 29 * 86400)):
        bins = insights.buckets([{"created_at": stamp(now - 1), "outcome": "ok"},
                                 {"created_at": stamp(now - back), "outcome": "error"}, {"created_at": "never"}], period, now)
        assert sum(n["done"] for _, n in bins) == 1 == sum(n["error"] for _, n in bins), (period, bins)
        assert bins[-1][0] <= now and bins[0][0] <= now - back, period
    both = insights.log_rows([{"created_at": "2026-01-01T10:00:00Z", "outcome": "ok"}],
                             [{"at": "2026-01-01T11:00:00Z", "outcome": "failed"}, {"at": "2026-01-01T09:00:00Z", "outcome": "refused"}], "all")
    assert [r for r, _ in both] == [False, True, False]
    assert len(insights.log_rows([], [r for q, r in both if not q], "errors")) == 1      # a refusal is no error
    class Words:
        language, tr = "ru", staticmethod(lambda text, **kw: text.format(**kw))
    assert gallery.human(Words, 1536) == "1,5 KiB" and gallery.human(Words, 5) == "5 B" and gallery.human(Words, None) == "\u2014"
    assert insights.number(Words, 1234.5, 1) == "1\u202f234,5" and insights.number(Words, None) == "\u2014"
    assert [insights.duration(Words, v) for v in (0, 5.42, 71, 31000)] == ["< 0,1 s", "5,4 s", "1,2 min", "8,6 h"]
    got = journals.readings({"samples": [{"at": "b", "cpu": 10}, {"at": "a", "cpu": 30, "watts": None}], "truncated": True})
    assert got["cpu"] == (20, 30) and got["watts"] is None and got["since"] == "a" and got["count"] == 2 and got["truncated"]


def insights_ui():
    """--ui: the statistics page over a mock history — the token totals of the journal are on
    screen — and the retention rows, which send nothing until the question is answered yes."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Adw, Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    st.apply({"status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
              "station": {}, "devices": {"devices": []}, "history": HISTORY,
              "requests": REQUESTS, "perf": PERF, "switches": SWITCHES})
    st.win.set_default_size(640, 600)
    st.win.present()
    settle(st)
    st.select("statistics")
    settle(st)
    import insights
    def texts(): return [t for l in found(st.pages["statistics"], Gtk.Label) for t in l.get_text().split("\n")]
    def on_page(text): return any(text in t for t in texts())
    num = lambda v, d=0: insights.number(st, v, d)
    for want in ("2", "1", num(2272), insights.duration(st, 4.21), insights.duration(st, 8.3)):
        assert want in texts(), (want, texts())
    for want in (num(1920), num(352), st.tr("Not identified"), num(66) + "\u00a0%", num(10, 1), num(151)):
        assert on_page(want) or st.journals.by == "model" and want == st.tr("Not identified"), (want, texts())
    st.journals.choose(by="client"); settle(st)
    assert {"opencode", st.tr("Not identified")} <= set(texts()) and "?" not in texts(), texts()
    bars = found(st.pages["statistics"], Gtk.ProgressBar)
    assert len(bars) == 2 and all(b.get_fraction() == 0.5 for b in bars), bars
    # the speed: nothing told at first, then the numbers, and what an update of the chat engine changed
    assert st.tr("No answer in this period has told its speed") in texts(), texts()
    quick = [{**r, "read_tokens": 3000, "read_ms": 1500.0, "generated_tokens": 200, "generated_ms": ms}
             for r, ms in zip(REQUESTS["requests"], (2000.0, 1000.0))]
    st.apply({**st.data, "requests": {"requests": quick + REQUESTS["requests"][:1]},
              "station": {"engines": [{"engine_id": "E1", "kind": "chat", "title": "E1"}]},
              "switches": {"switches": [{"at": "2024-05-17T09:16:00Z", "kind": "update", "target": "E1", "outcome": "ok"}]}}); settle(st)
    assert {num(2000), num(200000 / 1500)} <= set(texts()) and on_page(st.tr("generation {a} → {b}", a=num(100), b=num(200))), texts()
    assert st.tr("Speed is known for {n} of {total} requests of the period", n="2", total="3") in texts(), texts()
    st.apply({**st.data, "requests": REQUESTS, "switches": SWITCHES, "station": {}}); settle(st)
    # only the errors, and why; the filter is one of the page, so a redraw keeps it and the keyboard
    st.apply({**st.data, "switches": {"switches": SWITCHES["switches"] + [
        {"at": "2024-05-17T09:01:00Z", "kind": "start", "target": "E9", "outcome": "failed", "detail": "no such preset"}]}})
    st.journals.choose(only="errors"); settle(st)
    assert on_page("no such preset") and st.tr("{name}: start", name="E9") in texts(), texts()
    group = [g for g in found(st.pages["statistics"], Adw.ToggleGroup) if g.get_name() == "go:segments:Period"]
    assert len(group) == 1 and group[0].child_focus(Gtk.DirectionType.TAB_FORWARD)
    st.apply({**st.data, "requests": {"requests": list(REQUESTS["requests"])}}); settle(st)
    assert st.focus_name(st.pages["statistics"]) == "go:segments:Period", "the keyboard lost its place"
    st.journals.choose(only="all", by="model")
    # a read that failed is said, with the way to repeat it; it is not a journal this station lacks
    kept = dict(st.data)
    st.data.pop("switches"); st.apply({**st.data, "journals_failed": ["switches"]}); settle(st)
    assert st.tr("This journal could not be read") in texts(), texts()
    assert any(b.get_name() == "go:again" for b in found(st.pages["statistics"], Gtk.Button))
    st.apply({**kept, "journals_failed": []}); settle(st)
    assert st.tr("This journal could not be read") not in texts()
    pills = [b for b in found(st.pages["statistics"], Gtk.ToggleButton)
             if b.get_label() in [st.tr(n) for n, _ in journals.PERIODS]]
    assert [b.get_label() for b in pills] == [st.tr(n) for n, _ in journals.PERIODS], pills
    assert [b.get_active() for b in pills] == [True, False, False], pills   # 24 hours by default
    pills[1].emit("clicked")                             # another span: read again at once
    settle(st)
    assert st.journals.period == "7 days", st.journals.period
    assert [b for b in found(st.pages["statistics"], Gtk.ToggleButton)
            if b.get_label() == st.tr("7 days")][0].get_active()
    st.journals.set_period("24 hours")                            # back for what follows
    settle(st)
    assert st.pages["statistics"].get_allocated_width() <= 640
    # a very long model name goes on in the next line of its row and never widens the window
    st.apply({**st.data, "requests": {"requests": [
        {"created_at": "2024-05-17T09:30:00Z", "model": "m" * 80, "outcome": "ok",
         "prompt_tokens": 10, "completion_tokens": 2, "duration_ms": 1200}]}})
    settle(st)
    labs = found(st.pages["statistics"], Gtk.Label)
    longs = [l for l in labs if l.get_text() == "m" * 80]
    assert longs, [l.get_text() for l in labs]
    room = st.pages["statistics"].get_allocated_width()
    for l in longs:
        assert l.get_wrap() and l.get_allocated_width() <= room
    assert st.pages["statistics"].get_allocated_width() <= 640
    # the cap cut the period short: the page says how much is counted, and from when
    st.apply({**st.data, "requests": {**REQUESTS, "truncated": True}})
    settle(st)
    since = st.h["when"](REQUESTS["requests"][-1]["created_at"], time.time())
    assert st.tr("Only the latest {count} entries, since {when}", count="2", when=since) in texts(), texts()
    st.win.set_default_size(1900, 900); until(lambda: width_ok(st, 1900)); settle(st)
    page = st.pages["statistics"]
    lists = [g.compute_bounds(page)[1] for g in found(page, Adw.PreferencesGroup)]
    assert len(lists) > 4 and len({b.get_x() for b in lists}) == 1, "one list under another, as on the other pages"
    assert max(b.get_width() for b in lists) > 1500, "the lists take the width of the window"
    st.win.set_default_size(640, 600); until(lambda: width_ok(st, 640)); settle(st)
    # off: what is already kept is still shown, and plainly said to be partial
    st.apply({**st.data, "history": {**HISTORY, "policy": {**HISTORY["policy"],
                                                          "requests": False}}})
    settle(st)
    assert on_page(st.tr("Not recorded now: {names}. What is already kept is shown.", names=st.tr("Requests"))), texts()
    # every journal empty: each one says so, the newest list stays empty, no bar is drawn
    st.apply({**st.data, "history": HISTORY, "requests": {"requests": []},
              "perf": journals.readings({"samples": []}), "switches": {"switches": []}})
    settle(st)
    for want in ("No requests in this period", "No samples in this period", "No switches in this period",
                 "No records in this period"):
        assert st.tr(want) in texts(), (want, texts())
    assert not found(st.pages["statistics"], Gtk.ProgressBar)
    st.select("settings"); st.set_section("Monitoring")
    # the retention horizons are no longer here: the Storage page owns them, and the journals
    # keep whatever they were set to when their flags are saved
    assert not found(st.pages["settings"], Adw.SpinRow), "the horizons moved to Storage"
    rows = []
    walk(st.pages["settings"], Adw.SwitchRow, rows)
    keep = [r for r in rows if r.get_title() == st.tr("Record requests")]
    assert len(keep) == 1 and keep[0].get_active()
    keep[0].set_active(False)
    sent = []
    st.admin_call = lambda path, method, body=None, ok="", done="", undo=None: sent.append((path, method, body))
    until(lambda: sent)         # by itself: there is no Save here
    assert sent == [("/admin/history", "PATCH",
                     {"journal_days": 30, "task_days": 0, "file_days": 0,
                      "requests": False, "perf": True, "switches": True})], sent
    import insights
    # off: what is already recorded is asked about, and closing the question keeps it
    asked, st.confirm = [], lambda body, on_yes, **kw: asked.append((body, on_yes, kw))
    for key, title in (("perf", "Record performance"), ("switches", "Record engine switches")):
        flag = next(r for r in found(st.pages["settings"], Adw.SwitchRow) if r.get_title() == st.tr(title))
        flag.set_active(False)
        assert len(asked) == 1 and st.tr(insights.JOURNAL_TITLES[key]) in asked[0][0], asked
        assert asked[0][2]["refuse"] == "Keep records" and asked[0][2]["danger"]
        flag.set_active(True)
        assert len(asked) == 1, "turning a journal on asks nothing"
        asked.clear()


def journal_clear():
    """No GTK: the records go only after the setting has, only if the station took it, and the note
    says how many; what was read before is not shown any more."""
    class Clock:
        ticks = []
        timeout_add = staticmethod(lambda ms, fn: Clock.ticks.append(fn))
    st, sent, notes = station.Station(ui=False), [], []
    st.GLib, st.note = Clock, notes.append
    st.files.read = lambda fresh=False: None
    st.read_soon = st.redraw_open = lambda: None
    st.alarm = lambda text: None
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body, done))
    st.data = {"history": {"policy": {"perf": True}}, "perf": {"samples": [{"cpu": 1}]}, "journals_for": "24 hours"}
    st.journals.last = ("statistics", "24 hours")
    st.drafts["history"], st.saving["history"] = {"perf": False}, 1
    st.journals.clear("perf")
    tick = Clock.ticks.pop()
    assert tick() and not sent, "the setting is not sent yet"
    st.saving.clear(); st.busy = True
    assert tick() and not sent, "the setting is on its way"
    st.busy, st.pending_undo = None, None
    assert not tick() and [s[:3] for s in sent] == [("/admin/history/clear", "POST", {"journals": ["perf"]})], sent
    st.admin_done(200, {"deleted": {"perf": 3}}, sent[0][3])
    assert notes == [st.tr("Records deleted: {count}", count=3)], notes
    assert "perf" not in st.data and st.journals.last is None
    sent.clear(); st.busy = True
    st.journals.clear("perf"); tick = Clock.ticks.pop()
    st.admin_done(500, {}, "")                  # the station refused: the journal is still on
    assert not tick() and not sent, sent


def updates_ui():
    """--ui: an updatable engine shows its version and a found update, the buttons post to the
    station; the update policy on the settings page is sent as it is changed."""
    import gi
    gi.require_version("Gtk", "4.0"); gi.require_version("Adw", "1")
    from gi.repository import Adw, Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    engine = {"engine_id": "chat", "title": "Chat", "kind": "chat", "state": "running", "presets": [],
              "update": {"current": "1.4.0", "available": "1.5.0", "checked_at": "2026-12-21T09:00:00Z"}}
    plain = {"engine_id": "img", "title": "Images", "kind": "images", "state": "stopped", "presets": []}
    st.apply({"status": {}, "stats": {}, "runs": {"runs": []}, "tools": {"tools": []},
              "station": {"engines": [engine, plain]}, "devices": {"devices": []}, "history": HISTORY,
              "updates": {"auto": False, "check_hours": 6, "idle_minutes": 30}})
    st.win.set_default_size(640, 600)
    st.win.present()
    settle(st)
    st.select("engines")
    settle(st)
    texts = [l.get_text() for l in found(st.pages["engines"], Gtk.Label)]
    assert {st.tr("Version {v}", v="1.4.0"), st.tr("Update available: {v}", v="1.5.0")} <= set(texts), texts
    buttons = {}
    for b in found(st.pages["engines"], Gtk.Button):
        buttons.setdefault(b.get_label() or b.get_tooltip_text(), []).append(b)
    assert len(buttons[st.tr("Check for updates")]) == 1, "only the updatable engine has the buttons"
    posted = []
    st.post = lambda path, body=None, ok=None: posted.append((path, body))
    buttons[st.tr("Update")][0].emit("clicked")
    buttons[st.tr("Check for updates")][0].emit("clicked")
    assert posted == [("/station/engines/chat/update", {}), ("/station/engines/chat/update-check", {})], posted
    st.select("settings"); st.set_section("Engines")
    settle(st)
    rows = []
    walk(st.pages["settings"], Adw.SwitchRow, rows)
    auto = [r for r in rows if r.get_title() == st.tr("Update engines automatically")]
    assert len(auto) == 1 and not auto[0].get_active()
    auto[0].set_active(True)
    spins = []
    walk(st.pages["settings"], Adw.SpinRow, spins)
    hours = [r for r in spins if r.get_title() == st.tr("Check for updates (hours)")]
    assert len(hours) == 1 and hours[0].get_value() == 6
    sent = []
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    hours[0].get_adjustment().set_value(12)
    until(lambda: sent)
    assert sent == [("/admin/updates", "PATCH", {"auto": True, "check_hours": 12, "idle_minutes": 30})], sent


def language_switch():
    """--ui: switching the language relabels the window at once and keeps nothing — this window
    has its own settings, and only a temporary folder is ever pointed at."""
    import tempfile
    picked = []
    def never(*a, **k):
        raise AssertionError("a request went out")
    helpers = {"tr": lambda text, **kw: text.format(**kw) if kw else text,
               "set_language": picked.append, "engine_lines": lambda st: [],
               "when": lambda stamp, now: "", "WAITS": {}, "verso": never,
               "verso_post": never, "verso_open": never}
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    old = os.environ.get("XDG_CONFIG_HOME")
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["XDG_CONFIG_HOME"] = tmp
        try:
            st = Mock(application(), ui=True, helpers=helpers)
            assert st.prefs is False and picked == ["ru"]         # nothing of its own is kept
            st.set_language("en")
            assert st.language == "en" and picked == ["ru", "en"]
            assert st.win.get_title() == "Verso Station"
            assert st.side_labels["settings"].get_text() == "Settings"
            assert st.side_buttons["settings"].get_tooltip_text() == "Settings"
            st.set_language("de")                                 # unknown: refused
            assert st.language == "en" and picked == ["ru", "en"]
            assert not os.path.exists(station.config_dir())       # no user file read or made
        finally:
            if old is None:
                os.environ.pop("XDG_CONFIG_HOME", None)
            else:
                os.environ["XDG_CONFIG_HOME"] = old


def tools_ui():
    """Tools: a switch and the version are sent at once, a no puts them back, the engine is a way to its page,
    and the settings are a form of the tool's schema that sends only what was changed."""
    import io
    import json
    import re
    from gi.repository import Adw, Gtk
    import tools
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    T, page = st.tr, st.pages["tools"]
    draw = {"tool_id": "v/draw", "active_version": "1.0.0", "versions": ["1.0.0", "1.1.0"], "title": "Draw",
            "summary": "Makes {pictures} <b>", "engine": "images", "has_settings": True}
    hear = {"tool_id": "v/hear", "active_version": None, "versions": ["1.0.0"], "title": "Hear", "summary": "s",
            "unavailable_reason": "the setting model is not set", "has_settings": True}
    view = {"tool_id": "v/draw", "name": "draw", "group": "images", "default": True, "visible": True}
    comfy = {"engine_id": "comfyui", "title": "ComfyUI", "kind": "images", "state": "stopped", "presets": []}
    def show(**kw):
        st.apply({"status": {}, "stats": {}, "runs": {"runs": []}, "devices": {"devices": []},
                  "tools": {"tools": [{"tool_id": "v/draw", "title": "Draw", "engine": "images"}]},
                  "station": {"controllable": True, "engines": [comfy], "actions": []},
                  "installed": [draw, hear], "llm": [view], **kw})
        settle(st, 5)
    st.win.present()
    st.apply({"status": {}, "stats": {}, "station": {}, "installed_error": True})
    st.select("tools")
    texts = lambda: [l.get_text() for l in found(page, Gtk.Label)]
    assert T("The list of tools could not be read") in texts()
    show(installed=[])
    assert found(page, Adw.StatusPage)
    show()
    def row(title): return next(r for r in found(page, Adw.ExpanderRow) if r.get_title() == title)
    def inside(title, kind=Adw.ActionRow):
        row(title).set_expanded(True)       # what is inside is made when it is opened
        return {r.get_title(): r for r in found(row(title), kind) if r.get_title() != title}
    switch = lambda title: next(w for w in found(row(title), Gtk.Switch) if (w.get_name() or "").endswith(":on"))
    assert [g.get_title() for g in found(page, Adw.PreferencesGroup)] == [T("Turned on"), T("Turned off")]
    assert row("Draw").get_subtitle() == "Makes {pictures} <b>"
    assert "the setting model is not set" in row("Hear").get_subtitle() and not switch("Hear").get_active()
    assert set(inside("Hear")) == {T("Settings"), T("Version"), T("Remove from the station")}      # nothing for models while it is off
    assert not [r for r in found(row("Draw"), Adw.ActionRow) if r.get_title() == T("Version")]     # closed: not made yet
    # what an open row shows follows a poll in place
    row("Draw").set_expanded(True)
    kept = row("Draw")
    assert inside("Draw")[T("Engine")].get_subtitle() == f"ComfyUI \u00b7 {T('Stopped now')}"
    show(station={"controllable": True, "engines": [{**comfy, "state": "running"}], "actions": []})
    assert row("Draw") is kept and inside("Draw")[T("Engine")].get_subtitle() == f"ComfyUI \u00b7 {T('Up and running')}"
    show(station={"controllable": True, "engines": [], "actions": []})
    assert inside("Draw")[T("Engine")].get_subtitle() == T("This station has no such engine: {name}", name="images")
    show()
    sent = []
    st.admin_call = lambda path, method, body=None, ok="", done="": sent.append((path, method, body))
    switch("Draw").set_active(False)
    assert sent.pop() == ("/admin/tools/v/draw/deactivate", "POST", None)
    st.redraw_open()                    # a redraw keeps the row open and the control where the station has it
    assert row("Draw").get_expanded() and switch("Draw").get_active()
    switch("Hear").set_active(True)
    assert sent.pop() == ("/admin/tools/v/hear/activate", "POST", {"version": "1.0.0"})
    version = inside("Draw", Adw.ComboRow)[T("Version")]
    assert T("a newer version is installed: {v}", v="1.1.0") in version.get_subtitle() and version.get_selected() == 1
    version.set_selected(0)
    assert sent.pop() == ("/admin/tools/v/draw/activate", "POST", {"version": "1.1.0"})
    models = inside("Draw", Adw.SwitchRow)[T("Available to models")]
    assert "draw \u00b7 " in models.get_subtitle()
    models.set_active(False)
    assert sent.pop() == ("/admin/tools/v/draw/llm", "PATCH", {"visible": False})
    back = lambda: [b for b in found(page, Gtk.Button) if b.get_icon_name() == tools.BACK]
    assert not back()
    show(llm=[{**view, "visible": False}])
    back()[0].emit("clicked")
    assert sent.pop() == ("/admin/tools/v/draw/llm", "PATCH", {"visible": None})
    # a removal is asked about first; a tool with tasks under way is told in plain words
    asked = []
    st.confirm = lambda body, yes, danger=False, heading="", agree="", **kw: asked.append((heading, danger, yes))
    inside("Hear")[T("Remove from the station")].emit("activated")
    assert not sent and asked[0][:2] == (T("Remove {tool}?", tool="Hear"), True)
    asked[0][2]()
    assert sent.pop() == ("/admin/tools/v/hear", "DELETE", None)
    del st.confirm
    # an installation goes through the CLI; the new tool is not turned on by itself
    ran, toasts, results = [], [], [(1, "", 'warning: not signed\n{"error":{"exit_code":2,"message":"no verso.json"}}'),
                                    (0, '{"tool_id": "v/hear", "version": "1.0.0"}', ""),
                                    (0, '{"tool_id": "v/draw", "version": "1.0.0"}', "")]

    def run(args, **kw):
        ran.append((args[1:], kw["env"].get("VERSO_CONFIG")))
        return tools.subprocess.CompletedProcess(args, *results.pop(0))
    keep, st.toast = tools.subprocess, lambda text, label=None, cb=None: toasts.append((text, label, cb))

    class Fake:
        CompletedProcess, SubprocessError, run = keep.CompletedProcess, keep.SubprocessError, None
    Fake.run = staticmethod(run)
    tools.subprocess = Fake
    assert T("Install tool\u2026") in [b.get_label() for b in found(page, Gtk.Button)]
    tools.install(st, "/x")
    until(lambda: st.busy is None)
    said = st.win.get_visible_dialog()
    assert ran == [(["--json", "tools", "install", "--", "/x"], "/nonexistent")] and said.get_body() == "no verso.json"
    assert tools.refusal("plain\nwords") == "words" and tools.refusal("") == ""
    said.force_close()
    tools.install(st, "/x"); until(lambda: st.busy is None)
    assert toasts[-1][1] == "Turn on" and not sent
    toasts[-1][2]()
    assert sent.pop() == ("/admin/tools/v/hear/activate", "POST", {"version": "1.0.0"})
    tools.install(st, "/x"); until(lambda: st.busy is None)
    assert toasts[-1][1] is None                    # that very version is on already
    tools.subprocess = keep
    del st.toast
    # the refusal of the station is told as it is, not as a busy pipeline
    del st.admin_call
    switch("Hear").set_active(True) if not st.busy else None
    until(lambda: st.busy is None)
    alarms = []
    st.alarm = alarms.append
    st.admin_done(409, {"code": "tool_unavailable", "detail": "no model"}, "")
    st.admin_done(409, {"code": "tool_in_use", "detail": "x"}, "")
    assert alarms.pop() == "This tool has unfinished tasks: wait for them or stop them, then remove it."
    assert alarms == [T("Failed: {error}", error="no model")] and not switch("Hear").get_active()
    del st.alarm
    show()
    inside("Draw")[T("Engine")].emit("activated")
    assert st.selected == "engines"
    assert T("Needed for: {names}", names="Draw") in [t for l in found(st.pages["engines"], Gtk.Label) for t in l.get_text().split("\n")]
    # opened again: the same rows, with what came meanwhile; a change refused meanwhile is put back
    kept = row("Draw")
    show(station={"controllable": True, "engines": [{**comfy, "state": "running"}], "actions": []})
    st.select("tools")
    assert row("Draw") is kept and inside("Draw")[T("Engine")].get_subtitle() == f"ComfyUI \u00b7 {T('Up and running')}"
    st.admin_call = lambda *a, **kw: None
    switch("Draw").set_active(False); st.select("engines")
    del st.admin_call
    st.admin_done(500, {}, ""); st.select("tools")
    assert switch("Draw").get_active()
    show()
    # the settings
    schema = {"required": ["model"], "x-verso-order": ["model", "steps", "gpu", "mode"], "properties": {
        "model": {"type": "string", "format": "path", "title": "Model"},
        "steps": {"type": "integer", "default": 8, "minimum": 1, "maximum": 50.0},
        "gpu": {"type": "boolean", "default": True}, "mode": {"type": "string", "enum": ["a", "b"], "default": "a"}}}
    answers, calls = [(200, {"schema": schema, "values": {"steps": 20}, "error": "the setting model is not set"})], []

    def verso_open(path, method="GET", body=None, admin=False, timeout=0):
        calls.append((method, path, body))
        code, answer = answers.pop(0)
        raw = io.BytesIO(json.dumps(answer).encode())
        if code >= 400:
            raise urllib.error.HTTPError(path, code, "", {}, raw)
        raw.status = code
        return raw
    st.h, dialogs, real = dict(st.h, verso_open=verso_open), [], tools.SettingsDialog
    tools.SettingsDialog = lambda *a: dialogs.append(real(*a))
    inside("Hear")[T("Settings")].emit("activated")
    until(lambda: dialogs)
    tools.SettingsDialog = real
    d = dialogs[0]
    f = lambda name: d.rows[name][0]
    assert calls == [("GET", "/admin/tools/v/hear/settings", None)] and d.wrong.get_revealed()
    assert not d.add.get_sensitive() and f("steps").get_text() == "20" and f("gpu").get_active()
    f("model").set_text("m.bin")
    assert d.add.get_sensitive()
    for name, text, why in (("model", "m.bin", T("must be a full path that starts with /")),
                            ("steps", "many", T("must be a whole number")), ("steps", "0", T("must be at least {v}", v="1")),
                            ("steps", "51", T("must be at most {v}", v="50"))):
        f(name).set_text(text)
        d.send()
        assert d.wrong.get_title().endswith(why) and f(name).has_css_class("error") and len(calls) == 1, d.wrong.get_title()
        f("model").set_text("/m.bin")
    f("steps").set_text("")             # empty: the default again
    f("mode").set_selected(1)
    answers += [(422, {"detail": "model: must be an absolute path"}),
                (200, {"schema": schema, "values": {"model": "/m.bin", "mode": "b"}, "error": "/m.bin does not exist"}),
                (200, {"schema": schema, "values": {"model": "/n.bin", "mode": "b"}, "error": None})]
    d.send(); until(lambda: st.busy is None)
    assert calls[-1] == ("PATCH", "/admin/tools/v/hear/settings", {"values": {"model": "/m.bin", "steps": None, "mode": "b"}})
    assert f("model").has_css_class("error")
    d.send(); until(lambda: st.busy is None)
    assert d.wrong.get_title() == "/m.bin does not exist"       # saved, and still not enough
    f("model").set_text("/n.bin")
    d.send(); until(lambda: st.busy is None)
    assert calls[-1][2] == {"values": {"model": "/n.bin"}} and not answers, calls[-1]
    count = len(calls)
    d.send()                            # nothing changed: nothing is sent
    assert len(calls) == count


def made_at(ago):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - ago))


def estimates_ui():
    """The time left stands beside the state of a task and of a pipeline; a new estimate moves the words, not the page."""
    from gi.repository import Gtk
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    ends = lambda s: {"finishes_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + s))}
    def show(run, waiting, pipeline):
        st.apply({"status": {}, "stats": {}, "station": {}, "devices": {"devices": []}, "tools": {"tools": []},
                  "pipelines": [{"pipeline_id": "p1", "name": "Post", "status": "running", "estimate": pipeline}],
                  "runs": {"runs": [{**R("r2", "queued"), "estimate": waiting},
                                    {**R("r1", "running"), "pipeline_id": "p1", "estimate": run}]}})
        settle(st, 5)
    texts = lambda: [w.get_text() for w in found(st.pages["tasks"], Gtk.Label)]
    said = lambda key, spent: any(st.tr(key, time=spent) in t for t in texts())
    minutes = lambda m: st.tr("{m} min", m=m)
    st.win.present(); st.select("tasks")
    show(ends(300), {"seconds": 120}, {**ends(600), "at_least": True})
    assert said("\u2248 {time} left", minutes(5)) and said("takes \u2248 {time}", minutes(2)), texts()
    assert said("at least {time} left", minutes(10)), texts()
    kept = found(st.pages["tasks"], Gtk.Label)
    show(ends(180), {"seconds": 120}, ends(420))
    assert said("\u2248 {time} left", minutes(3)) and said("\u2248 {time} left", minutes(7)), texts()
    assert found(st.pages["tasks"], Gtk.Label) == kept, "the page was made anew"
    show(None, None, None)
    assert not any("\u2248" in t for t in texts()), texts()
    st.win.destroy()


def pipelines_ui():
    """Ready pipelines: they are listed with their form, started by the id of the template, and on Tasks their
    steps stand together, with one way to cancel all and one consent for all."""
    from gi.repository import Gtk
    import launch
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    T = st.tr
    template = {"template_id": "a/post", "title": "Post", "summary": "{x} <b>", "available": True, "tools": ["t1"],
                "engines": ["chat", "images"], "input_schema": {"required": ["topic"], "properties": {
                    "topic": {"type": "string", "title": "Topic"}, "clip": {"type": "object", "format": "verso-upload"}}}}
    broken = {**template, "template_id": "a/dub", "title": "Dub", "available": False, "unavailable_reason": "no voice"}
    motor = [{"engine_id": i, "title": i.title(), "kind": k, "state": "stopped", "presets": []}
             for i, k in (("llm", "chat"), ("comfy", "images"))]
    tool = {"tool_id": "v/x", "active_version": "1.0.0", "versions": ["1.0.0"], "title": "X", "has_settings": False}
    base = {"status": {}, "stats": {}, "runs": {"runs": []}, "devices": {"devices": []}, "llm": [], "tools": {"tools": []},
            "station": {"controllable": True, "engines": motor, "actions": []}, "installed": [tool]}

    def show(**more):
        st.apply({**base, **more})
        settle(st, 5)
    st.win.present()
    st.select("tools")
    show()
    assert not tools_pipelines(st)                      # a station that declares none shows none
    show(ready=[template, broken, {"title": "no id"}])
    starts = tools_pipelines(st)
    assert {k: b.get_sensitive() for k, b in starts.items()} == {"go:pipeline/a/post:start": True, "go:pipeline/a/dub:start": False}
    show()                                              # a read that did not come takes nothing away
    assert len(tools_pipelines(st)) == 2
    made, real = [], launch.TaskDialog
    launch.TaskDialog = lambda *a: made.append(real(*a))
    posts, toasts, asked = [], [], []
    answers = [(201, {"pipeline_id": "p1"})]
    st.h = {**st.h, "verso_post": lambda path, body, timeout=330, headers=None: posts.append((path, body)) or (
        answers.pop(0) if answers else (200, {}))}
    st.toast = lambda *a: toasts.append(a)
    st.read_soon = lambda: None
    st.confirm = lambda body, yes, *a, **k: asked.append(k) or yes()
    starts["go:pipeline/a/post:start"].emit("clicked"); settle(st, 10)
    d = made[-1]
    assert d.switch.get_title() == T("Switch engines for this pipeline") and not d.switch.get_active()
    assert "Llm, Comfy" in d.switch.get_subtitle() and not d.add.get_sensitive()
    d.rows["topic"][0].view.get_buffer().set_text("{{a fox}}")
    d.send(); until(lambda: toasts)
    assert posts == [("/pipelines", {"template_id": "a/post", "input": {"topic": "{{a fox}}"}})], posts
    assert toasts[0][:2] == (T("{tool}: the pipeline is started", tool="Post"), "Show") and d.closed
    launch.TaskDialog = real

    ended = lambda n: {"finished_at": f"2026-12-01T10:0{n}:00Z", "created_at": "2026-12-01T10:00:00Z"}
    file = {"artifact_id": "f", "name": "a.txt", "size": 1, "media_type": "text/plain"}
    now = [R("s4", "queued", pipeline_id="p1", wait_reason="engine_switch_needed"), R("one", "succeeded", **ended(4)),
           R("s3", "succeeded", pipeline_id="p1", artifacts=[file], **ended(3)),
           R("s2", "succeeded", pipeline_id="p1", **ended(2)), R("s1", "succeeded", pipeline_id="p1", **ended(1)),
           R("q1", "succeeded", pipeline_id="p2", **ended(0))]
    assert [(p, [r["run_id"] for r in s]) for p, s in tasks.gathered(now)] == [
        ("p1", ["s4", "s3", "s2", "s1"]), (None, ["one"]), ("p2", ["q1"])]
    assert [r["run_id"] for r in tasks.dull(now[2:5])] == ["s2", "s1"] and tasks.dull(now[3:5]) == [now[4]]
    toasts[0][2]()
    assert st.selected == "tasks"
    show(runs={"runs": now}, pipelines=[{"pipeline_id": "p1", "name": "Post <b>", "status": "running"}])
    page = st.pages["tasks"]
    order = lambda: [k if isinstance(k, str) else k[:2] for k in st.tasks.cards if k[0] != "day"]
    assert order() == [("head", "p1"), ("fold", "p1"), "s4", "s3", "one", ("head", "p2"), "q1"], order()
    assert [st.tasks.cards[k][1].get_margin_start() for k in ("s4", "one")] == [24, 0]
    at = lambda name: next(b for b in found(page, Gtk.Button) if b.get_name() == name)
    at("task:p1:steps").emit("clicked"); settle(st, 5)
    assert order()[2:6] == ["s4", "s3", "s2", "s1"]
    at("task:p1:steps").emit("clicked"); settle(st, 5)
    assert "s1" not in order()
    st.marks.switch("tasks"); settle(st, 5)             # what may be marked is in sight
    assert "s1" in order() and ("fold", "p1") not in order()
    st.marks.switch("tasks"); settle(st, 5)
    st.tasks.show("s1"); settle(st, 5)
    assert "s1" in order()                              # and so is the one a file led to
    posts.clear()
    at("task:s4:allow").emit("clicked"); until(lambda: posts and not st.tasks.sending)
    at("task:p1:cancel").emit("clicked"); until(lambda: len(posts) == 2 and not st.tasks.sending)
    assert [p for p, _ in posts] == ["/pipelines/p1/allow-engine-switch", "/pipelines/p1/cancel"], posts
    assert asked[-1]["agree"] == "Cancel all"
    show(runs={"runs": now[1:]}, pipelines=[{"pipeline_id": "p1", "name": "Post", "status": "failed"}])
    st.h = {**st.h, "verso": lambda path, **k: {"nodes": [{"step_id": "a", "tool_id": "t1", "run": now[2]},
                                                          {"step_id": "b", "tool_id": "t2", "error": "no field x"}]}}
    said = []
    st.tasks.show_answer = lambda title, text: said.append((title, text))
    at("task:p1:why").emit("clicked"); until(lambda: said)
    assert said == [("Post", "t2 (b): no field x")]

    names = lambda: [b.get_name() for b in found(page, Gtk.Button)]
    assert "task:p1:again" not in names()               # its steps were written by hand: no form
    given = {"topic": "a cat", "clip": {"upload_id": "u1"}}
    old = lambda pid, status, **more: {"pipeline_id": pid, "name": "Post", "status": status, "definition": {
        "template_id": "a/post", "input": given, "allow_engine_switch": True}, "created_at": made_at(60), **more}
    show(runs={"runs": now[1:]}, pipelines=[old("p1", "running"), old("p2", "succeeded")])
    assert "task:p1:again" not in names() and "task:p2:again" in names()
    st.marks.switch("tasks"); settle(st, 5)
    assert "task:p2:again" not in names()
    st.marks.switch("tasks"); settle(st, 5)
    toasts.clear(); posts.clear(); made.clear()
    launch.TaskDialog = lambda *a: made.append(real(*a))

    def again(answer):
        st.h = {**st.h, "verso": lambda path, **k: answer}
        at("task:p2:again").emit("clicked"); until(lambda: not st.tasks.opening); settle(st, 10)
    for answer, told in ((None, "Verso Station is not answering."), ({"templates": []}, "The station no longer has this pipeline"),
                         ({"templates": [{**template, "available": False, "unavailable_reason": "x"}]},
                          T("Not available now: {reason}", reason="x"))):
        again(answer)
        assert toasts.pop()[0] == told and not made
    again({"templates": [template]})
    d = made[-1]
    assert d.files == {"clip": ["u1"]} and not d.switch.get_active()    # the consent was for the other one
    d.rows["topic"][0].view.get_buffer().set_text("a dog")
    answers.append((201, {"pipeline_id": "p3"}))
    d.send(); until(lambda: toasts)
    assert posts == [("/pipelines", {"template_id": "a/post", "input": {"topic": "a dog", "clip": {"upload_id": "u1"}}})], posts
    show(runs={"runs": now[1:]}, pipelines=[old("p2", "succeeded", created_at=made_at(2 * 86400))])
    again({"templates": [template]})
    d = made[-1]                                        # its files are gone: told, and the text stays
    assert d.files == {"clip": []} and d.wrong.get_title() == T(launch.GONE)
    d.dialog.close(); settle(st, 5)
    launch.TaskDialog = real


def tools_pipelines(st):
    from gi.repository import Gtk
    return {b.get_name(): b for b in found(st.pages["tools"], Gtk.Button) if (b.get_name() or "").startswith("go:pipeline/")}


def launch_ui():
    """A new task: the form follows the schema, files are sent once and only when the form is right, an engine
    is stopped only by the switch, a closed form sends nothing, and an answer without files can be read."""
    from gi.repository import Adw, Gtk
    import launch
    class Mock(station.Station):
        def poll(self, fresh=False): return False
    st = Mock(application(), ui=True)
    T, page = st.tr, st.pages["tools"]
    picture = lambda t: {"type": "object", "format": "verso-upload", "title": t}
    schema = {"required": ["image", "prompt"], "x-verso-order": ["image", "image2", "image3", "mask", "prompt", "size", "seed", "json", "mode", "when", "lyrics", "clips"],
              "properties": {"clips": {"type": "array", "items": picture("x"), "title": "Clips", "minItems": 2, "maxItems": 3},
                             "image": picture("Picture"), "image2": picture("Picture 2"), "image3": picture("Picture 3"),
                             "mask": picture("Mask"), "prompt": {"type": "string", "title": "Instruction", "description": "{x} <b>"},
                             "size": {"type": "number", "default": 1.0, "minimum": 0.5, "maximum": 2.0},
                             "seed": {"type": "integer", "minimum": 0}, "json": {"type": "boolean"},
                             "mode": {"type": "string", "enum": ["a", "b"], "default": "a"}, "lyrics": {"type": "string"},
                             "when": {"type": "string", "enum": ["day", "week"]}}}
    chat, comfy = ({"engine_id": i, "title": i.title(), "kind": k, "state": s, "presets": []}
                   for i, k, s in (("llm", "chat", "running"), ("comfy", "images", "stopped")))
    tool = {"tool_id": "v/draw", "active_version": "1.0.0", "versions": ["1.0.0"], "title": "Draw", "engine": "images",
            "has_settings": False}
    hear = {**tool, "tool_id": "v/hear", "title": "Hear", "unavailable_reason": "no model"}

    def show(*engines):
        st.apply({"status": {}, "stats": {}, "runs": {"runs": []}, "devices": {"devices": []}, "llm": [],
                  "tools": {"tools": [{"tool_id": "v/draw", "title": "Draw", "engine": "images", "input_schema": schema},
                                      {**hear, "input_schema": schema}]},
                  "station": {"controllable": True, "engines": list(engines), "actions": []},
                  "installed": [tool, hear, {**tool, "tool_id": "v/off", "title": "Off", "active_version": None}]})
        settle(st, 5)
    st.win.present()
    st.select("tools")
    show(chat, comfy)
    starts = {b.get_name(): b for b in found(page, Gtk.Button) if (b.get_name() or "").endswith(":start")}
    assert {k: b.get_sensitive() for k, b in starts.items()} == {"go:tool/v/draw:start": True, "go:tool/v/hear:start": False}
    import forms
    assert [forms.plain(x) for x in (2147483000, 1.0, 0.5)] == ["2147483000", "1", "0.5"]
    made, real = [], launch.TaskDialog
    launch.TaskDialog = lambda *a: made.append(real(*a))

    def opened():
        next(b for b in found(page, Gtk.Button) if b.get_name() == "go:tool/v/draw:start").emit("clicked")
        settle(st, 10)
        return made[-1]
    d = opened()
    row = lambda name: d.rows[name][0]
    assert list(d.rows) == ["image", "mask", "prompt", "size", "seed", "json", "mode", "when", "lyrics", "clips"] and not d.add.get_sensitive()
    assert T("Stop {names} for this task", names="Llm") == d.switch.get_title() and not d.switch.get_active()
    texts = [l.get_text() for l in found(row("prompt"), Gtk.Label)]
    assert texts == [T("Instruction") + " \u00b7 {x} <b>"], texts
    posts, answers, gate = [], [], threading.Event()
    gate.set()

    def verso_post(path, body, timeout=330, headers=None):
        gate.wait(5)
        if hasattr(body, "read"):
            data = b""
            while chunk := body.read(4):
                data += chunk
            assert headers["Content-Length"] == str(len(data))
            posts.append((path, data))
            return 201, {"upload_id": "up-" + data.decode()}
        posts.append((path, body, headers["Idempotency-Key"]))
        return answers.pop(0)
    limits = {"max_upload_bytes": 100}
    st.h = dict(st.h, verso_post=verso_post, verso=lambda path, **kw: {"limits": limits} if path == "/capabilities" else shown)
    toasts, st.toast = [], lambda text, label=None, cb=None: toasts.append((text, label, cb))
    idle = lambda: until(lambda: not d.spinner.get_visible())
    with tempfile.TemporaryDirectory() as root:
        path = {}
        for name in ("one two.png", "2", "3", "4", "big"):
            path[name] = os.path.join(root, name)
            with open(path[name], "w") as f:
                f.write(name[:1] if name != "big" else "b" * 101)
        row("image").add_files([path[n] for n in ("one two.png", "2", "3", "4")] + [root])
        assert d.wrong.get_title() == T("{title}: no more than {n}, the rest were not added", title=T("Picture"), n=3)
        assert not row("image").view.get_sensitive() and len(d.files["image"]) == 3
        outs = [b for b in found(row("image"), Gtk.Button) if b.get_icon_name() == "window-close-symbolic"]
        outs[1].emit("clicked")                 # the third takes the place of the second
        row("mask").add_files([path["4"]]); row("mask").add_files([path["big"]])
        assert d.files == {"image": [path["one two.png"], path["3"]], "mask": [path["big"]], "clips": []}
        assert not d.add.get_sensitive()        # the text is still missing
        row("prompt").view.get_buffer().set_text("a\nb ")
        assert d.add.get_sensitive()
        row("size").set_text("3")
        d.send()
        assert not posts and row("size").has_css_class("error")
        row("size").set_text("1,5")
        d.send(); idle()                        # too large: told before it is sent
        assert "big" in d.wrong.get_title() and [p for p, *_ in posts] == ["/uploads?filename=one%20two.png", "/uploads?filename=3"]
        row("mask").add_files([path["4"]])
        answers += [(0, {}), (422, {"detail": "prompt: too short"}), (201, {"run_id": "new", "tool_id": "v/draw", "status": "queued"})]
        d.send(); idle()
        given = {"image": {"upload_id": "up-o"}, "image2": {"upload_id": "up-3"}, "mask": {"upload_id": "up-4"},
                 "prompt": "a\nb", "size": 1.5, "json": False}
        assert posts[-1][:2] == ("/runs", {"tool_id": "v/draw", "input": given}) and len(posts) == 4, posts
        assert d.wrong.get_title() == T("Verso Station is not answering.")
        d.send(); idle()                        # the very same task: the same key, and no file again
        assert posts[-1] == posts[-2] and len(posts) == 5 and row("prompt").has_css_class("error")
        d.switch.set_active(True)
        row("when").set_selected(2)
        field = row("lyrics").view.get_parent()
        for text, tall in (("la\n" * 50, 220), ("la", 22)):
            row("lyrics").view.get_buffer().set_text(text); settle(st, 10)
            assert field.get_min_content_height() == tall, field.get_min_content_height()       # grows and shrinks
        row("lyrics").view.get_buffer().set_text("la\nla")     # lines are kept in an optional text too
        row("clips").add_files([path["3"]])
        count = len(posts)
        d.send()                                # a list needs more than one here: told before anything is sent
        assert d.wrong.get_title() == T("{title}: at least {n} files", title=T("Clips"), n=2) and len(posts) == count
        row("clips").add_files([path["4"], path["one two.png"]])
        assert not row("clips").view.get_sensitive()
        d.send(); until(lambda: toasts)
        clips = [{"upload_id": x} for x in ("up-3", "up-4", "up-o")]
        assert posts[-1][1] == {"tool_id": "v/draw", "input": {**given, "when": "week", "lyrics": "la\nla", "clips": clips},
                                "allow_engine_switch": True}
        assert posts[-1][2] != posts[-2][2] and d.closed
        assert toasts[-1][:2] == (T("{tool}: the task is in the queue", tool="Draw"), "Show")
        toasts[-1][2]()
        assert st.selected == "tasks" and st.tasks.found == "new"
        # the form comes back as it was left, but for the consent; a running engine needs none
        st.select("tools")
        show(chat, {**comfy, "state": "running"})
        d = opened()
        assert d.switch is None and d.files["mask"] == [path["4"]] and d.add.get_sensitive()
        assert d.rows["prompt"][1]() == "a\nb" and row("when").get_selected() == 2
        # closed while a file is on its way: nothing is started
        count = len(posts)
        gate.clear(); d.send(); d.dialog.force_close(); settle(st, 10); gate.set()
        until(lambda: not [t for t in threading.enumerate() if "(work)" in t.name])
        assert len(posts) == count and len(toasts) == 1
        os.remove(path["3"])
        d = opened()
        assert d.files["image"] == [path["one two.png"]]        # what is gone from the disk is not offered
        os.remove(path["one two.png"])
        d.send(); idle()
        assert d.wrong.get_title().startswith("one two.png: ") and len(posts) == count
        d.dialog.force_close()
    # an earlier task once more: its values and its files, which are not sent again, and no consent
    ids = lambda *n: [{"upload_id": x} for x in n]
    one, two = ids("up-1", "up-2")
    old = {"tool_id": "v/draw", "run_id": "old", "status": "succeeded", "created_at": made_at(60), "allow_engine_switch": True,
           "input": {"image": one, "image2": two, "prompt": "cat", "size": 1.5, "json": True, "when": "day", "gone": 1, "clips": [two, one]}}
    show(chat, comfy)
    assert launch.changeable(st.data, old) and not launch.changeable(st.data, {**old, "tool_id": "v/off"})
    mine = st.task_drafts["v/draw"]
    launch.open_again(st, old); settle(st, 10); d = made[-1]
    names = [l.get_text() for l in found(row("image"), Gtk.Label)]
    assert T("File of that task") + " \u00b7 2" in names and d.files["image"] == ["up-1", "up-2"] and d.files["clips"] == ["up-2", "up-1"] and not d.switch.get_active()
    assert d.rows["prompt"][1]() == "cat" and row("json").get_active() and row("when").get_selected() == 1
    row("prompt").view.get_buffer().set_text("dog")
    count = len(posts)
    answers.append((422, {"code": "upload_not_found", "detail": "x"}))
    d.send(); idle()
    assert posts[count][1] == {"tool_id": "v/draw", "input": {"image": one, "image2": two, "prompt": "dog", "size": 1.5,
                                                              "json": True, "when": "day", "clips": [two, one]}} and len(posts) == count + 1
    assert d.wrong.get_title() == T(launch.GONE) and not d.files["image"] and not d.files["clips"] and not d.add.get_sensitive()
    d.dialog.force_close(); settle(st, 5)
    assert st.task_drafts["v/draw"] is mine             # the draft of a new task is another one
    launch.open_again(st, old); settle(st, 5); d = made[-1]
    assert d.rows["prompt"][1]() == "dog"               # what was changed is not lost
    d.dialog.force_close()
    launch.open_again(st, {**old, "run_id": "older", "created_at": made_at(2 * 86400)}); settle(st, 5); d = made[-1]
    assert d.wrong.get_revealed() and d.wrong.get_title() == T(launch.GONE) and not d.files["image"]
    d.dialog.force_close()
    launch.TaskDialog = real
    # a task that made no files: its answer is read on demand
    shown = {"result": {"pages": [{"title": "T", "text": "x\ny"}, {"n": 1}], "ok": True}}
    assert tasks.spelled(shown["result"]) == "pages:\n  title: T\n  text:\n    x\n    y\n\n  n: 1\nok: true"
    st.data["runs"] = {"runs": [R("web", "succeeded", artifacts=[])]}
    st.select("tasks"); settle(st)
    ask = next(b for b in found(st.pages["tasks"], Gtk.Button) if b.get_name() == "task:web:answer")
    ask.emit("clicked"); until(lambda: st.win.get_visible_dialog())
    view = found(st.win.get_visible_dialog(), Gtk.TextView)[0].get_buffer()
    assert view.get_text(*view.get_bounds(), False).startswith("pages:")
    st.win.get_visible_dialog().force_close()
    shown = {"result": None}
    ask.emit("clicked"); until(lambda: toasts[-1][0] == "This task returned nothing")


def raw_body():
    """The body of an upload goes as it is, anything else as JSON; the caller's headers are kept."""
    import http.server, io, json
    got = []

    class Take(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            got.append((self.headers["Content-Type"], self.rfile.read(int(self.headers["Content-Length"])),
                        self.headers["Idempotency-Key"]))
            self.send_response(201); self.end_headers(); self.wfile.write(b"{}")

        def log_message(self, *_): pass
    server = http.server.HTTPServer(("127.0.0.1", 0), Take)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    h = station.shared()
    post = h["verso_post"]
    scope = post.__globals__
    kept, before = scope["VERSO"], os.environ.get("VERSO_DATA_DIR")
    with tempfile.TemporaryDirectory() as root:
        with open(os.path.join(root, "admin-token"), "w") as f:
            f.write("x")
        os.environ["VERSO_DATA_DIR"], scope["VERSO"] = root, f"http://127.0.0.1:{server.server_port}"
        try:
            assert post("/uploads", io.BytesIO(b"raw"), 5, {"Content-Type": "application/octet-stream", "Content-Length": "3"})[0] == 201
            assert post("/runs", {"a": 1}, 5, {"Idempotency-Key": "k"})[0] == 201
        finally:
            scope["VERSO"] = kept
            os.environ.pop("VERSO_DATA_DIR") if before is None else os.environ.update(VERSO_DATA_DIR=before)
            server.shutdown()
    assert got[0][:2] == ("application/octet-stream", b"raw") and json.loads(got[1][1]) == {"a": 1}
    assert got[1][0] == "application/json" and got[1][2] == "k"


CORE = (core, files_view, monitoring_math, actions, downloads, run_guards, cut_answer, merged_runs, task_words,
        deferred, tools_read, station_reads, network_reads, journal_walk, insights_math, theme_persist, thumbs,
        list_reads, journal_reads, journal_clear, side_counts, copies, raw_body)
UI = (ui, needs_ui, overview_ui, frame_ui, wide, monitoring_ui, engines_ui, actions_ui, settings_ui, files_mock,
      limits_ui, files_paging, files_controls, quick_pick, viewer_ui, gallery_geometry, selection_ui, tasks_pick,
      tasks_ui, tasks_live, pick_bar, storage_ui, devices_ui, pairing_ui, permissions_ui, denials_ui,
      package_updates_ui, insights_ui, updates_ui, tools_ui, launch_ui, pipelines_ui, estimates_ui, language_switch,
      network_ui)


if __name__ == "__main__":
    args = sys.argv[1:]
    if "--list" in args:
        print("\n".join(f.__name__ for f in CORE + UI))
    elif "--only" in args:          # one of them, in a process of its own: dev/check.sh
        globals()[args[args.index("--only") + 1]]()
        print("done", flush=True); os._exit(0)
    else:
        for f in CORE: f()
        print("core ok")
        if "--ui" in args:
            for f in UI: f()
            print("ui ok")
        if "--shots" in args: shots(args[args.index("--shots") + 1])
        if "--live" in args: live(); print("live ok")
