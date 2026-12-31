#!/usr/bin/python3
"""Monitoring — four charts of this station over a chosen span: load, memory, power, temperature.

The past comes from the server's own journals (`/perf`, one reading a minute, and `/switches`), read
by the station off the GTK thread; the last hour is made of the readings the window took itself, one
every three seconds. The charts share one cursor: pointing at one of them puts every legend on the
same moment. Everything above "the widgets" is pure, so it is tested without a display."""
import bisect
import datetime
import math
import time

import limits
import page as frame

SPANS = (("15 minutes", 900), ("1 hour", 3600), ("6 hours", 6 * 3600), ("24 hours", 24 * 3600))
LIVE = 3600         # seconds of our own readings kept; anything older is the journal's
GAP = 180           # seconds without a reading that break the line, unless the journal is sparser
# title, unit, and the lines: name, key of the reading, colour. A colour is a thing, not a place in
# the list: 0 is the graphics card, 1 the processor and its memory, 2 what is left
CHARTS = (("Load", "pct", (("GPU", "gpu_busy", 0), ("CPU", "cpu", 1))),
          ("Memory", "gb", (("VRAM", "vram", 0), ("RAM", "ram", 1), ("Swap", "swap", 2))),
          ("Power", "watt", (("GPU", "gpu_w", 0), ("CPU", "cpu_w", 1), ("Total", "watts", 2))),
          ("Temperature", "temp", (("GPU", "gpu_temp", 0), ("GPU hotspot", "gpu_hot", 2),
                                   ("CPU", "cpu_temp", 1))))
TILES = (("GPU load", "gpu_busy", None, "pct"), ("VRAM", "vram", "vram_total", "gb"),
         ("GPU temperature", "gpu_temp", None, "temp"), ("Power", "watts", None, "watt"))
UNITS = {"pct": "%", "gb": "GB", "watt": "W", "temp": "°C"}
# told apart on a card of their own scheme with any colour vision (checked, all pairs)
COLORS = {False: ("#E0604A", "#2A78D6", "#A8328F"), True: ("#E0654D", "#3987E5", "#C85FB5")}
LEVELS = {False: ("#B26A00", "#C01C28"), True: ("#F8C146", "#FF7B63")}    # high, critical
EVENTS = {"start": "{name}: started", "stop": "{name}: stopped", "update": "{name}: updated"}
LEFT, RIGHT, TOP, BOTTOM = 40, 10, 8, 22   # the room of the axes around the plot, in pixels
X_STEPS = (60, 300, 600, 900, 1800, 3600, 7200, 3 * 3600, 6 * 3600, 12 * 3600, 24 * 3600)


def moment(text):
    """RFC 3339 as seconds, or None for anything that is no time."""
    try:
        return datetime.datetime.fromisoformat(str(text).replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


def trend(samples, switches):
    """The two journals, newest first as the server lists them, as `(seconds, row)` oldest first.
    A change the driver refused changed nothing, so it is not marked."""
    rows = [(t, r) for r in samples if (t := moment(r.get("at"))) is not None]
    events = [(t, r) for r in switches
              if r.get("outcome") == "ok" and (t := moment(r.get("at"))) is not None]
    return {"rows": sorted(rows, key=lambda p: p[0]), "events": sorted(events, key=lambda p: p[0])}


def merged(journal, live, since):
    """The readings of a span: the journal up to our own first one, and our own from there."""
    start = live[0][0] if live else math.inf
    return ([p for p in journal if since <= p[0] < start] + [p for p in live if p[0] >= since])


def gap_of(journal):
    """How long a silence is a hole: three readings of a journal that is sparser than ours."""
    steps = sorted(b[0] - a[0] for a, b in zip(journal, journal[1:]))
    return max(GAP, 3 * steps[len(steps) // 2]) if steps else GAP


def line_of(rows, key, kind):
    """One line: `(seconds, value)` in the unit of its chart, without the readings that lack it."""
    scale = 2 ** 30 if kind == "gb" else 1
    return [(t, r[key] / scale) for t, r in rows if isinstance(r.get(key), (int, float))]


def average(points, gap):
    """The mean over time, not over readings: our own come twenty times as often as the journal's,
    and would drown it otherwise. Holes count for nothing."""
    area = span = 0.0
    for (t1, v1), (t2, v2) in zip(points, points[1:]):
        if 0 < t2 - t1 <= gap:
            area += (v1 + v2) / 2 * (t2 - t1)
            span += t2 - t1
    if span:
        return area / span
    return sum(v for _, v in points) / len(points) if points else None


def segments(points, gap):
    """The line cut where nothing was read for longer than `gap`."""
    out = []
    for p in points:
        if not out or p[0] - out[-1][-1][0] > gap:
            out.append([])
        out[-1].append(p)
    return out


def thin(points, width):
    """At most two points a pixel, the lowest and the highest of it: a day costs no more to draw
    than an hour, and no spike is lost."""
    if len(points) <= 2 * width:
        return points
    t0, span = points[0][0], (points[-1][0] - points[0][0]) or 1
    out, column, low, high = [], None, None, None
    for p in points + [None]:
        at = None if p is None else int((p[0] - t0) / span * width)
        if at != column:
            if low is not None:
                out += [low] if low is high else sorted((low, high))
            column, low, high = at, p, p
        elif p is not None:
            low, high = min(low, p, key=lambda q: q[1]), max(high, p, key=lambda q: q[1])
    return out


def value_at(points, t, gap):
    """The reading nearest to a moment; None inside a hole."""
    i = bisect.bisect(points, (t,))
    near = min(points[max(0, i - 1):i + 1], key=lambda p: abs(p[0] - t), default=None)
    return near[1] if near is not None and abs(near[0] - t) <= gap / 2 else None


def scale(kind, values):
    """`(low, high, step)` of the vertical axis: round numbers, about four lines."""
    if kind == "pct":
        return 0, 100, 25
    top = max(values, default=0)
    if kind == "temp":
        return min(20, math.floor(min(values, default=20) / 20) * 20), \
            max(100, math.ceil(top / 20) * 20), 20
    raw = max(top, 1) / 4
    base = 10 ** math.floor(math.log10(raw))
    step = next(m * base for m in (1, 2, 5, 10) if m * base >= raw * 0.999)
    return 0, step * max(1, math.ceil(top / step - 1e-9)), step


def hours(t0, t1, width):
    """The marks of the time axis: round local times, no closer than their labels are wide."""
    room = max(1, width // 64)
    step = next((s for s in X_STEPS if (t1 - t0) / s <= room), X_STEPS[-1])
    shift = time.localtime(t1).tm_gmtoff
    t = math.ceil((t0 + shift) / step) * step - shift
    out = []
    while t <= t1:
        out.append(t)
        t += step
    return out


def text_of(station, value, kind):
    if value is None:
        return "\u2014"
    return f"{frame.number(station, value, 1 if kind == 'gb' else 0)} {station.tr(UNITS[kind])}"


# ----- the widgets -----
PLOT = None         # the widget classes, built once when the first page is


def plot_class():
    """The chart and its cursor. The cursor is a widget of its own over the chart, so following the
    pointer never draws the lines again."""
    global PLOT
    if PLOT is not None:
        return PLOT
    from gi.repository import Adw, Gdk, Graphene, Gsk, Gtk

    def rgba(text, alpha=1.0):
        c = Gdk.RGBA()
        c.parse(text)
        c.alpha = alpha
        return c

    def faded(color, alpha):
        c = color.copy()
        c.alpha *= alpha
        return c

    def palette():
        return COLORS[Adw.StyleManager.get_default().get_dark()]

    class Plot(Gtk.Widget):
        __gtype_name__ = "StationPlot"

        def __init__(self, kind):
            super().__init__(hexpand=True, vexpand=True)
            self.kind, self.lines, self.events = kind, [], []   # lines: (points, colour)
            self.t0, self.t1, self.gap = 0, 1, GAP
            self.low, self.high, self.step = scale(kind, [])
            self.point = "."                # the decimal mark of the axis
            self.marks = (None, None)       # the thresholds of the first line, the card's

        def show(self, lines, events, t0, t1, gap, marks=(None, None)):
            self.marks = marks
            self.lines, self.events, self.t0, self.t1, self.gap = lines, events, t0, t1, gap
            self.low, self.high, self.step = scale(self.kind,
                                                   [v for pts, _ in lines for _, v in pts])
            self.queue_draw()

        def room(self):
            return (max(1, self.get_width() - LEFT - RIGHT),
                    max(1, self.get_height() - TOP - BOTTOM))

        def x(self, t):
            return LEFT + (t - self.t0) / (self.t1 - self.t0) * self.room()[0]

        def y(self, v):
            return TOP + (1 - (v - self.low) / (self.high - self.low)) * self.room()[1]

        def do_measure(self, orientation, for_size):
            return (200, 300, -1, -1) if orientation == Gtk.Orientation.HORIZONTAL \
                else (150, 170, -1, -1)

        def write(self, snapshot, text, x, y, align):
            layout = self.create_pango_layout(text)
            w, h = layout.get_pixel_size()
            x = min(x - w * align, self.get_width() - w)
            snapshot.save()
            snapshot.translate(Graphene.Point().init(x, y if align == 0.5 else y - h / 2))
            snapshot.append_layout(layout, self.get_color())
            snapshot.restore()

        def do_snapshot(self, snapshot):
            w, h = self.room()
            ink = self.get_color()
            v = self.low
            while v <= self.high + self.step / 100:
                y = round(self.y(v))
                snapshot.append_color(faded(ink, 0.18), Graphene.Rect().init(LEFT, y, w, 1))
                self.write(snapshot, f"{v:g}".replace(".", self.point), LEFT - 8, y, 1)
                v += self.step
            for t in hours(self.t0, self.t1, w):
                snapshot.append_color(faded(ink, 0.1), Graphene.Rect().init(round(self.x(t)), TOP, 1, h))
                self.write(snapshot, time.strftime("%H:%M", time.localtime(t)), self.x(t), TOP + h + 4, 0.5)
            dash = Gsk.Stroke.new(1)
            dash.set_dash([4, 3])
            for t, _row in self.events:
                b = Gsk.PathBuilder()
                b.move_to(round(self.x(t)) + 0.5, TOP)
                b.line_to(round(self.x(t)) + 0.5, TOP + h)
                snapshot.append_stroke(b.to_path(), dash, ink)
            for value, color in zip(self.marks, LEVELS[Adw.StyleManager.get_default().get_dark()]):
                if value is not None and self.low <= value <= self.high:
                    snapshot.append_color(rgba(color, 0.8),
                                          Graphene.Rect().init(LEFT, round(self.y(value)), w, 1))
            pen = Gsk.Stroke.new(2)
            pen.set_line_join(Gsk.LineJoin.ROUND)
            pen.set_line_cap(Gsk.LineCap.ROUND)
            snapshot.push_clip(Graphene.Rect().init(LEFT, 0, w, TOP + h + 1))
            for points, color in reversed(self.lines):   # the first line, the card's, stays on top
                for part in segments(points, self.gap):
                    line, area = Gsk.PathBuilder(), Gsk.PathBuilder()
                    first, last = self.x(part[0][0]), self.x(part[-1][0])
                    area.move_to(first, TOP + h)
                    for i, (t, value) in enumerate(thin(part, w)):
                        (line.line_to if i else line.move_to)(self.x(t), self.y(value))
                        area.line_to(self.x(t), self.y(value))
                    if first == last:       # one lonely reading is a dot
                        line.line_to(first + 0.5, self.y(part[0][1]))
                    area.line_to(last, TOP + h)
                    area.close()
                    snapshot.append_fill(area.to_path(), Gsk.FillRule.WINDING,
                                         rgba(palette()[color], 0.1))
                    snapshot.append_stroke(line.to_path(), pen, rgba(palette()[color]))
            snapshot.pop()

    class Cursor(Gtk.Widget):
        __gtype_name__ = "StationPlotCursor"

        def __init__(self, plot):
            super().__init__(can_target=False)
            self.plot, self.at = plot, None      # the moment, or None while nothing is pointed at

        def do_snapshot(self, snapshot):
            p = self.plot
            if self.at is None:
                return
            snapshot.append_color(faded(self.get_color(), 0.6),
                                  Graphene.Rect().init(round(p.x(self.at)), TOP, 1, p.room()[1]))
            for points, color in p.lines:
                v = value_at(points, self.at, p.gap)
                if v is not None:
                    b = Gsk.PathBuilder()
                    b.add_circle(Graphene.Point().init(p.x(self.at), p.y(v)), 4)
                    snapshot.append_fill(b.to_path(), Gsk.FillRule.WINDING, rgba(palette()[color]))

    class Swatch(Gtk.Widget):
        __gtype_name__ = "StationSwatch"

        def __init__(self, color):
            super().__init__(valign=Gtk.Align.CENTER)
            self.color = color
            self.set_size_request(14, 4)

        def do_snapshot(self, snapshot):
            snapshot.append_color(rgba(palette()[self.color]),
                                  Graphene.Rect().init(0, 0, self.get_width(), self.get_height()))

    PLOT = (Plot, Cursor, Swatch)
    return PLOT


def title_of(station, target):
    """The engine or the action by the title the station gives it, else its id."""
    st = station.data.get("station") or {}
    names = {e.get("engine_id"): e.get("title") for e in st.get("engines") or []}
    names.update({a.get("action_id"): a.get("title") for a in st.get("actions") or []})
    return names.get(target) or str(target or "?")


def event_text(station, row):
    """One mark in words."""
    name, pattern = title_of(station, row.get("target")), EVENTS.get(row.get("kind"))
    return station.tr(pattern, name=name) if pattern else name


def build(station, box):
    """The page: the span, four numbers of this moment, four charts. It is built once and then
    refreshed in place on every poll, so the pointer never loses what it reads."""
    Gtk, Pango = station.Gtk, station.Pango
    Plot, Cursor, Swatch = plot_class()
    state = {"frac": None}         # where the pointer is across the plot, 0..1
    charts, tiles = [], []

    frame.start(station, box, "Monitoring")
    if not frame.ready(station, box):
        return
    box.append(station.segments([(name, name) for name, _ in SPANS], station.journals.span, "Period",
                                station.journals.set_span))
    note = station.muted("")
    note.set_wrap(False)
    note.set_ellipsize(Pango.EllipsizeMode.END)
    box.append(note)

    def flow(most):
        f = Gtk.FlowBox(homogeneous=True, selection_mode=Gtk.SelectionMode.NONE,
                        min_children_per_line=1, max_children_per_line=most,
                        column_spacing=12, row_spacing=12)
        box.append(f)
        return f

    def put(into, card):
        child = Gtk.FlowBoxChild(child=card, focusable=False)
        into.append(child)

    row = flow(4)
    row.set_min_children_per_line(2)
    for name, key, total, kind in TILES:
        card = station.card()
        card.append(station.label(name, "muted"))
        value = station.label("", "value")
        value.set_wrap(False)
        value.set_ellipsize(Pango.EllipsizeMode.END)
        card.append(value)
        tiles.append((value, key, total, kind))
        put(row, card)

    grid = flow(2)
    grid.set_vexpand(True)
    for title, kind, lines in CHARTS:
        card = station.card()
        card.append(station.plain_label(f"{station.tr(title)}, {station.tr(UNITS[kind])}", "big"))
        plot = Plot(kind)
        plot.point = "," if station.language == "ru" else "."
        plot.add_css_class("station-muted")
        plot.update_property([Gtk.AccessibleProperty.LABEL], [station.tr(title)])
        cursor = Cursor(plot)
        over = Gtk.Overlay(child=plot)
        over.add_overlay(cursor)
        card.append(over)
        legend = Gtk.Grid(column_spacing=12, row_spacing=2)
        heads = []
        for col, text in enumerate(("Now", "Average", "Peak"), start=2):
            lab = station.muted(station.tr(text))
            lab.set_wrap(False)
            lab.set_xalign(1)
            lab.set_width_chars(9)
            legend.attach(lab, col, 0, 1, 1)
            heads.append(lab)
        cells = []
        for i, (name, key, color) in enumerate(lines, start=1):
            legend.attach(Swatch(color), 0, i, 1, 1)
            lab = station.muted(station.tr(name))
            lab.set_wrap(False)
            lab.set_ellipsize(Pango.EllipsizeMode.END)
            lab.set_hexpand(True)
            legend.attach(lab, 1, i, 1, 1)
            three = []
            for col in (2, 3, 4):
                value = station.plain_label("")
                value.set_wrap(False)
                value.set_xalign(1)
                legend.attach(value, col, i, 1, 1)
                three.append(value)
            cells.append((key, color, three))
        if len(lines) < 3:           # as tall as its neighbours, so the plots of a row line up
            legend.attach(station.plain_label(" "), 1, 3, 1, 1)
        card.append(legend)
        put(grid, card)
        charts.append((plot, cursor, kind, heads[0], cells))

        def moved(_c, x, _y, plot=plot):
            state["frac"] = min(1.0, max(0.0, (x - LEFT) / plot.room()[0]))
            point()

        def left(_c):
            state["frac"] = None
            point()

        motion = Gtk.EventControllerMotion()
        motion.connect("enter", moved)
        motion.connect("motion", moved)
        motion.connect("leave", left)
        plot.add_controller(motion)

    def pair(key):
        """The thresholds of a reading in the unit of its chart."""
        total = (station.data.get("stats") or {}).get("vram_total")
        return limits.marks(station.limits, key, total and total / 2 ** 30)

    def write(label, key, value, text):
        """A number, marked by a sign as well as a colour once it is over a threshold."""
        level = limits.level(value, pair(key))
        label.set_text(("\u26a0 " if level else "") + text)
        for name, css in (("warn", "station-warn"), ("bad", "station-bad")):
            (label.add_css_class if level == name else label.remove_css_class)(css)

    def point():
        """Every legend on the moment under the pointer, or on the newest reading without one."""
        plot = charts[0][0]
        at = None if state["frac"] is None else plot.t0 + state["frac"] * (plot.t1 - plot.t0)
        clock = "%H:%M:%S" if plot.t1 - plot.t0 <= LIVE else "%H:%M"
        head = station.tr("Now") if at is None else time.strftime(clock, time.localtime(at))
        cur = station.data.get("stats") or {}
        for plot, cursor, kind, first, cells in charts:
            first.set_text(head)
            cursor.at = at
            cursor.queue_draw()
            for (key, _color, three), (points, _) in zip(cells, plot.lines):
                if at is None:
                    now = line_of([(0, cur)], key, kind)
                    value = now[0][1] if now else None
                else:
                    value = value_at(points, at, plot.gap)
                write(three[0], key, value, text_of(station, value, kind))
        near = None
        if at is not None and plot.events:
            near = min(plot.events, key=lambda e: abs(e[0] - at))
            if abs(plot.x(near[0]) - plot.x(at)) > 8:
                near = None
        if near is not None:
            note.set_text(time.strftime("%H:%M", time.localtime(near[0])) + " · "
                          + event_text(station, near[1]))
        else:
            note.set_text(station.tr("Dashed lines are engine and mode changes: point at one")
                          if plot.events else "")

    def refresh():
        cur = station.data.get("stats") or {}
        for value, key, total, kind in tiles:
            now = line_of([(0, cur)], key, kind)
            text = text_of(station, now[0][1] if now else None, kind)
            if now and total and cur.get(total):
                text = f"{frame.number(station, now[0][1], 1)} / {text_of(station, cur[total] / 2 ** 30, kind)}"
            write(value, key, now[0][1] if now else None, text)
        past = station.data.get("trend") or {"rows": [], "events": []}
        end = time.time()
        since = end - dict(SPANS)[station.journals.span]
        rows, gap = merged(past["rows"], station.live_rows, since), gap_of(past["rows"])
        events = [e for e in past["events"] if e[0] >= since]
        for plot, _cursor, kind, _first, cells in charts:
            lines = [(line_of(rows, key, kind), color) for key, color, _ in cells]
            plot.show(lines, events, since, end, gap, pair(cells[0][0]))
            for (key, _color, three), (points, _) in zip(cells, lines):
                three[1].set_text(text_of(station, average(points, gap), kind))
                peak = max((v for _, v in points), default=None)
                write(three[2], key, peak, text_of(station, peak, kind))
        point()

    refresh()
    station.on_live(refresh)
