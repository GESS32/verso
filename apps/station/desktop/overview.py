"""Overview — is everything in order, and what to do if not. What needs the user comes first and only when
there is something; then the engines that run, the tasks that run, the queue and three readings. A card
that leads to a page is itself the button. Broken or unread is said as such, never as "nothing runs"."""
import time

import engines
import limits
import page as frame
import tasks

DAY = 24 * 3600
# key, its name, the key under the number; the third is the total of the memory or a temperature
READINGS = (("gpu_busy", "GPU load", "gpu_temp"), ("vram", "VRAM", "vram_total"), ("cpu", "CPU", "cpu_temp"))


def failed_lately(runs, now=None):
    """The tasks that failed within a day, newest first: an older failure is history, not news."""
    now = time.time() if now is None else now
    return [r for r in runs or [] if r.get("status") == "failed"
            and now - (tasks.moment(r.get("finished_at") or r.get("created_at")) or 0) < DAY]


def unread(data):
    """The last read of the tasks failed: there is no list, or only the one from before."""
    return data.get("runs") is None or bool(data["runs"].get("stale"))


def shape(station):
    """What rebuilds the page; the rest follows every poll in place."""
    d, runs = station.data, (station.data.get("runs") or {}).get("runs") or []
    return [unread(d), d.get("station") is None, d.get("station_error"), len(failed_lately(runs))]


def build(station, page):
    Gtk, tr = station.Gtk, station.tr
    frame.start(station, page, "Overview")
    if station.pending:
        page.append(station.pending_row())
    if not frame.ready(station, page):
        return
    read = station.data.get("runs")
    runs = (read or {}).get("runs") or []
    titles = {t["tool_id"]: t["title"] for t in (station.data.get("tools") or {}).get("tools") or []}
    notices(station, page, runs, titles)
    side = frame.columns(station, page, 2, even=True)      # what works and what waits, side by side
    side.append(engine_card(station))
    if read is not None:
        side.append(queue_card(station, read))
    for r in runs:
        if r.get("status") in ("running", "cancelling"):
            page.append(station.tasks.row(r, titles))
    row = Gtk.Box(spacing=12, homogeneous=True)     # three in a row at any width we support
    for reading in READINGS:
        row.append(reading_card(station, *reading))
    page.append(row)


def link(station, name, go):
    """A card that is a button: (the button, the box to fill)."""
    Gtk = station.Gtk
    inside = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
    b = station.named(Gtk.Button(child=inside), "go:" + name)
    b.add_css_class("card")
    b.connect("clicked", lambda _b: go())
    return b, inside


def head(station, text, *before, arrow=True):
    """The first line of a card that leads somewhere: its name, and an arrow at the edge."""
    line = station.Gtk.Box(spacing=8)
    title = station.plain_label(text, "big")
    title.set_hexpand(True)
    for w in (*before, title):
        line.append(w)
    if arrow:
        line.append(station.Gtk.Image(icon_name="go-next-symbolic"))
    return line


def notices(station, page, runs, titles):
    """What the user should know or decide, the most serious first."""
    Gtk, tr = station.Gtk, station.tr

    def notice(text, detail, tone, button=None):
        c = station.card()
        c.append(station.plain_label(text, "big"))
        if detail:
            c.append(station.plain_label(detail, tone))
        if button:
            button.set_halign(Gtk.Align.START)
            c.append(button)
        page.append(c)

    if station.data.get("station") is None:
        notice(tr("The station cannot tell about its engines"), str(station.data.get("station_error") or ""), "bad",
               station.named(station.button("Try again", station.read_soon), "go:again"))
    if unread(station.data):
        notice(tr("The list of tasks could not be read"), "", "bad",
               station.named(station.button("Try again", station.read_soon), "go:reread"))
    waits = [r for r in runs if r.get("wait_reason") == "engine_switch_needed"]
    if waits:
        page.append(station.tasks.row(waits[-1], titles, switch=True))      # the first in the line
        if len(waits) > 1:
            b = station.button(tr("More tasks wait for your answer: {n}", n=len(waits) - 1),
                               lambda: station.tasks.open("queued"), "flat")
            b.set_halign(Gtk.Align.START)
            page.append(station.named(b, "go:waits"))
    failed = failed_lately(runs)
    if failed:
        last = failed[0]
        notice(tr("Tasks with an error in the last 24 hours: {n}", n=len(failed)),
               titles.get(last["tool_id"], last["tool_id"]) + " \u2014 " + tasks.reason(tr, last), "bad",
               station.named(station.button("Show", lambda: station.tasks.open("failed")), "go:failed"))


def engine_card(station):
    """Every engine that runs or starts, one line each; none — who else holds the card, if anyone."""
    Gtk, tr = station.Gtk, station.tr
    b, inside = link(station, "engines", lambda: station.select("engines"))
    st = station.data.get("station")
    on = [e for e in (st or {}).get("engines") or [] if e.get("state") in engines.ON]
    for e in on:
        dot = Gtk.Box(valign=Gtk.Align.CENTER)
        dot.add_css_class("station-dot")
        dot.add_css_class("on" if e["state"] == "running" else "wait")
        inside.append(head(station, engines.name_of(e), dot, arrow=e is on[0]))
        words = station.plain_label("", "muted")
        inside.append(words)

        def follow(words=words, first=e):
            now = (station.data.get("station") or {}).get("engines") or []
            words.set_text(engines.about(station, next((x for x in now if x.get("engine_id") == first.get("engine_id")),
                                                       first)))
        follow()
        station.on_live(follow)
    if not on:
        inside.append(head(station, tr("Engines") if st is None else tr("Nothing running")))
        others = (st or {}).get("gpu_others")
        if others:
            inside.append(station.plain_label(tr("GPU taken by another process: {names}",
                                                 names=", ".join(map(str, others))), "muted"))
    if (st or {}).get("busy"):
        inside.append(station.plain_label(tr("The station is busy: {reason}", reason=str(st["busy"])), "warn"))
    return b


def queue_card(station, read):
    tr, counts = station.tr, tasks.run_counts(read.get("runs"))
    b, inside = link(station, "tasks", lambda: station.tasks.open("all"))
    inside.append(head(station, tr("Queue")))
    text = tr("{r} running · {q} waiting · {d} finished", r=counts["running"], q=counts["queued"],
              d=tasks.finished(read))
    if counts["failed"]:
        text += " \u00b7 " + tr("with errors: {n}", n=counts["failed"])
    inside.append(station.plain_label(text, "muted"))
    return b


def reading(station, stats, key, under):
    """(the number, the line under it); no data — a dash."""
    value, small = stats.get(key), stats.get(under)
    if key == "vram":
        return (("\u2014", "") if value is None else
                (frame.number(station, value / 2 ** 30, 1) + " " + station.tr("GB"),
                 station.tr("of {total} GB", total=frame.number(station, small / 2 ** 30, 1)) if small else ""))
    return "\u2014" if value is None else f"{value:.0f} %", "" if small is None else f"{small:.0f} °C"


def reading_card(station, key, name, under):
    """One reading with its last two minutes; over a limit of Settings it is marked by a sign as well as
    a colour, as on Monitoring, where the card leads."""
    import station as window
    tr = station.tr
    b, inside = link(station, key, lambda: station.select("monitoring"))
    b.set_tooltip_text(tr("The last 2 minutes"))
    title, value, small = station.label(name, "muted"), station.plain_label("", "value"), station.plain_label("", "muted")
    for w in (title, value, small):
        w.set_wrap(False)
        w.set_ellipsize(station.Pango.EllipsizeMode.END)
        inside.append(w)
    spark = window.spark_class(station.Gtk, station.Gdk, station.Graphene)()
    spark.add_css_class("station-spark")
    inside.append(spark)

    def mark(label, text, watched, number, total=None):
        level = limits.level(number, limits.marks(station.limits, watched, total))
        label.set_text(("\u26a0 " if level else "") + text)
        for tone, css in (("warn", "station-warn"), ("bad", "station-bad")):
            (label.add_css_class if level == tone else label.remove_css_class)(css)

    def follow():
        stats = station.data.get("stats") or {}
        total = stats.get("vram_total")
        number, below = reading(station, stats, key, under)
        if key == "vram":
            mark(value, number, "vram", stats.get("vram"), total)
            small.set_text(below)
        else:
            value.set_text(number)
            mark(small, below, under, stats.get(under))
        spark.set_samples(station.history[key], 0, total if key == "vram" else 100)
        b.update_property([station.Gtk.AccessibleProperty.LABEL],
                          [f"{tr(name)}: {value.get_text()} {small.get_text()}"])
    follow()
    station.on_live(follow)
    return b
