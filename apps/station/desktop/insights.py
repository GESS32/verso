"""Statistics: what the journals say about a period — four numbers, the requests over time, who sent
them, the engine switches, and a log with the reasons of what went wrong.

No GI import at load time — every widget comes from the station object.
"""
import datetime
import statistics
import time

import journals
import link
import monitoring
import page as frame
from page import number

MAX_DAYS = 36500
TOP = 5             # names of a split, the rest is one row
READ_MIN, WROTE_MIN = 2048, 16      # tokens of an answer that tell a speed, as in the station driver (strata.rs)
LATE = 0.1          # records that begin later than this part of the period are said to
GOOD, BAD = ("ok", "succeeded"), ("error", "failed")
KINDS = ("done", "cancelled", "error")          # of a bar, from the bottom up
SPLITS = (("model", "Models"), ("client", "Programs"), ("device_name", "Devices"))
ONLY = (("all", "All"), ("requests", "Requests"), ("switches", "Engines"), ("errors", "With errors"))
EVENTS = {"start": "{name}: start", "stop": "{name}: stop", "update": "{name}: update"}
WORDS = {"ok": "Done", "succeeded": "Done", "refused": "not run", "failed": "failed", "cancelled": "cancelled",
         "error": "error"}


# ----- the numbers, without a display -----
def _num(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    return float(value)


def _rows(value, key):
    """None when the journal key is missing — that is not an empty journal."""
    if not isinstance(value, dict) or not isinstance(value.get(key), list):
        return None
    return [row for row in value[key] if isinstance(row, dict)]


def _values(rows, key):
    return [v for v in (_num(row.get(key)) for row in rows) if v is not None]


def stamp(row):
    """An ISO time string, or None — numbers are never handed to the clock."""
    for key in ("created_at", "at"):
        value = row.get(key)
        if isinstance(value, str) and value:
            return value
    return None


def kind_of(row):
    outcome = row.get("outcome")
    return "done" if outcome in GOOD else "cancelled" if outcome == "cancelled" else "error"


def summary(rows):
    """The headline numbers of the requests. Not every answer carries its tokens, so how many did goes
    with their sum; the time is of the answers that came, not of the ones cut short."""
    counts = dict.fromkeys(KINDS, 0)
    for row in rows:
        counts[kind_of(row)] += 1
    counted = [r for r in rows if _num(r.get("prompt_tokens")) is not None or _num(r.get("completion_tokens")) is not None]
    spent = sorted(v / 1000 for v in _values([r for r in rows if kind_of(r) == "done"], "duration_ms"))
    return {**counts, "all": len(rows), "counted": len(counted),
            "in": sum(_values(counted, "prompt_tokens")), "out": sum(_values(counted, "completion_tokens")),
            "median": statistics.median(spent) if spent else None,
            "slow": spent[min(len(spent) - 1, int(len(spent) * 0.95))] if len(spent) >= 20 else None}


def buckets(rows, period, now):
    """The requests by local hours of a day, by local days of a longer period: [(start, {kind: n})],
    the empty ones among them."""
    seconds = journals.period_seconds(period)
    first = datetime.datetime.fromtimestamp(now - seconds)
    if seconds <= 24 * 3600:
        t = first.replace(minute=0, second=0, microsecond=0).timestamp()
        starts = []
        while t <= now:
            starts.append(t)
            t += 3600
    else:
        day, starts = first.date(), []
        while (t := datetime.datetime.combine(day, datetime.time()).timestamp()) <= now:
            starts.append(t)
            day += datetime.timedelta(days=1)       # by the calendar: a day is not always 24 hours
    out = [(t, dict.fromkeys(KINDS, 0)) for t in starts]
    for row in rows:
        at = monitoring.moment(stamp(row))
        if at is None:
            continue
        place = next((n for t, n in reversed(out) if t <= at), None)
        if place is not None:
            place[kind_of(row)] += 1
    return out


def split(rows, key, most=TOP):
    """([(name, n)] the most frequent first, how many are under other names, how many have none)."""
    counts, nameless = {}, 0
    for row in rows:
        if row.get(key):
            counts[str(row[key])] = counts.get(str(row[key]), 0) + 1
        else:
            nameless += 1
    ranked = sorted(counts.items(), key=lambda item: (-item[1], item[0]))
    if len(ranked) == most + 1:
        most += 1           # one name is no longer than the word for the rest
    return ranked[:most], sum(n for _, n in ranked[most:]), nameless


def speed(rows):
    """Tokens a second over all the rows together, so a long answer weighs more than a short one, and how many
    rows told it. A short top-up of the prompt or an answer of a few words tells nothing about the engine."""
    out, told = {}, set()
    for key, least in (("read", READ_MIN), ("generated", WROTE_MIN)):
        pairs = [(i, _num(r.get(key + "_tokens")), _num(r.get(key + "_ms"))) for i, r in enumerate(rows)]
        pairs = [p for p in pairs if p[1] is not None and p[1] >= least and p[2]]
        out[key] = sum(n for _, n, _ in pairs) * 1000 / sum(ms for _, _, ms in pairs) if pairs else None
        told.update(i for i, _, _ in pairs)
    return {**out, "count": len(told)}


def speeds(rows, updates=()):
    """[(model, its speed, (when, before, after) or None)], the most used first. The last one is the newest of
    the engine's `updates` with answers of this model on both sides: what the update changed."""
    models = {}
    for r in rows:
        if r.get("model"):
            models.setdefault(str(r["model"]), []).append(r)
    out = []
    for name, own in models.items():
        whole, change = speed(own), None
        if not whole["count"]:
            continue
        for at in sorted(updates, key=monitoring.moment, reverse=True):
            t = monitoring.moment(at)
            sides = [speed([r for r in own if (monitoring.moment(stamp(r)) or 0) >= t] if after else
                           [r for r in own if (monitoring.moment(stamp(r)) or t) < t]) for after in (False, True)]
            if all(s["count"] for s in sides):
                change = (at, *sides)
                break
        out.append((name, whole, change))
    return sorted(out, key=lambda m: (-m[1]["count"], m[0]))


def engine_numbers(rows):
    """Only what really started tells how long a start takes: a stop is quick and a refusal instant."""
    starts = [r for r in rows if r.get("kind", "start") == "start" and r.get("outcome") in GOOD]
    spent = _values(starts, "duration_ms")
    return {"starts": len(starts), "average": sum(spent) / len(spent) / 1000 if spent else None,
            "failed": sum(r.get("outcome") in BAD for r in rows),
            "refused": sum(r.get("outcome") == "refused" for r in rows)}


def log_rows(requests, switches, only):
    """Both journals as (is it a request, row), newest first: the raw stamps sort, never the words."""
    rows = [(True, r) for r in requests if only != "switches"] + [(False, r) for r in switches if only != "requests"]
    if only == "errors":
        rows = [p for p in rows if p[1].get("outcome") in BAD]
    return sorted(rows, key=lambda p: stamp(p[1]) or "", reverse=True)


# ----- the words -----
def duration(station, seconds):
    if seconds is None:
        return "\u2014"
    if 0 <= seconds < 0.1:
        return "< " + station.tr("{n} s", n=number(station, 0.1, 1))
    size, unit = ((1, "{n} s") if seconds < 60 else (60, "{n} min") if seconds < 3600 else (3600, "{n} h"))
    value = seconds / size
    return station.tr(unit, n=number(station, value, 1 if value < 10 else 0))


def when(station, stamp):
    """The station's own clock formatting; nothing when there is no time to tell."""
    try:
        return station.h["when"](stamp, time.time())
    except (TypeError, ValueError, KeyError):
        return "\u2014"


def _clock(t):
    now = time.localtime()
    at = time.localtime(t)
    return ("" if at[:3] == now[:3] else link.day(at) + " ") + time.strftime("%H:%M", at)


def entry(station, request, row):
    """(what ran, how it ended, the colour of that, why, how long) of one record."""
    outcome, why = str(row.get("outcome") or "?"), row.get("detail")
    if request:
        name = " \u00b7 ".join(str(v) for v in (row.get("client") or row.get("device_name"), row.get("model")) if v) or "?"
        if why is not None and str(why).isdigit():
            why = f"HTTP {why}"
    else:
        name = monitoring.title_of(station, row.get("target") or row.get("kind"))
        if row.get("kind") in EVENTS:
            name = station.tr(EVENTS[row["kind"]], name=name)
        if row.get("preset"):
            engine = next((e for e in (station.data.get("station") or {}).get("engines") or []
                           if e.get("engine_id") == row.get("target")), {})
            name += " \u00b7 " + next((str(p["title"]) for p in engine.get("presets") or []
                                       if p.get("preset_id") == row["preset"] and p.get("title")), str(row["preset"]))
    spent = _num(row.get("duration_ms"))
    return (name, station.tr(WORDS[outcome]) if outcome in WORDS else outcome,
            "good" if outcome in GOOD else "bad" if outcome in BAD else "muted",
            None if outcome in GOOD or not why else str(why),
            duration(station, None if spent is None or outcome == "refused" else spent / 1000))


# ----- the widgets -----
BARS = None         # the chart class, built once when the first page is


def bars_class():
    """Bars of requests over time on the axes of Monitoring: blue what was answered, grey what was
    cancelled, red the errors on top, never too thin to be seen."""
    global BARS
    if BARS is not None:
        return BARS
    from gi.repository import Adw, Gdk, Graphene, Gsk
    Plot = monitoring.plot_class()[0]

    def rgba(text):
        c = Gdk.RGBA()
        c.parse(text)
        return c

    def color(kind):
        dark = Adw.StyleManager.get_default().get_dark()
        return rgba({"done": monitoring.COLORS[dark][1], "error": monitoring.LEVELS[dark][1],
                     "cancelled": "#9A9996" if dark else "#77767B"}[kind])

    class Bars(Plot):
        __gtype_name__ = "StationBars"

        def __init__(self):
            super().__init__("count")
            self.set_vexpand(False)
            self.bins, self.days = [], False

        def fill(self, bins, days):
            self.bins, self.days = bins, days
            top = max((sum(n.values()) for _, n in bins), default=0)
            self.low, _, step = monitoring.scale("count", [top])
            self.step = max(1, step)
            self.high = self.step * max(1, -(-top // self.step))
            self.queue_draw()

        def at(self, x):
            """The bar under the pointer: its whole column, not only what is painted."""
            i = int((x - monitoring.LEFT) // (self.room()[0] / max(1, len(self.bins))))
            return self.bins[i] if x >= monitoring.LEFT and i < len(self.bins) else None

        def label(self, t):
            return link.day(time.localtime(t)) if self.days else time.strftime("%H:%M", time.localtime(t))

        def do_snapshot(self, snapshot):
            w, h = self.room()
            left, top, ink = monitoring.LEFT, monitoring.TOP, self.get_color()
            line = ink.copy()
            line.alpha *= 0.18
            v = 0
            while v <= self.high:
                y = round(self.y(v))
                snapshot.append_color(line, Graphene.Rect().init(left, y, w, 1))
                self.write(snapshot, f"{v:g}", left - 8, y, 1)
                v += self.step
            slot = w / max(1, len(self.bins))
            every = max(1, -(-52 // slot))              # as many labels as have room
            wide = max(2, min(36, slot - 2))
            for i, (t, counts) in enumerate(self.bins):
                x = left + i * slot + (slot - wide) / 2
                if i % every == 0:
                    self.write(snapshot, self.label(t), x + wide / 2, top + h + 4, 0.5)
                y = top + h
                parts = [(k, counts[k]) for k in KINDS if counts[k]]
                for j, (kind, n) in enumerate(parts):
                    tall = max(3, n / self.high * h)
                    y -= tall
                    room = Graphene.Rect().init(x, y, wide, tall - (1 if j and tall > 3 else 0))
                    last = j == len(parts) - 1
                    r = Graphene.Size().init(min(4, wide / 2, tall), min(4, wide / 2, tall)) if last else Graphene.Size().init(0, 0)
                    flat = Graphene.Size().init(0, 0)
                    shape = Gsk.RoundedRect()
                    shape.init(room, r, r, flat, flat)
                    snapshot.push_rounded_clip(shape)
                    snapshot.append_color(color(kind), room)
                    snapshot.pop()

    class Key(monitoring.plot_class()[2]):
        __gtype_name__ = "StationBarsKey"

        def do_snapshot(self, snapshot):
            snapshot.append_color(color(self.color), Graphene.Rect().init(0, 0, self.get_width(), self.get_height()))

    BARS = (Bars, Key)
    return BARS


def _line(station, text, css="muted", tip=True):
    """One line of text that is cut, never wider than its card, and whole in the tooltip."""
    lab = station.plain_label(text, css) if css else station.plain_label(text)
    lab.set_wrap(False)
    lab.set_ellipsize(station.Pango.EllipsizeMode.END)
    if tip:
        lab.set_tooltip_text(text)
    return lab


def _value(station, text, caption="", css="name"):
    """A number at the end of a row, and under it what it counts."""
    cell = station.Gtk.Box(orientation=station.Gtk.Orientation.VERTICAL, valign=station.Gtk.Align.CENTER, margin_start=12)
    for words, style in ((text, css), (caption, "muted")):
        if words:
            lab = _line(station, words, style, tip=False)
            lab.set_ellipsize(station.Pango.EllipsizeMode.NONE)
            lab.set_halign(station.Gtk.Align.END)
            cell.append(lab)
    return cell


def record(station, request, row, name=None):
    """One record as a row: what ran, when and why it did not work, how it ended and how long it took."""
    ran, result, css, why, spent = entry(station, request, row)
    return frame.row(station, name or ran, " \u00b7 ".join(filter(None, (when(station, stamp(row)), why))),
                     _value(station, result, spent, css))


def _tiles(station, box, items):
    """Numbers side by side, two in a row where four do not fit: the name, the number, what it is of."""
    Gtk = station.Gtk
    flow = Gtk.FlowBox(homogeneous=True, selection_mode=Gtk.SelectionMode.NONE, min_children_per_line=2,
                       max_children_per_line=4, column_spacing=12, row_spacing=12)
    for name, value, under, css in items:
        card = station.card()
        card.append(_line(station, station.tr(name)))
        lab = _line(station, value, "value", tip=False)
        if css:
            lab.add_css_class(css)
        card.append(lab)
        small = station.plain_label(under, "muted")
        small.set_max_width_chars(20)
        card.append(small)
        flow.append(Gtk.FlowBoxChild(child=card, focusable=False))
    box.append(flow)


def _headline(station, box, rows):
    tr, s = station.tr, summary(rows)
    share = s["error"] / s["all"] * 100
    if not s["counted"]:
        tokens = tr("tokens are not recorded")
    else:
        tokens = tr("in\u00a0{a} \u00b7 out\u00a0{b}", a=number(station, s["in"]), b=number(station, s["out"]))
        if s["counted"] < s["all"]:
            tokens += "\n" + tr("counted in {n} of {total} requests", n=number(station, s["counted"]),
                                total=number(station, s["all"]))
    _tiles(station, box, [
        ("Requests", number(station, s["all"]), tr("cancelled: {n}", n=number(station, s["cancelled"])), None),
        ("Errors", number(station, s["error"]),
         tr("{n}% of requests", n=("< " + number(station, 0.1, 1)) if 0 < share < 0.1 else number(station, share, 1 if 0 < share < 10 else 0)),
         "station-bad" if s["error"] else None),
        ("Median answer time", duration(station, s["median"]),
         tr("5% took longer than {time}", time=duration(station, s["slow"])) if s["slow"] is not None else "", None),
        ("Tokens", number(station, s["in"] + s["out"]) if s["counted"] else "\u2014", tokens, None)])


def _chart(station, box, rows):
    Gtk, tr, period = station.Gtk, station.tr, station.journals.period
    days = journals.period_seconds(period) > 24 * 3600
    Bars, Key = bars_class()
    bins = buckets(rows, period, time.time())
    names = {"done": tr("Answered"), "cancelled": tr("Cancelled"), "error": tr("Errors")}
    keys = Gtk.Box(spacing=12)
    for kind in KINDS:
        if any(n[kind] for _, n in bins):
            one = Gtk.Box(spacing=6)
            mark = Key(kind)
            mark.set_size_request(10, 10)
            one.append(mark)
            one.append(_line(station, names[kind], tip=False))
            keys.append(one)
    title = tr("Requests by day" if days else "Requests by hour")
    group = frame.group(station, box, title, keys)
    card = station.card()
    chart = Bars()
    chart.add_css_class("station-muted")
    chart.fill(bins, days)

    def words(bin_):
        t, n = bin_
        return chart.label(t) + "\n" + "\n".join(f"{names[k]}: {number(station, n[k])}" for k in KINDS if n[k] or k == "done")

    def tip(_w, x, _y, _keyboard, tooltip):
        found = chart.at(x)
        if found is None:
            return False
        tooltip.set_text(words(found))
        return True
    chart.set_has_tooltip(True)
    chart.connect("query-tooltip", tip)
    chart.update_property([Gtk.AccessibleProperty.LABEL, Gtk.AccessibleProperty.DESCRIPTION],
                          [title,
                           "; ".join(words(b).replace("\n", ", ") for b in bins if sum(b[1].values()))])
    card.append(chart)
    group.add(card)


def _split_card(station, box, rows):
    """Who the requests are from: the name, its share as a bar, the number. The nameless are last."""
    Gtk, tr, j = station.Gtk, station.tr, station.journals
    rows_of = frame.group(station, box, tr("Where requests go"), station.segments(SPLITS, j.by, "Where requests go",
                                                                                  lambda by: j.choose(by=by)))
    named, others, nameless = split(rows, j.by)
    lines = [(name, n) for name, n in named]
    if others:
        lines.append((tr("Other"), others))
    if nameless:
        lines.append((tr("Not identified"), nameless))
    for name, n in lines:
        bar = Gtk.ProgressBar(valign=Gtk.Align.CENTER, fraction=n / len(rows))
        bar.set_size_request(120, -1)
        bar.add_css_class("station-thin")
        bar.update_property([Gtk.AccessibleProperty.LABEL], [name])
        count = _value(station, number(station, n))
        count.set_size_request(40, -1)          # the bars of all the rows end in one place
        rows_of.add(frame.row(station, name, "", bar, count))


def _speed_card(station, box, rows, switches):
    """How fast each model reads and writes, and what the last update of its engine changed."""
    tr = station.tr
    chats = [e.get("engine_id") for e in (station.data.get("station") or {}).get("engines") or [] if e.get("kind") == "chat"]
    updates = [stamp(r) for r in switches if r.get("kind") == "update" and r.get("outcome") in GOOD
               and r.get("target") in chats and monitoring.moment(stamp(r)) is not None]
    found = speeds(rows, updates)
    if not found:
        frame.group(station, box, tr("Speed of the models"), text=tr("No answer in this period has told its speed"))
        return
    rate = lambda v: number(station, v, 1 if v is not None and v < 100 else 0)
    told = sum(whole["count"] for _, whole, _ in found)
    group = frame.group(station, box, tr("Speed of the models"), text="" if told == len(rows) else tr(
        "Speed is known for {n} of {total} requests of the period", n=number(station, told), total=number(station, len(rows))))
    for name, whole, change in found:
        lines = [f"{tr('Answers')}: {number(station, whole['count'])}"]
        if change:
            at, before, after = change
            words = [tr(title, a=rate(before[key]), b=rate(after[key]))
                     for key, title in (("read", "reading {a} \u2192 {b}"), ("generated", "generation {a} \u2192 {b}"))
                     if before[key] is not None and after[key] is not None]
            if words:
                lines.append(tr("Update {when}: {words}", when=when(station, at), words=" \u00b7 ".join(words)))
        group.add(frame.row(station, name, "\n".join(lines), _value(station, rate(whole["read"]), tr("Reading, tok/s")),
                            _value(station, rate(whole["generated"]), tr("Generation, tok/s"))))


def _missing(station, key, off, empty):
    """Why a list has no numbers: not read, not kept by this station, turned off, or nothing yet."""
    tr, features = station.tr, (station.data.get("status") or {}).get("features")
    if key in (station.data.get("journals_failed") or []) and not (
            key != "switches" and isinstance(features, list) and key not in features):
        text = "This journal could not be read"         # the note on top has the button
    elif station.data.get(key) is None:
        text = "This journal is not available on this station"
    else:
        text = "This journal is off \u2014 nothing is recorded" if off else empty
    return tr(text)


def _cut(station, journal, count, since):
    """Said plainly when the period was cut short: how much of it is counted, and from when."""
    if isinstance(journal, dict) and journal.get("truncated"):
        return station.tr("Only the latest {count} entries, since {when}", count=number(station, count), when=when(station, since))
    return ""


def _switches_card(station, box, rows, off):
    tr, title = station.tr, station.tr("Engine switches")
    if not rows:
        frame.group(station, box, title, text=_missing(station, "switches", off, "No switches in this period"))
        return
    group = frame.group(station, box, title, text=_cut(station, station.data.get("switches"), len(rows), stamp(rows[-1])))
    n = engine_numbers(rows)
    for name, value, css in (("Starts", number(station, n["starts"]), "name"),
                             ("Average start", duration(station, n["average"]), "name"),
                             ("Errors", number(station, n["failed"]), "bad" if n["failed"] else "name")):
        group.add(frame.row(station, tr(name), "", _value(station, value, css=css)))
    if n["refused"]:
        group.add(frame.row(station, tr("Stopped by a question or a condition of the station"), "",
                            _value(station, number(station, n["refused"]))))


def _perf_card(station, box, perf, off, sampling):
    """The load in two rows; the charts are on Monitoring, where they lead."""
    tr, title = station.tr, station.tr("Station load")
    if not perf or not perf["count"]:
        frame.group(station, box, title, text=_missing(station, "perf", off or not sampling, "No samples in this period"))
        return
    group = frame.group(station, box, title, text=_cut(station, perf, perf["count"], perf["since"]))
    for which, name in enumerate(("Average", "Peak")):
        words = []
        for key, what, unit, digits, size in (("gpu_busy", "GPU", "%", 0, 1), ("cpu", "CPU", "%", 0, 1),
                                              ("vram", "VRAM", "GB", 1, 2 ** 30), ("watts", "", "W", 0, 1)):
            if perf.get(key):
                words.append(f"{tr(what) if what else ''} {number(station, perf[key][which] / size, digits)}\u00a0{tr(unit)}".strip())
        line = frame.row(station, tr(name), " \u00b7 ".join(words), station.Gtk.Image(icon_name="go-next-symbolic"))
        line.set_activatable(True)
        line.connect("activated", lambda _r: station.select("monitoring"))
        group.add(station.named(line, f"go:load:{name}"))


def _log_card(station, box, requests, switches):
    """The records themselves, the newest first, as many as were asked for."""
    tr, j = station.tr, station.journals
    rows = log_rows(requests, switches, j.only)
    group = frame.group(station, box, tr("Log"), station.segments(
        ONLY, j.only, "Show", lambda only: j.choose(only=only, shown=journals.LOG), equal=False),
        text="" if rows else tr("No errors in this period" if j.only == "errors" else "No records in this period"))
    for request, row in rows[:j.shown]:
        group.add(record(station, request, row))
    if len(rows) > j.shown:
        more = station.button(tr("Show more ({n})", n=number(station, len(rows) - j.shown)),
                              lambda: j.choose(shown=j.shown + 2 * journals.LOG), "flat")
        more.set_halign(station.Gtk.Align.CENTER)
        more.set_margin_top(6)
        group.add(station.named(more, "go:log:more"))


def _status(station, page, policy, oldest):
    """Under the period: since when there are records, when they were read, what failed, what is off."""
    tr, data, words = station.tr, station.data, []
    seconds = journals.period_seconds(station.journals.period)
    at = monitoring.moment(oldest)
    if at is not None and at - (time.time() - seconds) > seconds * LATE:
        words.append(tr("Records since {when}", when=when(station, oldest)))
    if data.get("journals_at"):
        words.append(tr("updated at {when}", when=_clock(data["journals_at"])))
    if words:
        text = " \u00b7 ".join(words)
        page.append(station.plain_label(text[0].upper() + text[1:], "muted"))

    def note(text, button):
        card = station.card()
        card.append(station.plain_label(text))
        button.set_halign(station.Gtk.Align.START)
        card.append(button)
        page.append(card)
    features = (data.get("status") or {}).get("features")
    failed = [k for k in data.get("journals_failed") or []
              if k == "switches" or not isinstance(features, list) or k in features]
    if failed:
        old = any(data.get(k) is not None for k in failed)
        text = tr("Could not read: {names}.", names=", ".join(tr(JOURNAL_TITLES[k]) for k in failed))
        note(text + (" " + tr("The numbers shown are from the last time.") if old else ""),
             station.named(station.button("Try again", lambda: station.journals.read(fresh=True)), "go:again"))
    off = [k for k in JOURNAL_TITLES if policy.get(k) is False]
    if off:
        def there():
            station.section = "Monitoring"
            station.select("settings")
        note(tr("Not recorded now: {names}. What is already kept is shown.",
                names=", ".join(tr(JOURNAL_TITLES[k]) for k in off)),
             station.named(station.button("Open settings", there), "go:settings"))


def build(station, page):
    """The page over what journals.Journals read; nothing here touches prompts or files."""
    data, j = station.data, station.journals
    history = data.get("history") if isinstance(data.get("history"), dict) else {}
    policy = history.get("policy") if isinstance(history.get("policy"), dict) else {}
    frame.start(station, page, "Statistics")
    if not frame.ready(station, page):
        return
    page.append(station.segments([(name, name) for name, _ in journals.PERIODS], j.period, "Period", j.set_period))
    if data.get("journals_for") != j.period and not any(k in data for k in ("requests", "perf", "switches")):
        page.append(station.muted("Loading\u2026"))      # no answer for this period yet
        return
    requests, switches = _rows(data.get("requests"), "requests"), _rows(data.get("switches"), "switches")
    perf = data.get("perf")
    stamps = [stamp(rows[-1]) for rows in (requests, switches) if rows] + [(perf or {}).get("since")]
    _status(station, page, policy, min(filter(None, stamps), default=None))
    if requests:
        if words := _cut(station, data["requests"], len(requests), stamp(requests[-1])):
            page.append(station.muted(words))
        _headline(station, page, requests)
        _chart(station, page, requests)
        _speed_card(station, page, requests, switches or [])
        _split_card(station, page, requests)
    else:
        frame.group(station, page, station.tr("Requests"), text=_missing(
            station, "requests", policy.get("requests") is False, "No requests in this period"))
    _perf_card(station, page, perf, policy.get("perf") is False, not history or (_num(history.get("perf_every")) or 0) > 0)
    _switches_card(station, page, switches, policy.get("switches") is False)
    _log_card(station, page, requests or [], switches or [])


def _put(page, widget):
    for name in ("add", "append"):
        method = getattr(page, name, None)
        if callable(method):
            method(widget)
            return


def _days_value(value):
    number = _num(value)
    return 0 if number is None else int(number)


def _days(station, value):
    if value <= 0:
        return station.tr("forever")
    return station.tr("{n} days", n=value)


def _switch(station, title, subtitle, active, unavailable):
    row = station.Adw.SwitchRow()
    row.set_title(station.tr(title))
    row.set_subtitle(station.tr("Not available on this station") if unavailable
                     else station.tr(subtitle))
    row.set_active(bool(active))  # the saved value stays, even when greyed out
    row.set_sensitive(not unavailable)
    return row


def _spin(station, title, subtitle, value):
    row = station.Adw.SpinRow()
    row.set_title(station.tr(title))
    row.set_subtitle(station.tr(subtitle))
    row.set_adjustment(station.Gtk.Adjustment(value=float(_days_value(value)), lower=0,
                                              upper=MAX_DAYS, step_increment=1,
                                              page_increment=30, page_size=0))
    row.set_digits(0)
    return row


JOURNAL_TITLES = {"requests": "Requests", "perf": "Performance", "switches": "Engine switches"}


def _record(station, key, on):
    """A journal is turned on or off at once. Off only stops new records, so what it already holds is
    asked about; closing the question keeps it."""
    station.save_policy("history", **{key: on})
    if not on:
        station.confirm(station.tr("The journal \u201c{name}\u201d is off. Delete what it has already recorded too? "
                                   "This cannot be undone.", name=station.tr(JOURNAL_TITLES[key])),
                        lambda: station.journals.clear(key), danger=True,
                        heading="Delete the records?", agree="Delete records", refuse="Keep records")


def settings(station, page):
    """The journal flags of this machine, each sent when it is touched. How long the journals are
    kept is set on the Storage page: here is only the way there."""
    Adw, Gtk = station.Adw, station.Gtk
    group = Adw.PreferencesGroup(title=station.tr("Journals"))
    _put(page, group)
    saved = station.policy("history")
    if saved is None:  # nothing known: no switches are built, nothing can be sent
        group.add(station.muted(station.tr("Journal settings are not available on this station")))
        return
    history = station.data["history"]
    every = _num(history.get("perf_every"))
    for key, title, subtitle, off in (
            ("requests", "Record requests", "Model, result, time and token counts \u2014 never the prompts.",
             not history.get("requests_available", True)),
            ("perf", "Record performance", "CPU, GPU, memory and power samples.", every is None or every <= 0),
            ("switches", "Record engine switches", "What was started, how it ended and how long it took.",
             False)):
        row = _switch(station, title, subtitle, saved.get(key, True), off)
        row.connect("notify::active", lambda r, _p, key=key: _record(station, key, r.get_active()))
        group.add(row)
    days = _days_value(saved.get("journal_days"))
    keep = Adw.ActionRow(title=station.tr("Keep the statistics"), activatable=True,
                         subtitle=station.tr("Set on the Storage page"))
    span = station.muted(_days(station, days))
    span.set_wrap(False)
    keep.add_suffix(span)
    keep.add_suffix(Gtk.Image(icon_name="go-next-symbolic"))
    keep.connect("activated", lambda _r: station.select("storage"))
    group.add(keep)


MAX_CHECK_HOURS = 24 * 365       # the server refuses more (http.rs, MAX_CHECK_HOURS)
MAX_IDLE_MINUTES = 7 * 24 * 60


def update_settings(station, page):
    """The engine update policy of this station (`/admin/updates`), sent as it is changed."""
    group = station.Adw.PreferencesGroup(title=station.tr("Engine updates"))
    _put(page, group)
    saved = station.policy("updates")
    if saved is None or "auto" not in saved:
        group.add(station.muted(station.tr("Update settings are not available on this station")))
        return
    auto = _switch(station, "Update engines automatically",
                   "Only when the station is idle: no tasks and a quiet chat. Off \u2014 updates are only shown. "
                   "One engine can be left out on its card in Engines.",
                   saved.get("auto"), False)
    hours = _spin(station, "Check for updates (hours)", "0 means only when asked.", saved.get("check_hours"))
    hours.get_adjustment().set_upper(MAX_CHECK_HOURS)
    quiet = _spin(station, "Quiet chat before an update (minutes)",
                  "A running engine restarts only after this long without chat requests.",
                  saved.get("idle_minutes"))
    quiet.get_adjustment().set_upper(MAX_IDLE_MINUTES)
    quiet.set_sensitive(auto.get_active())      # it means nothing while updates are only shown

    def on_auto(row, _p):
        quiet.set_sensitive(row.get_active())
        station.save_policy("updates", auto=row.get_active())
    auto.connect("notify::active", on_auto)
    hours.connect("notify::value", lambda r, _p: station.save_policy("updates", check_hours=int(r.get_value())))
    quiet.connect("notify::value", lambda r, _p: station.save_policy("updates", idle_minutes=int(r.get_value())))
    for row in (auto, hours, quiet):
        group.add(row)
