#!/usr/bin/python3
"""Storage — what the station's disk holds for Verso and how long it is kept: the space by category,
each a way into Files, the three spans of retention, and when the cleanup takes the next files.
A longer span is saved at once; a shorter one asks first and says what it would take. Nothing here
removes a file; only the janitor of the server does, on its own, once an hour."""
import time

import gallery
import page as frame
from link import day

MAX_DAYS = 36_500   # what the server accepts (http.rs, MAX_HISTORY_DAYS)
SPANS = (1, 7, 14, 30, 90)      # the ready ones; 0 is forever, and any other number can be typed
# a colour is a category, in the order the server lists them; told apart with any colour vision
# (checked, neighbours), the last one is the grey of "other"
CAT_PAINT = {False: ("#257DE0", "#F47230", "#00B894", "#F2A600", "#EE7FAC", "#9A9792"),
             True: ("#338CED", "#E76624", "#00A888", "#D28E05", "#E24D8B", "#9A9792")}
CATBAR = None   # the bar class, built once when the first page needs it


def kind_label(kind):
    """The category as the Files toolbar names it."""
    import files
    return dict(files.KINDS).get(kind) or str(kind or "?").capitalize()


def catbar_class():
    """Shares of a whole side by side, a colour each and a gap between them; with one share it is
    the coloured dot of a legend."""
    global CATBAR
    if CATBAR is None:
        from gi.repository import Adw, Gdk, Graphene, Gtk

        class CatBar(Gtk.Widget):
            __gtype_name__ = "StationCatBar"

            def __init__(self, parts, width=-1, height=14):
                super().__init__(valign=Gtk.Align.CENTER, overflow=Gtk.Overflow.HIDDEN)
                self.parts = parts          # (colour number, share)
                self.set_size_request(width, height)
                self.add_css_class("station-catbar")

            def do_snapshot(self, snapshot):
                paint = CAT_PAINT[Adw.StyleManager.get_default().get_dark()]
                gap = 2
                room = self.get_width() - gap * (len(self.parts) - 1)
                total = sum(size for _, size in self.parts) or 1
                x = 0.0
                for i, size in self.parts:
                    wide = max(1, room * size / total)
                    color = Gdk.RGBA()          # parse fills it in place; a class call is no color
                    color.parse(paint[min(i, len(paint) - 1)])
                    snapshot.append_color(color, Graphene.Rect().init(x, 0, wide, self.get_height()))
                    x += wide + gap

        CATBAR = CatBar
    return CATBAR


def shortens(old, new):
    """Whether a new span trims what the old one kept; 0 is forever, so any span trims it."""
    return new > 0 and (not old or new < old)


def share(size, total):
    """A part of the whole in words; what is there is never called nothing."""
    percent = 100 * size / total if total else 0
    return "< 1 %" if 0 < percent < 1 else f"{percent:.0f} %"


# ----- the page -----
def build(station, page):
    storage = station.data.get("storage")
    frame.start(station, page, "Storage")
    if not frame.ready(station, page):
        return
    if not isinstance(storage, dict):
        page.append(station.muted(station.tr("The station does not report its storage.")))
        return
    summary(station, page, storage)
    policy = station.policy("history")
    if policy:
        retention(station, page, storage, policy)


def link(station, title, subtitle, prefix, end, go):
    """A row that leads to another page: what, how much, and the arrow."""
    Adw, Gtk = station.Adw, station.Gtk
    row = Adw.ActionRow(title=station.tr(title), subtitle=subtitle, activatable=True)
    row.add_prefix(prefix)
    size = Gtk.Label(label=end)
    size.add_css_class("station-muted")
    row.add_suffix(size)
    row.add_suffix(Gtk.Image(icon_name="go-next-symbolic"))
    row.connect("activated", lambda _r: go())
    return row


def summary(station, box, storage):
    """How much Verso takes and what is left, the bar of the categories, and a row for each one
    that has anything; the hidden files are a part of the same space."""
    Adw, Gtk = station.Adw, station.Gtk
    total, count = storage.get("bytes") or 0, storage.get("files") or 0
    Bar = catbar_class()
    card = station.card()
    value = station.plain_label(gallery.human(station, total), "value")
    card.append(value)
    text = f"{count} {station.files_word(count)}"
    free = storage.get("free_bytes")
    if isinstance(free, (int, float)):
        text += " · " + station.tr("free on the disk: {size}", size=gallery.human(station, free))
    card.append(station.muted(text))
    kinds = [(i, c.get("kind"), c["bytes"]) for i, c in enumerate(storage.get("categories") or [])
             if (c.get("bytes") or 0) > 0]
    if kinds:
        card.append(Bar([(i, size) for i, _, size in kinds]))
    box.append(card)
    rows = Adw.PreferencesGroup()
    for i, kind, size in sorted(kinds, key=lambda k: -k[2]):
        rows.add(link(station, kind_label(kind), "", Bar([(i, 1)], 12, 12),
                      f"{gallery.human(station, size)} · {share(size, total)}",
                      lambda kind=kind: station.files.show(kind)))
    if storage.get("hidden_files"):
        n = storage["hidden_files"]
        rows.add(link(station, "Hidden", station.tr("Out of the list, but still on the disk"),
                      Gtk.Image(icon_name="view-conceal-symbolic"),
                      f"{n} {station.files_word(n)} · {gallery.human(station, storage.get('hidden_bytes') or 0)}",
                      lambda: station.select("hidden")))
    if kinds or storage.get("hidden_files"):
        box.append(rows)


def cleanup_text(station, storage, oldest, days, now=None):
    """What the cleanup of files does next, or None when it is off or has nothing in sight."""
    purge = storage.get("purge") or {}
    if not days:
        return None
    if purge.get("blocked"):
        return station.tr("The cleanup waits: a pipeline is unfinished.")
    if purge.get("files") and purge.get("file_days") == days:
        n = purge["files"]
        return station.tr("Within the hour the cleanup takes {files} · {size}",
                          files=f"{n} {station.files_word(n)}", size=gallery.human(station, purge.get("bytes") or 0))
    if not oldest:
        return None
    at = oldest / 1000 + days * 86400
    if at <= (now or time.time()):
        return None             # the numbers of the next read tell
    first = time.localtime(at)
    return station.tr("The first files go on {day}", day=f"{day(first)}, {time.strftime('%H:%M', first)}")


def retention(station, box, storage, policy):
    """The three spans. An old server has no span for the files, so none is offered there."""
    Adw, Gtk = station.Adw, station.Gtk
    group = Adw.PreferencesGroup(title=station.tr("Keep for"),
                                 description=station.tr("What is older goes by itself, for good. "
                                                        "Downloaded copies stay."))
    for key, title, subtitle in (
            ("file_days", "Files", "The hidden ones too; counted from the end of the task"),
            ("task_days", "Finished tasks", "Only the records go \u2014 the files stay for their own span"),
            ("journal_days", "Statistics", "Requests, readings and engine switches")):
        if key not in policy:
            continue
        now = policy[key]
        spans = sorted({*SPANS, now} - {0}) + [0]
        row = Adw.ActionRow(title=station.tr(title), subtitle=station.tr(subtitle))
        drop = Gtk.DropDown.new_from_strings([span_text(station, d) for d in spans]
                                             + [station.tr("Another span\u2026")])
        drop.set_selected(spans.index(now))
        drop.set_valign(Gtk.Align.CENTER)

        def picked(drop, _p, key=key, title=title, spans=spans, now=now):
            at = drop.get_selected()
            if at == len(spans):
                custom(station, title, now, lambda days: choose(station, key, title, now, days))
            else:
                choose(station, key, title, now, spans[at])

        drop.connect("notify::selected", picked)
        row.add_suffix(drop)
        group.add(row)
        if key == "file_days":
            text = cleanup_text(station, storage, station.data.get("oldest"), now)
            if text:
                note = Adw.ActionRow(title=text)
                note.add_prefix(Gtk.Image(icon_name="user-trash-symbolic"))
                note.add_css_class("station-note")
                group.add(note)
    box.append(group)


def span_text(station, days):
    return station.tr("Forever") if not days else station.tr("1 day") if days == 1 \
        else station.tr("{n} days", n=days)


def choose(station, key, title, now, days):
    """A span that keeps longer is saved; one that trims is saved after a yes, and a no puts the
    old one back. For files the server counts what would go; it counts nothing else."""
    if days == now:
        station.redraw_open()       # back from "another span" to the same one
        return
    save = lambda: station.save_policy("history", **{key: days})
    if not shortens(now, days):
        save()
        return

    def ask(text):
        station.confirm(text, save, danger=True, heading=station.tr(title) + ": " + span_text(station, days),
                        agree="Shorten the span", on_no=station.redraw_open)
    if key == "journal_days":
        ask(station.tr("Older statistics will be deleted for good."))
    elif key == "task_days":
        ask(station.tr("The records of older tasks will be deleted for good. Their files stay."))
    else:
        def told(answer):
            text = station.tr("Older files will be deleted for good, the hidden ones too.") + "\n\n"
            n = answer.get("files")
            if n is None:
                text += station.tr("The station does not answer; the estimate is unknown.")
            elif not n:
                text += station.tr("There are no such files now.")
            else:
                text += station.tr("Now that is {files} · {size}.", files=f"{n} {station.files_word(n)}",
                                   size=gallery.human(station, answer.get("bytes") or 0))
            ask(text)
        station.storage_preview(days, told)


def custom(station, title, now, use):
    """"Another span…": a number of its own, within what the server accepts."""
    Adw, Gtk = station.Adw, station.Gtk
    dialog = Adw.AlertDialog(heading=station.tr(title),
                             body=station.tr("From 0 (forever) to {max} days.", max=MAX_DAYS))
    entry = Gtk.SpinButton(adjustment=Gtk.Adjustment(lower=0, upper=MAX_DAYS, step_increment=1), numeric=True)
    entry.set_value(now or 0)
    entry.set_activates_default(True)
    dialog.set_extra_child(entry)
    dialog.add_response("cancel", station.tr("Cancel"))
    dialog.add_response("ok", station.tr("Choose"))
    dialog.set_default_response("ok")
    dialog.set_close_response("cancel")

    def answer(_d, r):
        station.dialog = None
        if r == "ok":
            entry.update()          # what was typed and not left yet counts
            use(entry.get_value_as_int())
        else:
            station.redraw_open()

    station.dialog = dialog
    dialog.connect("response", answer)
    dialog.present(station.win)
