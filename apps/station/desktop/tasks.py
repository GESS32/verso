"""Tasks: the list of them, its search and filter, and the card of one — which it is, how it went, what it
made and what can be done about it.

The card says what the station answered and nothing else: a run holds no names of the files it was given,
so a task without a text is told by the results under it. Pictures are read only for the cards near the
screen — the page holds forty tasks and more, and one result may be tens of megabytes."""
import calendar, json, threading, time, urllib.parse

import files
import gallery
import link
import page as frame
import viewer

THUMB = 44          # pixels of a result in its card
SHOWN = 6           # results of one task shown at once, the rest behind "+N"
KEEP_INPUT = 24 * 3600   # the server keeps an uploaded file this long (UPLOAD_TTL_SECONDS), and longer in a queue
LOOK = {"running": ("media-playback-start-symbolic", None), "cancelling": ("media-playback-start-symbolic", None),
        "queued": ("alarm-symbolic", None), "succeeded": ("object-select-symbolic", "station-good"),
        "failed": ("dialog-error-symbolic", "station-bad"), "cancelled": ("process-stop-symbolic", None)}
OVER = ("succeeded", "failed", "cancelled")   # over for good: only the record may go, files stay
FILTERS = (("running", "Running"), ("queued", "Waiting"), ("done", "Finished"), ("failed", "With errors"), ("all", "All"))
RECENT, OLDER, RUNS_PAGE = 40, 40, 200   # the last tasks read; how many more at a time; the most a read may ask


def moment(stamp):
    """Seconds since the epoch of an API timestamp, or None."""
    try:
        return calendar.timegm(time.strptime(str(stamp)[:19], "%Y-%m-%dT%H:%M:%S"))
    except ValueError:
        return None


def lasted(tr, seconds):
    """A length of time in two units at most."""
    s = max(0, int(seconds))
    if s < 60:
        return tr("{s} s", s=s)
    if s < 3600:
        return tr("{m} min {s} s", m=s // 60, s=s % 60)
    return tr("{h} h {m} min", h=s // 3600, m=s % 3600 // 60)


def subject(r):
    """What tells this task from the others of its tool: the longest text it was given — the tool names
    its fields as it likes, a prompt or a question. Short words are settings, and nothing is said of them."""
    given = r.get("input")
    texts = [str(x).strip() for v in (given.values() if isinstance(given, dict) else ())
             for x in (v if isinstance(v, list) else [v]) if isinstance(x, str)]
    text = max((t for t in texts if len(t) > 11 or " " in t), key=len, default="")
    return " ".join(text.split())


def reason(tr, r):
    """Why a task failed, in one sentence: the tool's own last line, unless that is the inside of a
    program, which is kept for the technical details."""
    message = ((r.get("error") or {}).get("message") or "").strip()
    if not message:
        return tr("The tool gave no reason")
    if "Traceback (most recent call last)" in message:
        return tr("The tool broke down while working")
    return message.splitlines()[-1][:200]


def place(runs, r):
    """(place, how many wait) by age, the oldest first: `runs` come newest first."""
    line = [x.get("run_id") for x in reversed(runs) if x.get("status") == "queued"]
    return (line.index(r.get("run_id")) + 1, len(line)) if r.get("run_id") in line else None


def about(station, r, now=None):
    """The words after the state: how far, what it waits for, why it failed, how long and when."""
    tr, state, now = station.tr, r.get("status"), time.time() if now is None else now
    out, progress = [], r.get("progress") or {}
    begun, ended = moment(r.get("started_at")), moment(r.get("finished_at"))
    if state in ("running", "cancelling"):
        if progress.get("value") is not None:
            out.append(f"{round(progress['value'] * 100)} %")
        if progress.get("message"):
            out.append(str(progress["message"])[:120])
        if begun is not None:
            out.append(tr("running for {time}", time=lasted(tr, now - begun)))
        out.append(station.h["estimated"](r, now))
    elif state == "queued":
        at = place((station.data.get("runs") or {}).get("runs") or [], r)
        if at and at[1] > 1:
            out.append(tr("place {n} of {total}", n=at[0], total=at[1]))
        if r.get("wait_reason") in station.h["WAITS"]:
            out.append(tr(station.h["WAITS"][r["wait_reason"]]))
        out.append(station.h["estimated"](r, now))
    else:
        if state == "failed":
            out.append(reason(tr, r))
        if begun is not None and ended is not None:
            out.append(tr("took {time}", time=lasted(tr, ended - begun)))
    if r.get("finished_at"):
        out.append(station.h["when"](r["finished_at"], now))
    return " \u00b7 ".join(filter(None, out))


def repeatable(r, now=None):
    """Whether the files the task was given can still be on the station; one without files always can."""
    given = r.get("input")
    if not isinstance(given, dict):
        return False
    if "upload_id" not in repr(given):
        return True
    made = moment(r.get("created_at"))
    return made is not None and (time.time() if now is None else now) - made < KEEP_INPUT


def day(tr, r, now=None):
    """The heading a task stands under: the day it ended, here and not at the server; the ones not over
    come first and under a heading of their own."""
    if r.get("status") not in OVER:
        return tr("Now")
    ended, now = moment(r.get("finished_at") or r.get("created_at")), time.time() if now is None else now
    if ended is None:
        return tr("Earlier")
    was, today = time.localtime(ended), time.localtime(now)
    # noon less a day is yesterday whatever the clocks did in between
    before = time.localtime(time.mktime((*today[:3], 12, 0, 0, 0, 0, -1)) - 86400)
    return (tr("Today") if was[:3] == today[:3] else tr("Yesterday") if was[:3] == before[:3]
            else link.day(was, True))


def run_counts(runs):
    """Exact counts behind the Tasks filters: nothing counted twice, nothing hidden."""
    c = {"running": 0, "queued": 0, "done": 0, "failed": 0}    # the failed are among the done
    for r in runs or []:
        s = r.get("status")
        if s in ("running", "cancelling"):
            c["running"] += 1
        elif s == "queued":
            c["queued"] += 1
        else:
            c["done"] += 1
            c["failed"] += s == "failed"
    c["all"] = len(runs or [])
    return c


def spelled(value, deep=0):
    """A structured result as text to read: the names, the values under them, long texts with their lines."""
    pad = "  " * deep
    if isinstance(value, dict):
        return "\n".join(f"{pad}{k}:\n{spelled(v, deep + 1)}" if isinstance(v, (dict, list)) and v or "\n" in str(v)
                         else f"{pad}{k}: {spelled(v)}" for k, v in value.items())
    if isinstance(value, list):
        return "\n\n".join(spelled(v, deep) for v in value)
    text = value if isinstance(value, str) else json.dumps(value)
    return "\n".join(pad + line for line in text.splitlines()) if text else pad


def finished(runs):
    """How many tasks went well, for a reader: a failed or a cancelled one is not finished work. A plus
    says the station keeps older ones that were not read."""
    n = sum(r.get("status") == "succeeded" for r in (runs or {}).get("runs") or [])
    return f"{n}+" if (runs or {}).get("next_cursor") else str(n)


def merge_runs(active, recent):
    """The list the window shows: a long queue pushes the running task out of the recent ones, so the
    tasks not over are read apart and stand first — running, then waiting. `recent` is read last and
    its word on a task wins. The ones over follow by the time they ended, as the days of the page do.
    Either list missing is no list at all: half of one would say that nothing runs, or nothing failed."""
    if not isinstance(recent, dict) or not isinstance(active, dict):
        return None
    rows = {r.get("run_id"): r for r in active.get("runs") or []}
    for r in recent.get("runs") or []:
        rows.pop(r.get("run_id"), None)     # the place of the recent list, its newer state
    # the recent list is newest first and the leftovers are older than it: the order stays
    return {**recent, "runs": in_order((recent.get("runs") or []) + list(rows.values()))}


def in_order(runs):
    """Running, then waiting, then the ones over by the time they ended, the last first."""
    rank = {"running": 0, "cancelling": 0, "queued": 1}
    ended = sorted(runs, key=lambda r: (r.get("status") in OVER and r.get("finished_at")) or "", reverse=True)
    return sorted(ended, key=lambda r: rank.get(r.get("status"), 2))


def recent_runs(read, depth, active=None, held=None, **narrow):
    """The last `depth` tasks that are over, newest first, over as many reads as the server's page asks
    for; `depth` stays in the answer, so the page knows whether what it asked for has come. Only the ones
    over: a long queue is newer than the task it waits for, which would end past the depth, unseen.

    `held` is the answer before. The ones past the first RECENT are taken from it, not read, while those
    and the ids of the `active` tasks are what they were: a task ends in its old place, maybe deep in the
    list, but it leaves the active ones then. `narrow` is what else the server filters by."""
    rows, cursor = [], None
    going = sorted(str(r.get("run_id")) for r in (active or {}).get("runs") or [])
    while True:
        query = {"status": ",".join(OVER), **narrow, "limit": min(RUNS_PAGE, (depth if rows else min(depth, RECENT)) - len(rows)),
                 **({"cursor": cursor} if cursor else {})}
        got = read("/runs?" + urllib.parse.urlencode(query))
        if not rows and held and (held["depth"], held["going"], held["runs"][:RECENT]) == (depth, going, got["runs"]):
            return held
        rows, cursor = rows + got["runs"], got.get("next_cursor")
        if not cursor or not got["runs"] or len(rows) >= depth:
            return {"runs": rows, "next_cursor": cursor, "depth": depth, "going": going}


def gathered(runs):
    """The list with the steps of one pipeline together, where the first of them stands: [(pipeline_id or
    None, its runs)]."""
    out, at = [], {}
    for r in runs:
        key = r.get("pipeline_id")
        if key and key in at:
            at[key].append(r)
            continue
        out.append((key, [r]))
        if key:
            at[key] = out[-1][1]
    return out


def dull(steps):
    """The steps of a pipeline that are done and made no file: what they said went to the next ones. The last
    one that ended is what the pipeline came to, unless something still goes on."""
    last = steps[0] if steps and steps[0].get("status") in OVER else None
    return [r for r in steps if r.get("status") == "succeeded" and not r.get("artifacts") and r is not last]


def tool_titles(data):
    """tool_id -> title: the names shown next to the runs, taken from /tools."""
    return {t["tool_id"]: t["title"] for t in (data.get("tools") or {}).get("tools") or []}


def texts(given):
    """Every text a task was given; the ids of its files are not texts. The server searches in the same."""
    if isinstance(given, str):
        yield given
    elif isinstance(given, (list, dict)):
        for v in given if isinstance(given, list) else [v for k, v in given.items() if k != "upload_id"]:
            yield from texts(v)


def every(station):
    """The tasks the window holds: the last ones, and what the server found for the search among all."""
    runs, found = (station.data.get("runs") or {}).get("runs") or [], station.tasks.matches().get("runs")
    if not found:
        return runs
    ids = {r["run_id"] for r in found}          # they are all over, and that is the last word on a task
    return in_order(found + [r for r in runs if r.get("run_id") not in ids])


def searched(station):
    """The tasks of the chosen tool that hold every word of the search in the tool, a text, a file or the
    identifier. The server looked for the same; one that is older than its search answered with any task."""
    runs, q, tool = every(station), station.tasks.find["q"], station.tasks.find["tool"]
    words = q.casefold().split()
    if not words and not tool:
        return runs
    titles = tool_titles(station.data)

    def said(r):
        return " ".join([titles.get(r["tool_id"], ""), r["tool_id"], str(r.get("run_id")), *texts(r.get("input"))]
                        + [str(a.get("name")) for a in r.get("artifacts") or []]).casefold()
    return [r for r in runs if tool in ("", r["tool_id"]) and (not words or all(w in said(r) for w in words))]


def toolbar(station, titles):
    """The search and the choice of a tool, out of the ones that made the tasks on the list."""
    Gtk, tr = station.Gtk, station.tr
    bar = station.Adw.WrapBox(child_spacing=8, line_spacing=8)
    entry = station.search.get("tasks")            # the same field through every redraw, like in Files
    if entry is None:
        entry = station.search["tasks"] = Gtk.SearchEntry(hexpand=True)
        entry.set_width_chars(12)
        entry.connect("search-changed", lambda e: station.tasks.search(q=e.get_text()))
    elif entry.get_parent() is not None:
        entry.get_parent().remove(entry)
    entry.set_placeholder_text(tr("Search by text, tool or file"))
    bar.append(entry)
    used = {r["tool_id"] for r in station.data["runs"]["runs"]} | ({station.tasks.find["tool"]} - {""})
    if len(used) > 1:
        ids = [""] + sorted(used, key=lambda t: titles.get(t, t).casefold())
        pick = Gtk.DropDown.new_from_strings([tr("All tools")] + [titles.get(t, t) for t in ids[1:]])
        pick.set_tooltip_text(tr("Filter by tool"))
        pick.set_selected(ids.index(station.tasks.find["tool"]))
        pick.connect("notify::selected", lambda d, _p: station.tasks.search(tool=ids[d.get_selected()]))
        bar.append(station.named(pick, "task:tool:pick"))
    return bar


NOTHING = {"running": "Nothing is running now", "queued": "Nothing is waiting", "done": "No finished tasks yet",
           "failed": "No task ended with an error"}


def empty(station):
    """An empty list says why it is empty and offers the way out of it."""
    Gtk, tr = station.Gtk, station.tr
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, halign=Gtk.Align.CENTER, margin_top=24)
    seeking = station.tasks.seeking()
    if not searched(station):
        text = "Nothing found."
        b = station.button("Clear the search and the filter" if station.tasks.find["tool"] else "Clear the search",
                           lambda: station.tasks.search(q="", tool=""), "pill")
    else:
        text = NOTHING[station.tasks.filter]
        b = station.button("Show all", lambda: station.tasks.only("all"), "pill")
    words = station.muted(tr("Searching all tasks\u2026" if seeking else text))
    words.set_justify(Gtk.Justification.CENTER)
    words.set_halign(Gtk.Align.CENTER)
    box.append(words)
    b.set_halign(Gtk.Align.CENTER)
    box.append(b)
    return box


def older(station):
    """The way to the tasks before the ones on the list, with how many there are now."""
    Gtk, tr, tasks = station.Gtk, station.tr, station.tasks
    runs, depth = tasks.shelf()
    if tasks.filter in ("running", "queued") or not runs.get("next_cursor"):
        return None                     # the ones not over are all read
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, halign=Gtk.Align.CENTER, margin_top=10)
    coming = depth > runs.get("depth", depth)
    b = station.button("Loading\u2026" if coming else "Show older tasks", station.tasks.more, "pill")
    b.set_sensitive(not coming)
    b.set_name("task:older:more")
    b.set_halign(Gtk.Align.CENTER)
    box.append(b)
    words = station.muted(tr("Tasks found so far: {n}", n=len(tasks.rows())) if tasks.query() else
                          tr("Last tasks shown: {n}", n=len(runs["runs"])))
    words.set_halign(Gtk.Align.CENTER)
    box.append(words)
    return box


def pick_card(station, r, title):
    """A card of the Tasks page with its check at the left, as on a line of Files: it shows under the
    pointer and in the selection mode. A task that goes on cannot be marked and only keeps the room."""
    Gtk, marks, rid = station.Gtk, station.marks, str(r.get("run_id") or "")
    line, calm = Gtk.Box(), []
    body = card(station, r, title, calm=calm)
    body.set_hexpand(True)
    if r.get("status") not in OVER:
        room = Gtk.Box()
        station.tasks.gutter.add_widget(room)
        line.append(room)
        line.append(body)
        return line
    line.add_css_class("station-file")
    check = station.named(Gtk.CheckButton(valign=Gtk.Align.CENTER, tooltip_text=station.tr("Select")), f"task:{rid}:check")
    check.add_css_class("station-check")
    station.tasks.gutter.add_widget(check)
    line.append(check)
    line.append(body)
    more = next(w for w, _ok in calm if isinstance(w, Gtk.MenuButton))

    def sync():
        on = rid in marks.marked["tasks"]
        if check.get_active() != on:
            check.set_active(on)
        (body.add_css_class if on else body.remove_css_class)("picked")
        for w, ok in calm:              # they keep their room: a card never changes its height
            w.set_sensitive(ok and not marks.on["tasks"])
        more.set_opacity(0 if marks.on["tasks"] else 1)

    def pressed(on):
        if files.held(station, "SHIFT_MASK"):
            marks.span("tasks", {"artifact_id": rid})
        else:
            marks.toggle("tasks", {"artifact_id": rid}, on)
        sync()

    def clicked(*_):
        if marks.on["tasks"] or files.held(station, "SHIFT_MASK") or files.held(station, "CONTROL_MASK"):
            pressed(rid not in marks.marked["tasks"])

    check.connect("toggled", lambda b: b.get_active() != (rid in marks.marked["tasks"]) and pressed(b.get_active()))
    left, right = Gtk.GestureClick(button=1), Gtk.GestureClick(button=3)
    left.connect("released", clicked)       # a button on the card takes its own click
    right.connect("pressed", lambda *_: None if marks.on["tasks"] else more.popup())
    body.add_controller(left)
    line.add_controller(right)
    marks.tiles["tasks"][rid] = sync
    station.spots["tasks"][rid] = line
    sync()
    return line


def card(station, r, title, switch=False, calm=None):
    """The card of one task. Its controls carry names, so the keyboard finds them after a redraw.
    `calm` gets the ones that rest in the selection mode, each with whether it works outside it."""
    Gtk, tr = station.Gtk, station.tr
    c, state, rid = station.card(), r.get("status"), str(r.get("run_id") or "")
    over, calm = state in OVER, [] if calm is None else calm

    def named(w, what):
        w.set_name(f"task:{rid}:{what}")
        return w

    top = Gtk.Box(spacing=8)
    name = station.label(title, "name")
    name.set_wrap(False)
    name.set_hexpand(True)          # the menu stands at the edge, in one line with the others
    name.set_ellipsize(station.Pango.EllipsizeMode.END)
    name.set_tooltip_text(name.get_text())
    top.append(name)
    if over:
        more = Gtk.MenuButton(icon_name="view-more-symbolic", valign=Gtk.Align.CENTER)
        more.set_tooltip_text(tr("More actions"))
        more.add_css_class("flat")
        more.add_css_class("station-more")
        more.set_create_popup_func(lambda b: menu(station, b, r, title))
        top.append(named(more, "menu"))
        calm.append((more, True))
    c.append(top)

    text = subject(r)
    if text:
        what = Gtk.Label(label=text, xalign=0, wrap=True, wrap_mode=station.Pango.WrapMode.WORD_CHAR, lines=2,
                         ellipsize=station.Pango.EllipsizeMode.END, max_width_chars=40)
        what.set_tooltip_text(text[:1000])
        c.append(what)

    icon, tone = LOOK.get(state, ("dialog-question-symbolic", None))
    line = Gtk.Box(spacing=6)
    going = state in ("running", "cancelling")
    mark = station.Adw.Spinner() if going else Gtk.Image(icon_name=icon)
    mark.set_valign(Gtk.Align.START)
    mark.set_size_request(16, 18)
    word = Gtk.Label(label=tr({"queued": "waiting"}.get(state, state or "?")), xalign=0, valign=Gtk.Align.START)
    for w in (mark, word):
        w.add_css_class(tone or "station-muted")
    rest = station.muted("")
    rest.set_wrap(True)
    rest.set_hexpand(True)
    rest.set_valign(Gtk.Align.START)
    for w in (mark, word, rest):
        line.append(w)
    c.append(line)
    # a bar is drawn only over a number the tool reported; without one the spinner alone says it goes on
    bar = Gtk.ProgressBar(visible=False)
    bar.add_css_class("station-thin")
    if going:
        c.append(bar)

    def follow():
        """The card follows its task in place: the words and the bar, nothing rebuilt."""
        found = next((x for x in (station.data.get("runs") or {}).get("runs") or []
                      if x.get("run_id") == r.get("run_id")), r)
        rest.set_text(about(station, found))
        value = (found.get("progress") or {}).get("value")
        bar.set_visible(value is not None)
        bar.set_fraction(min(1.0, max(0.0, value or 0.0)))
    follow()
    if not over:
        station.on_live(follow)

    arts = [a for a in r.get("artifacts") or [] if a.get("artifact_id")]
    if arts and over:
        c.append(results(station, rid, arts, named))
    row = Gtk.Box(spacing=8)
    if state == "running":
        row.append(named(station.button("Stop", lambda: station.tasks.stop(r), "destructive-action"), "stop"))
    elif state == "queued":
        row.append(named(station.button("Cancel", lambda: station.tasks.cancel(r)), "stop"))
    elif state in ("failed", "cancelled"):
        again = station.button("Repeat", lambda: station.tasks.repeat(r))
        if not repeatable(r):
            again.set_sensitive(False)
            again.set_tooltip_text(tr("The station keeps the files given to a task for a day, and these are gone"))
        row.append(named(again, "repeat"))
        calm.append((again, repeatable(r)))
    elif state == "succeeded" and not arts:
        says = station.button("Show the answer", lambda: station.tasks.answer(r, title))
        row.append(named(says, "answer"))
        calm.append((says, True))
    if switch or (state == "queued" and r.get("wait_reason") == "engine_switch_needed"):
        row.append(named(station.button("Allow engine switch", lambda: station.tasks.allow(r)), "allow"))
    if rid in station.tasks.sending:
        row.set_sensitive(False)     # asked already: the answer is on its way
    if row.get_first_child():
        c.append(row)
    message = ((r.get("error") or {}).get("message") or "").strip()
    if state == "failed" and message:
        def details():
            lab = station.plain_label(message[-2000:], "muted")
            lab.set_selectable(True)     # to be sent to whoever mends the tool
            return lab
        c.append(station.fold("Technical details", details, f"task:{rid}:error"))
    return c


def pipeline_head(station, pid, found, sending):
    """What stands above the steps of one pipeline: its name, how it goes, the way to stop all of it."""
    Gtk, tr, state = station.Gtk, station.tr, found.get("status")
    # in a narrow window the buttons go under the name, which would shrink to nothing beside them
    head = station.Adw.WrapBox(child_spacing=8, line_spacing=6, margin_top=6)
    box, acts = Gtk.Box(spacing=8, hexpand=True), Gtk.Box(spacing=8)
    icon, tone = LOOK.get(state, ("view-list-symbolic", None))
    box.append(station.Adw.Spinner() if state == "running" else Gtk.Image(icon_name=icon))
    name = station.label("", "name")
    name.set_text(str(found.get("name") or tr("Pipeline")))
    name.set_ellipsize(station.Pango.EllipsizeMode.END)
    name.set_wrap(False)
    name.set_tooltip_text(name.get_text())
    box.append(name)
    word = Gtk.Label(xalign=0, hexpand=True)

    def follow():
        now = next((p for p in station.data.get("pipelines") or [] if p.get("pipeline_id") == pid), found)
        word.set_text(" \u00b7 ".join(filter(None, (tr(state) if state else "", state == "running" and station.h["estimated"](now)))))
    follow()
    station.on_live(follow)
    for w in (box.get_first_child(), word):
        w.add_css_class(tone or "station-muted")
    box.append(word)
    if state == "failed":
        why = station.named(station.button("What went wrong", lambda: station.tasks.why(pid, name.get_text())), f"task:{pid}:why")
        why.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('What went wrong')}: {name.get_text()}"])
        acts.append(why)
    if found.get("again"):
        words = tr("Repeat with changes\u2026")
        again = station.named(Gtk.Button(icon_name="document-edit-symbolic", tooltip_text=words), f"task:{pid}:again")
        again.add_css_class("flat")
        again.update_property([Gtk.AccessibleProperty.LABEL], [f"{words}: {name.get_text()}"])
        again.connect("clicked", lambda _b: station.tasks.change_pipeline(pid))
        acts.append(again)
    if state == "running":
        stop = station.named(station.button("Cancel all", lambda: station.tasks.cancel_all(pid)), f"task:{pid}:cancel")
        stop.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('Cancel all')}: {name.get_text()}"])
        stop.set_sensitive(not sending)
        acts.append(stop)
    head.append(box)
    if acts.get_first_child():
        head.append(acts)
    return head


def results(station, rid, arts, named):
    """What the task made: a press opens it here, like in Files; the rest of many waits behind "+N"."""
    box = station.Adw.WrapBox(child_spacing=8, line_spacing=8)
    key = f"task:{rid}:more"
    whole = key in station.unfolded
    for a in arts if whole else arts[:SHOWN]:
        box.append(named(result(station, a, arts), "file-" + str(a["artifact_id"])))
    if len(arts) > SHOWN:
        def turn():
            (station.unfolded.discard if whole else station.unfolded.add)(key)
            station.sigs.pop("tasks", None)
            station.render()
        more = station.button(station.tr("Show less") if whole else f"+{len(arts) - SHOWN}", turn)
        more.set_valign(station.Gtk.Align.CENTER)
        box.append(named(more, "more"))
    return box


def result(station, a, arts):
    Gtk, title = station.Gtk, str(a.get("name") or "?")
    b = Gtk.Button()
    b.add_css_class("station-result")
    inside = Gtk.Box(spacing=10)
    icon = Gtk.Image(icon_name=gallery.file_icon(a.get("media_type")), pixel_size=24)
    icon.set_size_request(THUMB, THUMB)
    inside.append(icon)
    words = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, valign=Gtk.Align.CENTER)
    words.append(Gtk.Label(label=title, xalign=0, max_width_chars=20, ellipsize=station.Pango.EllipsizeMode.MIDDLE))
    size = station.muted(("\u2713 " if a["artifact_id"] in station.saved else "") + gallery.human(station, a.get("size")))
    words.append(size)
    inside.append(words)
    b.set_child(inside)
    b.set_tooltip_text(title + "\n" + files.facts(station, a))
    b.update_property([Gtk.AccessibleProperty.LABEL], [title])
    b.connect("clicked", lambda _b: open_result(station, a, arts))

    def draw(got):
        if got and not isinstance(got, str):
            icon.set_from_paintable(gallery.texture(got))
            icon.set_pixel_size(THUMB)
    if gallery.tile_form(station, a) in ("image", "video"):
        cached = gallery.state(station)["cache"].get(a["artifact_id"])
        if cached is not None:
            draw(cached)
        else:
            station.tasks.thumbs.append((b, a, draw))
    return b


def open_result(station, a, arts):
    if gallery.form_of(a) is None:
        station.files.show_info(a, False)
    else:
        viewer.show(station, a, [x for x in arts if gallery.form_of(x) is not None])


def read_thumbs(station):
    """The pictures of the cards on screen and of a screen around it; the others wait for the scroll."""
    if not station.tasks.thumbs or station.selected != "tasks":
        return False
    page = station.pages["tasks"]
    view = page.get_parent().get_parent().get_vadjustment()
    if not all(b.get_height() for b, _a, _draw in station.tasks.thumbs):
        return True         # not laid out yet: every place would read as the top of the page; asked again
    top, tall, left = view.get_value(), view.get_page_size(), []
    for b, a, draw in station.tasks.thumbs:
        ok, box = b.compute_bounds(page)
        if ok and top - tall < box.get_y() < top + 2 * tall:
            gallery.fill(station, gallery.state(station), a, draw)
        else:
            left.append((b, a, draw))
    station.tasks.thumbs = left
    return False


def read_older(station):
    """The next older tasks are asked for while the end of the list is still a screen away; the button
    under it stays for a list too short to scroll and for a read that failed."""
    runs, depth = station.tasks.shelf()
    view = station.pages["tasks"].get_parent().get_parent().get_vadjustment()
    seen = view.get_value() + view.get_page_size()
    if (station.selected == "tasks" and station.data.get("up") and runs.get("next_cursor") and view.get_value() > 0
            and view.get_upper() - seen < view.get_page_size()
            and station.tasks.filter not in ("running", "queued")
            and depth <= runs.get("depth", depth)):      # else they are on their way
        station.tasks.more()
    return False


def menu(station, button, r, title):
    """The actions of one finished task: only the ones that mean something for it."""
    import launch       # it imports this module
    tr, rid, arts, acts = station.tr, str(r.get("run_id") or ""), r.get("artifacts"), []
    if arts:
        acts.append(("folder-download-symbolic", tr("Download all files"),
                     lambda: station.download_all(arts), str(len(arts))))
    if repeatable(r):
        acts.append(("view-refresh-symbolic", tr("Repeat"), lambda: station.tasks.repeat(r), ""))
    if launch.changeable(station.data, r):
        acts.append(("document-edit-symbolic", tr("Repeat with changes\u2026"), lambda: launch.open_again(station, r), ""))
    acts.append(("edit-copy-symbolic", tr("Copy identifier"), lambda: station.copy_text(rid), ""))
    files.popup_menu(station, button, title, "", [
        acts, [("user-trash-symbolic", tr("Delete task\u2026"), lambda: station.tasks.delete(r), "")]])


class TasksPage:
    """What Tasks shows and what one task can be asked: the search, the filter, how many are read, and
    the requests to a task that are on their way. It is `station.tasks`; the marks are the window's,
    see marks.Marks, and so is the one deletion dialog, which files share."""

    def __init__(self, station):
        self.station = station
        self.filter, self.find = "all", {"q": "", "tool": ""}
        self.depth = RECENT         # how many of the last tasks are read
        self.held = None            # the last answer about them, see recent_runs(); None: all are read anew
        self.finds = {}             # the last answer to a search in all tasks, see look()
        self.deep, self.asked = RECENT, None    # how many finds are asked for; the question on its way
        self.opening = set()        # pipelines whose form is being read
        self.sending = set()        # tasks whose stop or consent is on its way to the server
        self.thumbs = []            # results whose picture was not read yet: (widget, file, draw)
        self.found = None           # the task a file led to, framed for a moment
        self.wanted = None          # the task a notification led to, until a fresh list is read
        self.list = None            # the box of the cards: it stays on the page through every redraw
        self.gutter = None          # what keeps the checks beside the cards of one width
        self.picks, self.folds = [], []     # tasks on the page that can be marked, as they stand; its closed folds
        self.cards, self.ground = {}, None   # what stands in it, see place(); what every card depends on

    def open(self, key):
        self.search(q="", tool="")      # an old search would hide them
        self.only(key)
        self.station.select("tasks")

    def show(self, rid):
        """The task a file came from: its card scrolled to and framed for a moment."""
        if all(r.get("run_id") != rid for r in (self.station.data.get("runs") or {}).get("runs") or []):
            self.station.toast("This task is no longer among the recent ones")
            return
        self.found = rid
        self.search(q="", tool="")
        self.only("all")
        self.station.select("tasks")

        def over():
            if self.found == rid:
                self.found = None
                self.station.sigs.pop("tasks", None)
                self.station.render()
            return False
        self.station.GLib.timeout_add(3000, over)

    def reveal(self, rid):
        """The task of a notification: the window may have just opened, or its list may be older than the task."""
        self.station.select("tasks")
        self.wanted = rid
        self.station.read_soon()

    def arrived(self):
        """A read is over: show the wanted task, unless the read began before it was asked for or failed."""
        runs = self.station.data.get("runs")
        if self.wanted is None or self.station.read_again or not runs or runs.get("stale"):
            return
        rid, self.wanted = self.wanted, None
        if self.station.selected == "tasks":        # else the user has gone elsewhere meanwhile
            self.show(rid)

    def scroll_to(self, view, widget):
        if self.found is None or widget.get_root() is None:
            return False
        if not widget.get_height():
            return True         # a busy computer has not laid the page out yet: asked again
        ok, box = widget.compute_bounds(self.station.pages[view])
        if ok:
            self.station.pages[view].get_parent().get_vadjustment().set_value(box.get_y() - 12)
        return False

    def search(self, **change):
        """Another search or tool on the Tasks page. The marks go with it: nobody deletes what is out
        of sight. The field follows a search that was cleared from elsewhere."""
        entry = self.station.search.get("tasks")
        if entry is not None and change.get("q", entry.get_text()) != entry.get_text():
            entry.set_text(change["q"])
        if {**self.find, **change} == self.find:
            return
        self.find.update(change)
        self.station.marks.marked["tasks"].clear()
        self.deep = RECENT
        self.look()
        self.station.GLib.idle_add(self.station.render)     # a list that was chosen from closes first

    def only(self, key):
        if key == self.filter:
            return                      # nothing changes: the marks stay with their rows
        self.filter = key
        self.station.marks.marked["tasks"].clear()   # the marks belonged to the rows of the filter before
        self.deep = RECENT
        self.look()
        self.station.render()

    def more(self):
        if self.query():
            self.deep += OLDER
            self.look()
            self.station.render()
            return
        self.depth += OLDER
        self.station.render()
        self.station.read_soon()

    def query(self):
        """What the server is asked to find among all tasks; {} when the last ones are all the page needs.
        The ones not over are always read whole, so nothing is asked for them."""
        if self.filter in ("running", "queued"):
            return {}
        asked = {"q": " ".join(self.find["q"].split()), "tool_id": self.find["tool"],
                 "status": "failed" if self.filter == "failed" else ""}
        return {k: v for k, v in asked.items() if v}

    def matches(self):
        """The finds of the search on screen, {} until they come: an answer to another one is not shown."""
        query = self.query()
        return self.finds if query and self.finds.get("query") == query else {}

    def seeking(self):
        return bool(self.query()) and not self.matches()

    def shelf(self):
        """What the older tasks are added to, and how many of them are asked for."""
        return (self.matches(), self.deep) if self.query() else (self.station.data.get("runs") or {}, self.depth)

    def look(self, fresh=False):
        """The search among all tasks, read on its own: at once when it changes, and again when `fresh`
        tells that the tasks did. An answer to a question that is not the last one is dropped; one that
        did not come is asked for again by the next poll."""
        st, ask = self.station, (self.query(), self.deep)
        if not ask[0] or st.selected != "tasks" or not getattr(st, "GLib", None):
            self.asked = None
            return
        if not fresh and (ask == self.asked or self.matches().get("depth", 0) >= self.deep):
            return
        self.asked = ask

        def work():
            try:
                got = recent_runs(st.h["verso"], ask[1], **ask[0])
            except Exception:
                got = None

            def done():
                if self.asked is ask:
                    self.asked = None
                    if got is not None:
                        self.finds = {**got, "query": ask[0]}
                    elif self.matches():         # the way to the older ones is open again
                        self.deep = min(self.deep, self.finds["depth"])
                    st.render()
                return False
            st.GLib.idle_add(done)
        threading.Thread(target=work, daemon=True).start()

    def counts(self):
        """filter -> the number on its button: exact, or with a plus while the server may hold more than
        was read; nothing instead of a zero that is not known to be one."""
        found, whole = self.matches(), not (self.station.data.get("runs") or {}).get("next_cursor")
        ended = bool(found) and not found["next_cursor"]         # every find is here
        sure = {"running", "queued"} | ({"done", "failed", "all"} if whole or ended and "status" not in found["query"]
                                        else {"failed"} if ended else set())
        return {key: str(n) if key in sure else f"{n}+" if n else ""
                for key, n in run_counts(searched(self.station)).items()}

    def rows(self):
        """The tasks the search and the filter of the page let through."""
        runs = searched(self.station)
        if self.filter == "done":   # what run_counts() counts as finished, no more and no less
            return [r for r in runs if r.get("status") not in ("running", "cancelling", "queued")]
        if self.filter != "all":
            want = ("running", "cancelling") if self.filter == "running" else (self.filter,)
            return [r for r in runs if r.get("status") in want]
        return runs

    def build(self, box):
        station = self.station
        titles = tool_titles(station.data)
        listed = bool(station.data.get("up") and (station.data.get("runs") or {}).get("runs"))
        if not listed:
            self.drop(box)
        pick = station.button("Select", lambda: station.marks.switch("tasks"))
        station.marks.tiles["tasks"][None] = lambda: pick.set_label(
            station.tr("Done" if station.marks.on["tasks"] else "Select"))
        station.marks.tiles["tasks"][None]()
        frame.start(station, box, "Tasks", *([station.named(pick, "task:mode:pick")] if listed else []))
        if not frame.ready(station, box):
            station.marks.sync()        # its bar waits for the server too, the marks stay
            return
        if station.data.get("runs") is None:
            box.append(station.muted("The list of tasks could not be read"))
            return
        if not listed:
            station.marks.on["tasks"] = False       # nothing to mark, and no button to leave the mode
            station.marks.auto.discard("tasks")
            station.marks.marked["tasks"].clear()
            frame.empty(station, box, "view-list-symbolic", "No tasks yet",
                        "What you start from a phone, a computer or a chat with a model will appear here.",
                        station.button("Devices", lambda: station.select("devices")))
            station.marks.sync()
            return
        late = station.muted("The list could not be read again; this is how it was")
        box.append(late)

        def follow():
            late.set_visible(bool((station.data.get("runs") or {}).get("stale")))
        follow()
        station.on_live(follow)
        box.append(toolbar(station, titles))
        counts = self.counts()          # under the search: where its finds are
        bar = station.Adw.WrapBox(child_spacing=8, line_spacing=8)   # the pills wrap, not widen the window
        bar.add_css_class("station-filters")
        for key, label in FILTERS:
            bar.append(station.named(station.button(station.tr(label) + (f" \u00b7 {counts[key]}" if counts[key] else ""),
                                                    lambda key=key: self.only(key),
                                                    "pill" + (" sel" if self.filter == key else "")),
                                     "task:filter:" + key))
        box.append(bar)
        runs = self.rows()
        station.GLib.timeout_add(100, read_thumbs, station)     # once the cards have their places
        if not runs:
            box.append(empty(station))
        self.place(box, runs, titles)
        station.marks.marked["tasks"] &= set(self.picks)   # gone, still going, folded or off this filter: not offered
        if (more := older(station)) is not None:
            box.append(more)
        station.marks.changed("tasks")      # a card that stayed shows the marks there are now

    def drop(self, box):
        """The list leaves the page, and its cards with it."""
        if self.list is not None and self.list.get_parent() is box:
            box.remove(self.list)
        self.list, self.cards, self.thumbs = None, {}, []
        self.picks, self.folds = [], []
        self.station.marks.tiles["tasks"].clear()
        self.station.spots["tasks"].clear()

    def unfold(self):
        """Every step on the page: what is marked for deletion is only what is in sight."""
        if self.folds:
            self.station.unfolded.update(self.folds)
            self.station.sigs.pop("tasks", None)
            self.station.render()

    def place(self, box, runs, titles):
        """The cards, under what the page has so far. One whose task says the same stays the widget it
        was, with its keyboard focus, its open fold and its picture on the way; only the others are made."""
        station, live = self.station, self.station.live["tasks"]
        ground = titles, time.localtime()[:3]     # today's have no date
        if ground != self.ground:
            self.ground, self.cards = ground, {}
        if self.list is None:
            self.gutter = station.Gtk.SizeGroup(mode=station.Gtk.SizeGroupMode.HORIZONTAL)
            self.list = station.Gtk.Box(orientation=station.Gtk.Orientation.VERTICAL, spacing=box.get_spacing())
            box.append(self.list)
        else:
            box.reorder_child_after(self.list, box.get_last_child())
        self.list.set_visible(bool(runs))
        before, self.cards, order, last = self.cards, {}, [], None

        def stand(name, says, make):
            was = before.pop(name, None)
            if was is None or was[0] != says:
                begun = len(live)
                was = says, make(), live[begun:]
            else:
                live.extend(was[2])     # told the news right after, see Station.apply()
            self.cards[name] = was
            order.append(was[1])
            return was[1]

        self.picks, self.folds = [], []
        line = []           # what the list is made of: a day, the head of a pipeline, a task
        known = {p.get("pipeline_id"): p for p in station.data.get("pipelines") or []}
        for pid, steps in gathered(runs):
            line.append(("day", day(station.tr, steps[0])))
            if pid:
                line.append(("head", pid))
                # "Select" shows them all; a mark that opens the mode moves nothing under the pointer
                folded = [] if station.marks.asked("tasks") or any(r["run_id"] == self.found for r in steps) else dull(steps)
                if folded:
                    line.append(("fold", pid, len(folded)))
                    if f"task:{pid}:steps" not in station.unfolded:
                        steps = [r for r in steps if r not in folded]
                        self.folds.append(f"task:{pid}:steps")
            line += [("task", r, bool(pid)) for r in steps]
        for kind, r, *more in line:
            if kind == "day":
                if r != last:
                    last = r
                    stand(("day", r), None, lambda: station.label(r, "big"))
                continue
            if kind == "head":
                head = {k: known.get(r, {}).get(k) for k in ("name", "status")}
                # one started from steps of its own has no form to show
                head["again"] = head["status"] in OVER and not station.marks.asked("tasks") \
                    and bool((known[r].get("definition") or {}).get("template_id"))
                stand(("head", r), (head, r in self.sending),
                      lambda: pipeline_head(station, r, head, r in self.sending))
                continue
            if kind == "fold":
                stand(("fold", r), (more[0], f"task:{r}:steps" in station.unfolded), lambda: self.steps_button(r, more[0]))
                continue
            rid = str(r.get("run_id") or "")
            row = stand(rid, self.says(r, rid), lambda: pick_card(station, r, titles.get(r["tool_id"], r["tool_id"])))
            if rid and r.get("status") in OVER:
                self.picks.append(rid)
            row.set_margin_start(24 if more[0] else 0)
            if self.found and rid == self.found:
                row.add_css_class("station-found")
                station.GLib.timeout_add(100, self.scroll_to, "tasks", row)   # once it has its place
            else:
                row.remove_css_class("station-found")
        stay, child = set(order), self.list.get_first_child()
        while child is not None:
            child, gone = child.get_next_sibling(), child
            if gone not in stay:
                self.list.remove(gone)
        last = None
        for w in order:
            if w.get_parent() is None:
                self.list.insert_child_after(w, last)
            elif w.get_prev_sibling() is not last:
                self.list.reorder_child_after(w, last)
            last = w
        self.thumbs = [t for t in self.thumbs if t[0].is_ancestor(self.list)]
        for held in (station.marks.tiles["tasks"], station.spots["tasks"]):
            for key in set(held) - {None, *self.picks}:
                del held[key]

    def steps_button(self, pid, count):
        """The way to the steps nobody asks for: they are done and left nothing but words for the next ones."""
        station, key = self.station, f"task:{pid}:steps"
        whole = key in station.unfolded

        def turn():
            (station.unfolded.discard if whole else station.unfolded.add)(key)
            station.sigs.pop("tasks", None)
            station.render()
        b = station.named(station.button(("\u25be " if whole else "\u25b8 ") + station.tr("Text steps: {n}", n=count),
                                         turn, "flat"), key)
        b.set_halign(station.Gtk.Align.START)
        b.set_margin_start(24)
        return b

    def says(self, r, rid):
        """Everything the card of a task is made of, but for what it follows in place: another answer,
        another card. What is the same for all of them is the `ground` of place()."""
        import station as window
        return (r if r.get("status") in OVER else window.stable(r), repeatable(r), rid in self.sending,
                f"task:{rid}:more" in self.station.unfolded,
                [a.get("artifact_id") in self.station.saved for a in r.get("artifacts") or []])

    def row(self, r, titles, switch=False):
        """The card of one task on Overview."""
        return card(self.station, r, titles.get(r["tool_id"], r["tool_id"]), switch)

    def repeat(self, run):
        """The same task once more, with what it was given; it asks for no engine switch by itself."""
        def said(code, answer):
            if 200 <= code < 300:
                self.station.toast("The task is in the queue again")
            elif answer.get("code") == "upload_not_found":
                self.station.toast("The files given to this task are gone from the station: start it anew")
            return 200 <= code < 300 or answer.get("code") == "upload_not_found"
        self.send(run, "/runs", {"tool_id": run["tool_id"], "input": run.get("input")}, said)

    def answer(self, run, title):
        """What a task that made no files returned: the lists leave it out, so it is read when asked for."""
        station = self.station

        def work():
            got = station.h["verso"](f"/runs/{station.quote_id(run['run_id'])}", timeout=10)
            station.GLib.idle_add(done, got)

        def done(got):
            if got is None:
                station.toast("Verso Station is not answering.")
            elif got.get("result") in (None, "", {}, []):
                station.toast("This task returned nothing")
            else:
                self.show_answer(title, spelled(got["result"]))
            return False
        threading.Thread(target=work, daemon=True).start()

    def why(self, pid, title):
        """The errors of a pipeline step by step: one that could not start has no task on the list to tell it."""
        station = self.station

        def work():
            got = station.h["verso"](f"/pipelines/{station.quote_id(pid)}", timeout=10)
            station.GLib.idle_add(done, got)

        def done(got):
            if got is None:
                station.toast("Verso Station is not answering.")
                return False
            names, lines = tool_titles(station.data), []
            for node in got.get("nodes") or []:
                run = node.get("run") or {}
                said = node.get("error") or (run.get("error") or {}).get("message") or \
                    (station.tr("cancelled") if run.get("status") == "cancelled" else "")
                if said:
                    lines.append(f"{names.get(node.get('tool_id')) or node.get('tool_id')} ({node.get('step_id')}): {said}")
            self.show_answer(title, "\n\n".join(lines) or station.tr("failed"))
            return False
        threading.Thread(target=work, daemon=True).start()

    def change_pipeline(self, pid):
        """The form of a ready pipeline with what this one was given. The form is read now: the file of the
        pipeline may have changed since. The consent to switch engines is not carried over."""
        import launch, tools        # they import this module
        station = self.station
        was = next((p for p in station.data.get("pipelines") or [] if p.get("pipeline_id") == pid), None)
        if was is None or pid in self.opening:
            return
        self.opening.add(pid)

        def work():
            try:
                got = station.h["verso"]("/pipeline-templates", timeout=10)
            except Exception:
                got = None
            station.GLib.idle_add(done, got)

        def done(got):
            self.opening.discard(pid)
            t = next((t for t in tools.pipelines({"ready": (got or {}).get("templates")})
                      if t["template_id"] == was["definition"]["template_id"]), None)
            if got is None:
                station.toast("Verso Station is not answering.")
            elif t is None:
                station.toast("The station no longer has this pipeline")
            elif t["reason"]:
                station.toast(station.tr("Not available now: {reason}", reason=t["reason"]))
            else:
                launch.TaskDialog(station, t, t["schema"], {"run_id": pid, "created_at": was.get("created_at"),
                                                            "input": was["definition"].get("input") or {}})
            return False
        threading.Thread(target=work, daemon=True).start()

    def show_answer(self, title, text):
        station = self.station
        Gtk, Adw = station.Gtk, station.Adw
        view = Gtk.TextView(editable=False, cursor_visible=False, wrap_mode=Gtk.WrapMode.WORD_CHAR,
                            top_margin=12, bottom_margin=12, left_margin=16, right_margin=16)
        view.get_buffer().set_text(text)
        bar = Adw.HeaderBar()
        bar.pack_start(station.button("Copy", lambda: station.copy_text(text)))
        box = Adw.ToolbarView(content=Gtk.ScrolledWindow(child=view, vexpand=True))
        box.add_top_bar(bar)
        Adw.Dialog(title=title, content_width=680, content_height=600, child=box).present(station.win)

    def post(self, run, verb):
        self.send(run, f"/runs/{self.station.quote_id(run['run_id'])}/{verb}", {})

    def send(self, run, path, body, said=lambda code, answer: False):
        """The answer to one task goes out at once, whatever else is going on: a download or an engine
        that starts for minutes holds `busy`, and must not hold a stop. Repeating it is safe."""
        rid = str(run["run_id"])
        if rid in self.sending:
            return
        self.sending.add(rid)
        self.station.render()

        def work():
            code, answer = self.station.h["verso_post"](path, body, 30)
            self.station.GLib.idle_add(done, code, answer)

        def done(code, answer):
            self.sending.discard(rid)
            if not said(code, answer) and not 200 <= code < 300:
                self.station.toast(self.station.tr("Verso Station is not answering.") if code == 0 else
                                   self.station.tr("Failed: {error}", error=str(answer.get("detail") or code)[:160]))
            self.station.render()
            self.station.read_soon()         # the list tells what became of the task
            return False

        threading.Thread(target=work, daemon=True).start()

    def stop(self, run):
        """Stopping a running task goes through /cancel, and it is asked for plainly first: the work
        is cut off for good and cannot be picked up again."""
        def yes():
            self.post(run, "cancel")
        self.station.confirm("The work it is doing is cut off for good and cannot be resumed; "
                             "what it has done is lost.", yes, True,
                             heading="Stop this task?", agree="Stop", refuse="Keep running")

    def cancel(self, run):
        """A task taken out of the queue may already have begun, and then its work is lost."""
        def yes():
            self.post(run, "cancel")
        # "Cancel" would read as either answer here: both buttons say what they do
        self.station.confirm("It may already have started, and its work may be lost.", yes, True,
                             heading="Cancel this task?", agree="Cancel the task", refuse="Keep the task")

    def cancel_all(self, pid):
        """Every step of a pipeline that has not ended, and the ones that would come after."""
        def yes():
            self.send({"run_id": pid}, f"/pipelines/{self.station.quote_id(pid)}/cancel", {})
        self.station.confirm("The step it is doing is cut off for good, and the next ones do not start. "
                             "What is already done stays.", yes, True,
                             heading="Cancel the whole pipeline?", agree="Cancel all", refuse="Keep going")

    def allow(self, run):
        """A step of a pipeline is allowed with all the steps after it: they were asked for as one thing."""
        def yes():
            if run.get("pipeline_id"):
                self.send(run, f"/pipelines/{self.station.quote_id(run['pipeline_id'])}/allow-engine-switch", {})
            else:
                self.post(run, "allow-engine-switch")
        self.station.confirm(self.station.h["SWITCH_QUESTION"], yes, True, heading="Allow the engine switch?",
                             agree="Allow", refuse="Don't allow")

    def delete(self, run):
        """Deleting finished tasks: the record goes either way, the files only when the box is
        checked. Nothing here touches a file already downloaded."""
        rid = str(run.get("run_id") or "")
        if not rid:
            return
        self.station.ask_delete("tasks", [rid],
                                name=tool_titles(self.station.data).get(run.get("tool_id")) or rid,
                                sizes={str(a.get("artifact_id")): a.get("size") or 0
                                       for a in run.get("artifacts") or []})
