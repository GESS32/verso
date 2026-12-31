#!/usr/bin/python3
"""Verso Station — this station's own window: native GTK4 + libadwaita, in a process of its own.

Every number on screen comes from the Verso server on this machine — runs, engines and their
actions, sensors, paired devices — and what it does not answer is shown as missing, never invented.
Live graphs are drawn with Gtk.Snapshot, since there is no cairo binding. Downloads, engine starts and
updates run in threads and only report back; nothing destructive happens at startup.
"""
import http.client, json, os, shutil, subprocess, sys, threading, time
import urllib.error, urllib.parse

import link
from link import LANG_FILE, LANGS, config_dir, load_language

APP_ID = "org.verso.Station"
ROOT = os.path.dirname(os.path.dirname(os.path.realpath(__file__)))
ICONS = os.path.join(ROOT, "icons")
POLL = 3.0          # seconds between reads of the server
HISTORY = 40        # samples kept for the sparklines
VIEWS = (("overview", "view-grid-symbolic", "Overview"),
         ("monitoring", "verso-monitoring-symbolic", "Monitoring"),
         ("statistics", "x-office-spreadsheet-symbolic", "Statistics"),
         ("engines", "applications-engineering-symbolic", "Engines"),
         ("tools", "applications-utilities-symbolic", "Tools"),
         ("actions", "media-playback-start-symbolic", "Actions"),
         ("tasks", "view-list-symbolic", "Tasks"),
         ("devices", "network-wireless-symbolic", "Devices"),
         ("gallery", "folder-symbolic", "Files"),
         ("hidden", "view-conceal-symbolic", "Hidden"),
         ("storage", "drive-harddisk-symbolic", "Storage"),
         ("settings", "emblem-system-symbolic", "Settings"))
METRICS = (("VRAM", "vram", "vram_total", "gb"), ("RAM", "ram", "ram_total", "gb"),
           ("CPU", "cpu", None, "pct"), ("GPU load", "gpu_busy", None, "pct"),
           ("GPU power", "gpu_w", None, "watt"), ("Power", "watts", None, "watt"))
# the parts of the Settings page
SECTIONS = ("General", "Network", "Monitoring", "Engines")
START_WAIT = 20.0    # seconds the server is given to answer after a start from this window
SAVE_WAIT = 700      # milliseconds without another change before a setting is sent
ACTIVE = "/runs?status=queued,running,cancelling&limit=200"   # and the ones not over, however old
THEMES = {"system": "default", "light": "prefer-light", "dark": "prefer-dark"}
THEME_FILE = "station-theme"   # the saved colour scheme: one word in a file of its own
SIZE_FILE, SIZES = "station-window", ("window", "maximized")     # how the window opens
CSS = """
@define-color accent_color #ED735C;
@define-color accent_bg_color #ED735C;
@define-color accent_fg_color #241311;
/* libadwaita takes the accent of its own widgets, the switches and the buttons, from these two */
:root { --accent-bg-color: #ED735C; --accent-fg-color: #241311; }
.station { background: @window_bg_color; }
.station .side { padding: 10px 8px; background: alpha(@window_fg_color, 0.04); }
.station .side button { min-width: 44px; min-height: 40px; box-shadow: none; }
.station .side button.station-update { margin: 0 4px 4px; padding: 4px 8px; font-size: .875em; }
.station .side button.sel { background: @accent_color; color: #241311; font-weight: 700;
                            box-shadow: none; }
.station .side button.sel .station-muted { color: #241311; }
.station .page { padding: 22px 26px; }
.station .page .card { padding: 14px 16px; border-radius: 12px; background: @card_bg_color;
                        box-shadow: 0 1px 3px alpha(@window_fg_color, 0.12); }
.station .page button { box-shadow: none; }
/* the selected pill carries the coral itself: dark ink on coral keeps the contrast light and dark */
.station .page button.sel, .station .pager button.sel { background: @accent_color; color: #241311;
                                                        font-weight: 700; }
.station .pager { padding-bottom: 10px; }
.station .page .linked button.pill { padding-left: 14px; padding-right: 14px; }
.station .page flowboxchild { padding: 0; }
.station .page .station-tile { padding: 8px; border-radius: 12px; background: @card_bg_color;
                               box-shadow: 0 1px 3px alpha(@window_fg_color, 0.12); }
/* one file of the manager: one card, one row of the list — the same corners as every card */
.station .page .station-card, .station .page .station-row { padding: 8px 10px; border-radius: 12px;
                               background: @card_bg_color; border: 2px solid transparent;
                               box-shadow: 0 1px 3px alpha(@window_fg_color, 0.12); }
.station .page .station-row { padding: 4px 10px; }
.station .page .station-heads button { padding: 0; min-height: 22px; font-weight: 400; }
.station .page .station-key { padding: 2px 8px; border-radius: 6px; font-size: 12px;
                              background: alpha(@window_fg_color, 0.08); }
/* the first lines of a text and the play sign over a frame, in the picture area of a tile */
.station .page .station-page { font-family: monospace; font-size: 9px; font-weight: 400; padding: 6px 8px;
                               border-radius: 8px; background: alpha(@window_fg_color, 0.05); }
.station .page .station-play { padding: 10px; border-radius: 99px; color: white; background: rgba(0,0,0,0.55); }
/* the marked file: the coral frame and nothing else moves — the geometry stays as it was */
.station .page .picked { border-color: @accent_color; }
.station .page .card.picked { outline: 2px solid @accent_color; outline-offset: -2px; }
/* the check of a file waits under the pointer; both controls stay readable over any picture */
.station .page .station-check { opacity: 0; margin: 6px; padding: 3px; border-radius: 8px; }
.station .page .station-file:hover .station-check, .station .page .station-check:focus-visible,
.station .page.picking .station-check { opacity: 1; }
.station .page overlay.station-file > .station-check, .station .page overlay.station-file > .station-more {
    background: alpha(@window_bg_color, 0.8); }
.station .page overlay.station-file > .station-more { margin: 6px; border-radius: 8px; }
.station .page .station-more > button { min-width: 28px; min-height: 28px; padding: 0; }
.station .page .station-menu { padding: 4px; }
.station .page .station-menu button { padding: 6px 10px; font-weight: 400; }
.station .page .station-menu separator { margin: 5px 0; }
.station .page .station-menu-head { padding: 2px 10px; }
.station .page .station-menu .station-remove { color: @error_color; }
.station .page .station-filters button.pill { padding: 4px 14px; min-height: 28px; }
.station .page .station-result { padding: 4px 10px 4px 4px; font-weight: 400; }
.station .page .station-found > .card { outline: 2px solid @accent_color; }
.station .station-band { border: 1px solid @accent_color; border-radius: 4px; background: alpha(@accent_color, 0.18); }
/* the bar of a selection: no taller than the pager it stands beside */
.station .station-float { padding: 3px 6px 3px 14px; border-radius: 12px;
                          /* the colour of a card is see-through in the dark: laid over the window's
                             own it is the same colour, and nothing shows from under the bar */
                          background: linear-gradient(@card_bg_color, @card_bg_color), @window_bg_color;
                          box-shadow: 0 1px 3px rgba(0,0,0,0.2), 0 4px 14px rgba(0,0,0,0.25); }
.station .station-float button.destructive-action { background: @destructive_bg_color; color: @destructive_fg_color; }
.station .station-float button.destructive-action:hover { background: shade(@destructive_bg_color, 1.1); }
.station .station-float button.destructive-action:disabled { background: alpha(@window_fg_color, 0.08);
                                                             color: @window_fg_color; }
.station .station-float button { min-height: 32px; }
.station .page .station-catbar { border-radius: 4px; }
/* the pairing dialog is presented on the window, not on a page */
.station-qr { border-radius: 12px; }
.station-code { font-family: monospace; font-size: 1.6em; font-weight: 700; letter-spacing: 1px; }
.station .page .station-note { background: alpha(@accent_color, 0.12); }
/* one scale, scoped to the pages: the page title strongest, then the card titles */
.station .page .station-title { font-size: 1.5em; font-weight: 800; }
.station .page .station-big { font-size: 1.1em; font-weight: 700; }
.station .page .station-name { font-size: 1em; font-weight: 700; }
.station .page .station-value { font-size: 1.45em; font-weight: 800;
                                font-variant-numeric: tabular-nums; }
/* the selection toolbar of a page: it wraps instead of widening the window at 640 */
.station .page .station-bar { padding: 8px 10px; border-radius: 12px;
                              background: alpha(@window_fg_color, 0.06); }
.station .page .station-bar button { min-height: 30px; padding-left: 10px; padding-right: 10px; }
/* groups side by side: a heading alone starts as high as one with a description under it */
.station .page preferencesgroup .header.single-line { min-height: 0; margin-bottom: 6px; }
/* the words under a row are as large as every other caption; at the size of libadwaita the first line of a
   longer one loses its top */
.station .page row label.subtitle { font-size: .875em; }
/* the state of an engine: grey when it is off; the words beside it say the same */
.station .page .station-dot { min-width: 10px; min-height: 10px; border-radius: 99px;
                              background: alpha(@window_fg_color, 0.3); }
.station .page row.expander:checked image.expander-row-arrow { color: @accent_color; }
.station .page .station-dot.on { background: @success_color; }
.station .page .station-dot.wait { background: @warning_color; }
/* the red of libadwaita on its own tint is too faint in the dark */
.station .page button.destructive-action { color: mix(@destructive_color, @window_fg_color, 0.35); }
/* a card that leads to a page is a button and still looks like a card */
.station .page button.card { font-weight: 400; }
.station .page button.card:hover { background: linear-gradient(alpha(@window_fg_color, 0.05), alpha(@window_fg_color, 0.05)), @card_bg_color; }
/* a little ink in the coral: on white it alone is under 3:1 */
.station .station-spark { color: mix(@accent_color, @window_fg_color, 0.12); }
.station .station-muted { color: alpha(@window_fg_color, 0.72); font-size: .875em; }
/* the outcome of a record: the colour of libadwaita, so it reads in both schemes */
.station .page .station-good { color: @success_color; font-weight: 700; }
.station .page .station-bad { color: @error_color; font-weight: 700; }
.station .page .station-warn { color: @warning_color; font-weight: 700; }
/* the text field of the task form: in a dialog, not on a page */
textview.station-long, textview.station-long text { background: transparent; }
.station .page progressbar.station-thin { min-height: 6px; }
"""

CLASS_ALIAS = {"title": "station-title", "big": "station-big", "name": "station-name",
               "value": "station-value", "muted": "station-muted", "spark": "station-spark",
               "good": "station-good", "bad": "station-bad", "warn": "station-warn"}


def load_choice(name, choices, default):
    """One saved word; a missing, unreadable or unknown file simply means the default."""
    try:
        with open(os.path.join(config_dir(), name), encoding="utf-8") as f:
            value = f.read().strip()
    except (OSError, ValueError):
        return default
    return value if value in choices else default


def save_choice(name, choices, value):
    """Written beside the file and moved into place, so no reader ever sees half of it. A folder
    that is missing or read-only leaves the choice in memory for this run only."""
    if value not in choices:
        return
    folder, tmp = config_dir(), os.path.join(config_dir(), name + ".tmp")
    try:
        os.makedirs(folder, exist_ok=True)
        with open(tmp, "w", encoding="utf-8") as f:
            f.write(value)
        os.replace(tmp, os.path.join(folder, name))
    except OSError:
        pass


def load_theme():
    return load_choice(THEME_FILE, THEMES, "system")


def save_theme(mode):
    save_choice(THEME_FILE, THEMES, mode)


def save_language(lang):
    save_choice(LANG_FILE, LANGS, lang)


def shared():
    """What the window asks the station with, by name: a test puts its own in place of some."""
    return dict(vars(link))


def spark_levels(samples, lo=None, hi=None, width=HISTORY):
    """History as bar heights 0..1 for the sparkline; a None sample stays a gap, lo/hi fix the scale."""
    tail = samples[-width:]
    vals = [s for s in tail if s is not None]
    if not vals:
        return [None] * len(tail)
    if lo is None:
        lo = min(vals)
    if hi is None:
        hi = max(vals)
    span = hi - lo
    if span < 1e-9:
        return [0.5 if s is not None else None for s in tail]
    return [None if s is None else min(1.0, max(0.0, (s - lo) / span)) for s in tail]


SPARK = None      # the sparkline widget class, built once when the window is made


def spark_class(Gtk, Gdk, Graphene):
    """The sparkline widget class, built when GTK is there: one bar per sample, drawn with
    Gtk.Snapshot, since there is no cairo binding to draw with."""
    global SPARK
    if SPARK is None:
        class Spark(Gtk.Widget):
            __gtype_name__ = "StationSpark"

            def __init__(self):
                super().__init__()
                self.samples, self.lo, self.hi = [], None, None
                self.set_size_request(-1, 36)
                self.set_hexpand(True)

            def set_samples(self, samples, lo=None, hi=None):
                self.samples, self.lo, self.hi = list(samples), lo, hi
                self.queue_draw()

            def do_measure(self, orientation, for_size):
                if orientation == Gtk.Orientation.HORIZONTAL:
                    return 8, 8, -1, -1
                return 36, 36, -1, -1

            def do_snapshot(self, snapshot):
                w, h = self.get_width(), self.get_height()
                levels = spark_levels(self.samples, self.lo, self.hi)
                if w <= 0 or h <= 0 or not levels:
                    return
                step = w / HISTORY           # right-aligned: one slot per sample
                bar = max(1.0, step - 1)     # a pixel between bars
                x = w - len(levels) * step
                for level in levels:
                    if level is not None:
                        bh = max(1.0, level * h)
                        snapshot.append_color(self.get_color(),
                                              Graphene.Rect().init(x, h - bh, bar, bh))
                    x += step

        SPARK = Spark
    return SPARK


VOLATILE = ("speed", "run", "runs", "progress", "estimate", "ts", "timestamp", "at")


def stable(value):
    """A copy of a server structure without what moves on every poll — speeds, timestamps and run
    counters — so a page is drawn again only when what it shows really changed."""
    if isinstance(value, dict):
        return {k: stable(v) for k, v in value.items()
                if not any(k == bad or k.endswith("_" + bad) for bad in VOLATILE)}
    if isinstance(value, list):
        return [stable(v) for v in value]
    return value


class Station:
    """The window. `Station(ui=False)` builds the data model only, which is what a mock smoke test
    needs: importing this module starts no GTK, no thread and no request."""


    def __init__(self, app=None, ui=True, helpers=None):
        self.h = helpers if helpers is not None else shared()
        # a label that only carries a name — a file, an engine — is never run through the formatter
        self.tr = lambda text, **kw: (text if not kw and ("{" in text or "}" in text)
                                      else self.h["tr"](text, **kw))
        self.data = {"up": False}
        self.started = None         # when this window asked for the server to start, until it answers
        self.history = {k: [] for _, k, _, _ in METRICS}
        self.selected, self.saved = "overview", {}
        self.spots, self.band_off = {"gallery": {}, "hidden": {}, "tasks": {}}, None   # the tiles by id; ends a frame
        self.halt = threading.Event()       # set: the download under way stops at its next chunk
        self.unfinished = None              # the path of its copy until the file is whole
        self.batch, self.names = "", {}     # the "3/12" of a batch download; the file names seen, by id
        self.read_again = False     # the query changed during a read: read once more after it
        self.search = {}             # the search field of each Files page: it outlives every redraw
        self.unfolded = set()        # the folds left open, by name: they outlive every redraw
        self.preset_sel = {}         # engine id -> the preset chosen there and not started yet
        self.job = None              # (engine id, verb, since): our request to an engine under way
        self.job_errors = {}         # engine id -> why the last request to it failed
        # a window built under another application id — a smoke test — keeps nothing: it neither
        # restores a saved scheme nor writes one back
        self.prefs = app is not None and app.get_application_id() == APP_ID
        import files
        import journals
        import marks
        import tasks
        self.marks = marks.Marks(self)
        self.files = files.FilesPage(self, config_dir() if self.prefs else None)
        self.tasks = tasks.TasksPage(self)
        self.journals = journals.Journals(self)
        self.dialog = None         # the one open over the window
        self.section = SECTIONS[0]
        self.drafts, self.saving = {}, {}   # policy: its unsent changes, and the timer that sends them
        import limits
        self.limits = limits.load(config_dir()) if self.prefs else dict(limits.DEFAULTS)
        self.theme = load_theme() if self.prefs else "system"   # with the system by default
        self.language = load_language() if self.prefs else "ru"
        self.size = load_choice(SIZE_FILE, SIZES, "window") if self.prefs else "window"
        set_lang = self.h.get("set_language") if hasattr(self.h, "get") else None
        if set_lang:
            set_lang(self.language)   # the helpers, and with them Accept-Language, follow it
        self.acting = None           # the id of the station action that runs now
        self.station_at = float("-inf")     # when the station was asked last; -inf: ask at the next read
        self.station_tasks = self.had_tasks = False
        self.busy, self.polling, self.sigs, self.pages = None, False, {}, {}
        self.tools_reading = self.tools_again = False     # see tools.read()
        self.tools_open = set()      # the tools whose rows are open on their page
        self.task_drafts = {}        # what was last typed into the form of a tool, until the window closes
        self.live_rows = []          # (seconds, stats): our own readings, the last hour of them
        self.templates_due = True   # what engines can be added, read when their page is opened
        self.pending = None        # a switch asked for later, made once the queue is clear
        self.live, self.building = {}, None   # live updaters of the page being built
        if ui:
            self.build(app)

    # ----- interface -----
    def build(self, app):
        import gi
        gi.require_version("Gtk", "4.0")
        gi.require_version("Adw", "1")
        from gi.repository import Adw, Gdk, Gio, GLib, Graphene, Gtk, Pango
        self.Gtk, self.Pango, self.Adw, self.Gio, self.GLib, self.Gdk, self.Graphene, self.app = \
            Gtk, Pango, Adw, Gio, GLib, Gdk, Graphene, app
        Gtk.IconTheme.get_for_display(Gdk.Display.get_default()).add_search_path(ICONS)
        css = Gtk.CssProvider()
        css.load_from_data(CSS.encode())
        Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), css,
                                                  Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        self.settings = Adw.StyleManager.get_default()
        self.apply_theme()      # the saved scheme is in place before the first window is shown
        w = self.win = Adw.ApplicationWindow(application=app)
        w.connect("close-request", lambda _w: self.download_drop())
        w.set_default_size(900, 650)      # also what it goes back to from the whole screen
        if self.size == "maximized":
            w.maximize()
        w.set_title(self.tr("Verso Station"))
        w.set_icon_name("verso")
        w.add_css_class("station")
        bar = Adw.HeaderBar()
        logo = os.path.join(ICONS, "verso.svg")
        if os.path.exists(logo):
            logo_img = Gtk.Image.new_from_file(logo)
            logo_img.set_pixel_size(26)
            bar.pack_start(logo_img)
        self.note_label = Gtk.Label(xalign=0, wrap=False, max_width_chars=36,
                                    ellipsize=self.Pango.EllipsizeMode.END)
        self.note_label.add_css_class("station-muted")
        self.title = Adw.WindowTitle.new(self.tr("Verso Station"), "")
        bar.set_title_widget(self.title)
        self.halt_button = self.button("Cancel", self.download_stop, "flat")
        self.halt_button.set_tooltip_text(self.tr("Stop the download"))
        self.halt_button.set_visible(False)
        bar.pack_end(self.halt_button)      # beside the note that tells how far it is
        bar.pack_end(self.note_label)
        body = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL)
        body.append(self.sidebar())
        self.stack = Adw.ViewStack()
        self.pager_slot = {}
        for name, _, label in VIEWS:
            scroll = Gtk.ScrolledWindow(hexpand=True, vexpand=True)
            scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
            page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
            page.add_css_class("page")
            scroll.set_child(page)
            if name in ("gallery", "hidden"):
                # the pager lives below the scroller, pinned: it is always on screen, even when
                # the page is taller than the window
                slot = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
                slot.add_css_class("pager")   # outside .page, so it is styled by its own name
                column = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
                column.append(scroll)
                column.append(slot)
                self.stack.add_named(column, name)
                self.pager_slot[name] = slot
            else:
                self.stack.add_named(scroll, name)
            if name in self.spots:
                import files as files_mod
                files_mod.rubber_band(self, name, scroll)
            self.pages[name] = page
        import tasks
        # after the layout, when the cards have their places: a redraw and a scroll both come here
        view = self.pages["tasks"].get_parent().get_parent().get_vadjustment()
        for sig in ("value-changed", "changed"):
            view.connect(sig, lambda _a: GLib.idle_add(tasks.read_thumbs, self) and None)
        view.connect("value-changed", lambda _a: GLib.idle_add(tasks.read_older, self) and None)    # a scroll alone
        # the bar of a selection floats in the corner, so nothing moves when it opens; marks.place()
        # keeps it off the page numbers
        content = Gtk.Overlay(child=self.stack)
        self.band = Gtk.Box(halign=Gtk.Align.START, valign=Gtk.Align.START, can_target=False, visible=False)
        self.band.add_css_class("station-band")     # the frame of files.rubber_band()
        content.add_overlay(self.band)
        self.marks.bar = self.marks.build_bar()
        self.marks.bar.set_visible(False)
        content.add_overlay(self.marks.bar)
        body.append(content)
        self.toasts = Adw.ToastOverlay(child=body)
        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        root.append(bar)
        root.append(self.toasts)
        w.set_content(root)
        group = Gio.SimpleActionGroup()
        for name, cb in (("update", self.update), ("downloads", self.open_downloads),
                         ("pair", self.pair), ("server", self.server),
                         ("pick-all", self.marks.add_all), ("unpick", self.marks.unpick),
                         ("pick-delete", self.marks.delete_marked), ("find", self.files_find)):
            action = Gio.SimpleAction.new(name, None)
            action.connect("activate", lambda _a, _param, cb=cb: cb())
            group.add_action(action)
        w.insert_action_group("station", group)
        if self.prefs:
            import viewer
            threading.Thread(target=viewer.clean, daemon=True).start()     # the copies of the last days
        self.marks.actions = [group.lookup_action(n) for n in ("pick-all", "unpick", "pick-delete")]
        w.connect("notify::focus-widget", lambda *_: self.marks.sync_keys())
        w.connect("realize", lambda _w: w.get_surface().connect("layout", self.files.resized))
        self.app.set_accels_for_action("station.update", ["<Ctrl><Shift>U"])
        self.app.set_accels_for_action("station.downloads", ["<Ctrl>O"])
        self.app.set_accels_for_action("station.pair", ["<Ctrl><Shift>P"])
        # the keys of the selection mode: the window takes them before any widget does, so they are
        # on only where they mean the selection — see sync_keys()
        self.app.set_accels_for_action("station.pick-all", ["<Ctrl>A"])
        self.app.set_accels_for_action("station.unpick", ["Escape"])
        self.app.set_accels_for_action("station.pick-delete", ["Delete"])
        self.app.set_accels_for_action("station.find", ["<Ctrl>F"])
        self.select("overview")
        GLib.timeout_add(int(POLL * 1000), self.poll)
        self.poll()

    def sidebar(self):
        Gtk = self.Gtk
        side = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, margin_bottom=8)
        side.add_css_class("side")
        self.side_buttons, self.side_labels, self.side_counts = {}, {}, {}
        for name, icon, label in VIEWS:
            b = Gtk.Button(tooltip_text=self.tr(label))
            row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
            row.append(Gtk.Image.new_from_icon_name(icon))
            lab = Gtk.Label(label=self.tr(label), xalign=0)      # not wrapped: Chinese would go one sign in a line
            row.append(lab)
            self.side_labels[name] = lab
            if name in ("gallery", "hidden", "tasks"):   # what the page holds, when it says
                count = Gtk.Label(xalign=1, hexpand=True)
                count.add_css_class("station-muted")
                row.append(count)
                self.side_counts[name] = count
            b.set_child(row)
            b.add_css_class("flat")
            b.set_valign(Gtk.Align.CENTER)
            b.connect("clicked", lambda _b, name=name: self.select(name))
            side.append(b)
            self.side_buttons[name] = b
        self.status = Gtk.Label()
        self.status.add_css_class("station-muted")
        self.status.set_wrap(True)
        self.status.set_justify(self.Gtk.Justification.CENTER)
        import updates
        side.append(updates.button(self))  # it takes the free room: with the version, at the bottom
        side.append(self.status)
        # every view stays reachable in the shortest window we support: the sidebar scrolls
        scroll = Gtk.ScrolledWindow(hexpand=False, vexpand=True)
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_propagate_natural_height(True)
        # without the natural width the scroller collapses to ~80 px and clips every name
        scroll.set_propagate_natural_width(True)
        scroll.set_min_content_width(150)
        scroll.set_child(side)
        return scroll

    def select(self, name):
        import tasks
        self.selected = name
        self.tasks.cards = {}       # an opened page is made anew: the language, the limits may be other ones
        if name != "tasks":
            self.tasks.depth = self.tasks.deep = tasks.RECENT      # a long history is read only while it is looked at
            self.tasks.finds = {}
        self.tasks.look()
        if self.pages:
            self.stack.set_visible_child_name(name)
            for key, b in self.side_buttons.items():
                if key == name:
                    b.add_css_class("sel")
                else:
                    b.remove_css_class("sel")
            if name != "tools":           # hundreds of rows: they stay while what they show does
                self.sigs.pop(name, None)
            if name == "engines":
                self.templates_due = True
            if name in ("engines", "tools", "actions", "monitoring", "statistics", "settings", "gallery", "hidden", "storage"):
                self.files.fit()
                self.journals.read(fresh=True)
                self.read_soon()     # the page is read at once, or right after the read under way
            self.render()
            self.marks.sync()

    # ----- data -----
    def poll(self):
        """One read of the server at a time, off the GTK thread; the interface is never blocked."""
        import tools
        self.files.read()
        self.journals.read()
        tools.read(self)
        if self.polling or not getattr(self, "GLib", None):
            return True
        import tasks
        self.polling = True
        h, got, view, depth, held = self.h, {}, self.selected, self.tasks.depth, self.tasks.held
        read_station = self.station_wanted()
        if read_station:
            self.station_at = time.monotonic()

        def work():
            for key, path in (("status", "/status"), ("station", "/station"), ("stats", "/stats"),
                              ("active", ACTIVE), ("tools", "/tools")):
                if key == "station" and not read_station and got["status"] is not None:
                    continue                 # apply() keeps the last one
                try:
                    if key == "station":     # not verso(): it swallows the reason, and a second request waits as long
                        with h["verso_open"](path, timeout=6) as r:
                            got[key] = json.load(r)
                    else:
                        got[key] = h["verso"](path)
                except urllib.error.HTTPError as e:      # the server is up and the driver is not
                    got[key] = None
                    try:
                        got["station_error"] = str(json.load(e).get("detail") or e.code)
                    except (ValueError, AttributeError):
                        got["station_error"] = str(e.code)
                except Exception:
                    got[key] = None
            try:      # after the active ones: its word on a task is the newer
                active = got.pop("active")
                got["held"] = tasks.recent_runs(h["verso"], depth, active, held)
                got["runs"] = tasks.merge_runs(active, got["held"])
            except Exception:
                got["runs"] = None
            if any(r.get("pipeline_id") for r in (got["runs"] or {}).get("runs") or []):
                try:      # the names and the states of the pipelines those tasks are steps of
                    got["pipelines"] = h["verso"]("/pipelines?limit=100")["pipelines"]
                except Exception:
                    pass                         # no answer: the last one is kept
            try:      # devices need the administrator token
                with h["verso_open"]("/admin/devices", admin=True, timeout=4) as r:
                    got["devices"] = json.load(r)
            except Exception as e:
                got["devices"] = None
                got["devices_error"] = ("denied" if getattr(e, "code", 0) in (401, 403) else
                                        "token" if isinstance(e, FileNotFoundError) else None)
            # the counts of the sidebar: the open list brings them itself, see files.FilesPage.read()
            if view not in ("gallery", "hidden") or not (self.data.get("files") or {}).get("counts"):
                try:
                    totals = []
                    for hidden in ("false", "true"):
                        with h["verso_open"](f"/admin/files?limit=1&hidden={hidden}", admin=True,
                                             timeout=4) as r:
                            answer = json.load(r)
                        if "counts" in answer:
                            got["counts"] = answer["counts"]
                            break
                        totals.append(answer["total"])      # a server before `counts`: asked twice
                    else:
                        got["counts"] = dict(zip(("visible", "hidden"), totals))
                except Exception:
                    pass                             # no answer: the last one is kept
            if view == "actions":                   # the last ones that ran, from the journal
                got["actions_log"] = h["verso"]("/switches?limit=100")
            if view == "storage":                   # the summary and the policy behind it
                try:
                    with h["verso_open"]("/admin/storage", admin=True, timeout=4) as r:
                        got["storage"] = json.load(r)
                except Exception:
                    got["storage"] = None
                try:      # the oldest file that belongs to a task: the cleanup starts with it
                    times = []
                    for hidden in ("false", "true"):
                        with h["verso_open"](f"/admin/files?limit=50&sort=old&hidden={hidden}", admin=True,
                                             timeout=4) as r:
                            times += [f["created_at"] for f in json.load(r)["files"]
                                      if f.get("run_id") and f.get("created_at")]
                    got["oldest"] = min(times, default=None)
                except Exception:
                    pass
            if view == "engines" and self.templates_due:      # what can be added, once per opening
                self.templates_due = False
                try:
                    with h["verso_open"]("/admin/engine-templates", admin=True, timeout=6) as r:
                        got["engine_templates"] = (json.load(r) or {}).get("templates") or []
                except Exception:
                    pass                             # an older server: nothing is offered
            if view in ("settings", "engines"):      # the engine update policy, admin read
                try:
                    with h["verso_open"]("/admin/updates", admin=True, timeout=4) as r:
                        got["updates"] = json.load(r)
                except Exception:
                    pass                             # no answer: the last one is kept
            if view == "settings" and self.section == "Network":   # every read runs a program on the station
                try:
                    with h["verso_open"]("/admin/networks", admin=True, timeout=4) as r:
                        got["networks"] = json.load(r)
                except Exception:
                    got["networks_error"] = True   # an older server or no driver: the page says so
            if view in ("settings", "storage"):   # the history of this machine, admin read
                try:
                    with h["verso_open"]("/admin/history", admin=True, timeout=4) as r:
                        got["history"] = json.load(r)
                except Exception:
                    pass                             # no answer: the last one is kept
            self.GLib.idle_add(self.apply, got)

        threading.Thread(target=work, daemon=True).start()
        return True

    def station_wanted(self):
        """Whether this read asks the station too: dozens of commands of its driver, so not at every one
        (station_due). At once: what failed the last time, our own request under way, a switch asked for later."""
        last = self.data.get("station")
        return (last is None or bool(self.busy or self.pending)
                or self.h["station_due"](last, time.monotonic() - self.station_at, self.station_tasks))

    def apply(self, got):
        self.polling = False
        if "station" not in got and "station" in self.data:
            got["station"] = self.data["station"]
        held = got.pop("held", None)
        changed = held is not None and held is not self.tasks.held
        self.tasks.held = None if self.read_again else held     # begun before a change: not to be kept
        for key in ("history", "updates", "engine_templates", "requests", "perf", "switches", "llm", "trend", "actions_log",
                    "installed", "journals_for", "journals_at", "journals_failed", "pipelines", "ready", "networks"):
            # a page that was not read, or that did not answer, keeps what it already showed
            if got.get(key) is None:
                if key in self.data:
                    got[key] = self.data[key]
                else:
                    got.pop(key, None)
        if self.data.get("installed_error") and "installed" not in got:
            got["installed_error"] = True     # until a read brings the list
        if "files" in self.data:
            got.setdefault("files", self.data["files"])     # read on its own, see files.FilesPage.read()
        for key in ("counts", "storage"):   # a silent read keeps the last
            if got.get(key) is None:
                if key in self.data:
                    got[key] = self.data[key]
                else:
                    got.pop(key, None)
        # one read that failed does not take the list off the screen; `stale` tells it from a fresh one,
        # and a depth the server did not answer is given up, so the way to the older ones is open again
        kept = self.data.get("runs")
        if got.get("runs") is None and got.get("status") is not None and kept:
            got["runs"] = {**kept, "stale": True}
            self.tasks.depth = min(self.tasks.depth, kept.get("depth", self.tasks.depth))
        self.data = got
        for name in [n for n in self.drafts if n not in self.saving]:
            draft = self.drafts.pop(name)    # read back: what the server holds is what was sent
            held = self.policy(name) or {}
            if any(held.get(k) != v for k, v in draft.items()):
                self.drafts[name] = draft    # a read begun before the change: the next one tells
        self.data["up"] = got.get("status") is not None
        # one more read after the last task is over: it may have left another engine
        now_active = bool(self.queue_active())
        self.station_tasks, self.had_tasks = now_active or self.had_tasks, now_active
        if self.data["up"]:
            self.started = None
        self.side_count_update()
        cur = got.get("stats") or {}
        for _, key, _, _ in METRICS:
            line = self.history[key]
            line.append(cur.get(key))
            del line[:-HISTORY]
        if cur:
            now = time.time()
            self.live_rows = [p for p in self.live_rows if now - 3600 <= p[0] < now] + [(now, cur)]
        version = (got.get("status") or {}).get("server_version")
        self.status.set_text(self.tr("Verso · {version}", version=version.split("+")[0])
                             if version else self.tr("Verso Station is not answering"))
        import updates
        updates.follow(self)
        self.maybe_switch()
        self.tasks.look(fresh=changed)      # the search in all tasks goes on, or once more if they changed
        self.render()
        self.refresh_live()   # the open page follows the new data in place
        self.tasks.arrived()
        if self.read_again:
            self.read_again = False
            self.poll()
        return False

    def side_count_update(self):
        """The number beside the page's name in the sidebar: what the server counts, and nothing
        invented — a read that never came leaves the old number, and an empty one says nothing."""
        for name, key in (("gallery", "visible"), ("hidden", "hidden")):
            lab = self.side_counts.get(name)
            if lab is None:
                continue
            total = (self.data.get("counts") or {}).get(key)
            lab.set_text(str(total) if isinstance(total, int) else "")
        lab = self.side_counts.get("tasks")
        if lab is not None:
            runs = self.data.get("runs") or {}     # a plus: the station keeps older ones, not read yet
            lab.set_text(f"{len(runs['runs'])}{'+' if runs.get('next_cursor') else ''}" if runs else "")

    def signature(self, view):
        import tasks
        d = self.data
        runs = tasks.every(self) if view == "tasks" else (d.get("runs") or {}).get("runs") or []
        parts = [d.get("up"), "status" in d, self.start_state()]     # what page.ready() tells apart
        if view == "monitoring":
            # the page is kept and refreshed live: only whether stats ever arrived rebuilds it
            parts += [d.get("stats") is None]
        if view == "engines":
            import engines
            parts += [engines.shape(d), self.pending]
        elif view == "tools":
            import tools
            parts += [tools.shape(d), self.language]
        elif view == "actions":
            # only what these rows show: the actions themselves and whether the station answered
            st = d.get("station") or {}
            log = (d.get("actions_log") or {}).get("switches") or []
            parts += [stable(st.get("actions")), stable(st.get("groups")), st.get("busy"),
                      d.get("station") is None, self.acting, [r.get("id") for r in log]]
        elif view == "overview":
            import overview
            parts += [stable(runs), stable(d.get("station")), tasks.tool_titles(d), self.pending, sorted(self.tasks.sending),
                      overview.shape(self)]
        if view in ("gallery", "hidden"):
            # only what the page shows: its own answer, the query — the marks are put on it in place,
            # see marks.Marks.refresh() — and the width the list columns are told apart by — a run's progress is in
            # no tile, so the page is not torn down by the poll
            page = self.pages.get(view)
            room = int((page.get_allocated_width() if page is not None else 900) / 160)
            height = int((self.win.get_height() if self.win is not None else 900) / 160)
            parts += [stable(d.get("files")), "files" in d,
                      self.files.query(), self.files.layout, self.files.page.get(view, 0),
                      room, height, self.files.per]
        if view == "storage":
            # the summary, and the policy the dropdowns open on — without its timestamps
            parts += [stable(d.get("storage")), self.policy("history"), d.get("oldest"),
                      d.get("storage") is None and d.get("history") is None]
        if view == "tasks":
            # no station here: its updated_at moves on every poll and this page shows none of it
            parts += [tasks.tool_titles(d), d.get("runs") is None, stable(runs), stable(d.get("pipelines")), self.tasks.filter, self.saved,
                      self.tasks.find, self.tasks.depth, (d.get("runs") or {}).get("depth"),
                      (d.get("runs") or {}).get("next_cursor") is None,
                      self.tasks.seeking(), self.tasks.deep, self.tasks.matches().get("depth"),
                      self.tasks.matches().get("next_cursor") is None, time.localtime()[:3],
                      self.marks.asked(view), sorted(self.tasks.sending)]     # the marks are put on it in place
        if view == "devices":
            import devices
            parts += [devices.signature(self)]
        if view == "statistics":
            # what the page shows. A month of journals is much to compare on every poll: each read brings
            # new objects, so it is told by them, and by when it was
            j, st = self.journals, d.get("station") or {}
            parts += [j.period, j.by, j.only, j.shown, d.get("journals_for"), d.get("journals_at"),
                      d.get("journals_failed"), stable(d.get("history")),
                      [id(d.get(k)) for k in ("requests", "perf", "switches")],
                      [(e.get("engine_id"), e.get("title")) for e in st.get("engines") or []],
                      [(a.get("action_id"), a.get("title")) for a in st.get("actions") or []]]
        if view == "settings":
            # the scheme and the language, and the history the retention controls show — but not its
            # timestamps, so a poll that brought nothing new never rebuilds the rows under the hand
            parts += [self.section, self.theme, self.language, self.policy("history"),
                      self.policy("updates"), stable(d.get("networks")), d.get("networks_error")]
        return json.dumps(parts, sort_keys=True, default=str)

    def render(self):
        """Redraw only the open page whose data really changed — the scroll position and the
        filter survive every update, and buttons under the cursor stay put."""
        if not self.pages:
            return
        view = self.selected           # another page is drawn when it is opened, see select()
        sig = self.signature(view)
        if sig == self.sigs.get(view):
            if view in ("engines", "tools"):
                self.refresh_live()    # what stays follows our own request, and what came while it was closed
            return
        page = self.pages[view]
        if self.pressing(page):
            return     # a button of this page is held: it is drawn after the press, not now
        scroll = page.get_parent()
        top = scroll.get_vadjustment().get_value() if scroll else 0
        entry, focus = self.search.get(view), self.win.get_focus()
        typing = entry is not None and focus is not None and focus.is_ancestor(entry)
        caret = entry.get_position() if typing else 0
        held = self.focus_name(page)
        import gallery
        if not (view == "tasks" and self.tasks.cards):     # the cards that stay wait for their pictures
            gallery.leave(self)
        child = page.get_first_child()
        while child is not None:
            child, old = child.get_next_sibling(), child
            if old is not self.tasks.list:      # it changes card by card, see tasks.TasksPage.place()
                page.remove(old)
        self.live[view], self.building = [], view
        self.tasks.build(page) if view == "tasks" else getattr(self, "build_" + view)(page)
        self.building = None
        if typing and entry.get_root() is not None:   # typed on through the redraw
            entry.grab_focus()
            entry.set_position(caret)
        if held:
            self.focus_back(page, held)
        if scroll:
            scroll.get_vadjustment().set_value(top)
        self.sigs[view] = sig

    def focus_name(self, page):
        """The name of the control that has the keyboard: `task:<id>:<control>` or `go:<page>`."""
        w = self.win.get_focus()
        while w is not None and w is not page:
            if (w.get_name() or "").startswith(("task:", "go:")):    # none on a dialog that is closing
                return w.get_name()
            w = w.get_parent()
        return None

    def focus_back(self, page, name):
        """The keyboard goes back to the same control of the redrawn page, or, when that one is gone,
        to another of the same task; the page is not scrolled by it."""
        named, todo = {}, [page]
        while todo:
            w = todo.pop()
            if w.get_name().startswith(("task:", "go:")):
                named[w.get_name()] = w
            child = w.get_first_child()
            while child is not None:
                todo.append(child)
                child = child.get_next_sibling()
        near = [w for n, w in named.items() if n.rpartition(":")[0] == name.rpartition(":")[0]]
        w = named.get(name) or (near[-1] if near else None)
        if w is None:
            return
        port = page.get_parent()
        port.set_scroll_to_focus(False)
        w.grab_focus()
        port.set_scroll_to_focus(True)

    def on_live(self, fn):
        """While a page is built, fn is kept to refresh one widget in place on every poll."""
        if self.building is not None:
            self.live[self.building].append(fn)

    def refresh_live(self):
        """Refresh the open page's live widgets in place, so the page is not torn down and the
        focus and the scroll stay where they are."""
        for fn in self.live.get(self.selected, []):
            fn()

    def pressing(self, page):
        """True while a button inside `page` is still actively pressed or its menu is open, so the page
        is not torn down under the finger; the next poll draws it once that is over."""
        Gtk = self.Gtk

        def held(w):
            if isinstance(w, Gtk.Button) and w.get_state_flags() & Gtk.StateFlags.ACTIVE:
                return True
            if isinstance(w, Gtk.MenuButton) and w.get_active():
                return True
            if isinstance(w, Gtk.ToggleButton) and w.get_active() and isinstance(w.get_parent(), Gtk.DropDown):
                return True
            child = w.get_first_child()
            while child is not None:
                if held(child):
                    return True
                child = child.get_next_sibling()
            return False

        return page is not None and held(page)

    # ----- small builders -----
    def label(self, text, *classes):
        lab = self.Gtk.Label(label=self.tr(text), xalign=0, wrap=True,
                             wrap_mode=self.Pango.WrapMode.WORD_CHAR, max_width_chars=40)
        for c in classes:
            lab.add_css_class(CLASS_ALIAS.get(c, c))
        return lab

    def muted(self, text):
        return self.label(text, "muted")

    def plain_label(self, text, *classes):
        """Text that came from the server is exactly that: text, never markup."""
        lab = self.label("", *classes)     # the text never reaches the formatter
        lab.set_text(text)
        lab.set_use_markup(False)
        return lab

    def card(self):
        box = self.Gtk.Box(orientation=self.Gtk.Orientation.VERTICAL, spacing=8)
        box.add_css_class("card")
        box.add_css_class("view")
        return box

    def named(self, w, name):
        """A control the keyboard finds again after a redraw, see focus_back()."""
        w.set_name(name)
        return w

    def button(self, text, cb, *classes):
        b = self.Gtk.Button(label=self.tr(text))
        for c in " ".join(classes).split():
            b.add_css_class(c)
        b.connect("clicked", lambda *_: cb())
        return b

    def note(self, text):
        if getattr(self, "note_label", None) is not None:
            self.note_label.set_text(self.tr(text)[:120])

    def alarm(self, text):
        """What did not work: the small note in the header and a toast, one at a time, so a press
        repeated against a closed door does not queue them."""
        self.note(text)
        if getattr(self, "alarmed", None) is not None:
            self.alarmed.dismiss()
        self.alarmed = self.toast(text)

    def files_word(self, n):
        return self.count_word(n, "file", "files")

    def count_word(self, n, one, many):
        """The word for the count, in the form the number asks for; Russian has a third one, kept in
        the translations under `many|few`."""
        if self.language == "ru":
            if n % 10 == 1 and n % 100 != 11:
                return self.tr(one)
            return self.tr(many + "|few" if 2 <= n % 10 <= 4 and n % 100 not in (12, 13, 14) else many)
        return self.tr(one if n == 1 else many)

    def files_find(self):
        """Ctrl+F: the search field of the open page, when it has one."""
        entry = self.search.get(self.selected)
        if entry is not None:
            entry.grab_focus()

    # ----- the query of the Files pages -----
    def read_soon(self):
        """The page is read at once, or right after the read that is under way with the old query."""
        self.tasks.held = None          # what was done may show anywhere in the list
        self.station_at = float("-inf")
        import tools
        tools.read(self, fresh=True)
        if self.polling:
            self.read_again = True
            self.files.read()           # these two wait for no other read
            self.journals.read()
        else:
            self.poll()

    # ----- one file: hide, restore, delete, and what a file that is not a picture shows -----
    def storage_preview(self, days, use):
        """What a span would take, counted by the server and handed to `use`; {} when it does not
        answer. Only a read, so it holds nothing up; an answer nobody waits for is dropped."""
        def work():
            try:
                with self.h["verso_open"]("/admin/storage/preview", method="POST", body={"file_days": days},
                                          admin=True, timeout=6) as r:
                    answer = json.load(r)
            except Exception:
                answer = {}
            self.GLib.idle_add(lambda: self.selected == "storage" and use(answer) and False)

        threading.Thread(target=work, daemon=True).start()

    def toast(self, text, label=None, cb=None):
        """One short message over the page, with an action of its own when there is one."""
        if getattr(self, "toasts", None) is None:
            return
        t = self.Adw.Toast(title=self.tr(text), timeout=6, use_markup=False)   # names of files are in it
        if label is not None and cb is not None:
            t.set_button_label(self.tr(label))
            t.connect("button-clicked", lambda _t: cb())
        self.toasts.add_toast(t)
        return t

    # ----- pages -----
    def build_overview(self, box):
        """What needs the user, the engines, the tasks and three readings: a module of its own."""
        import overview
        overview.build(self, box)

    def offline(self, box):
        """A server that does not answer is not idle: say so, offer to start it, and tell how that goes."""
        state = self.start_state()
        if state == "starting":
            line = self.Gtk.Box(spacing=8)
            line.append(self.Adw.Spinner())
            line.append(self.muted("Verso Station is starting\u2026"))
            box.append(line)
            return
        box.append(self.muted("Verso Station is not answering"))
        if state == "failed":
            lab = self.plain_label(self.tr("Verso Station did not start. The reason is in its journal: {command}",
                                           command="journalctl --user -u verso-station"), "bad")
            lab.set_selectable(True)
            box.append(lab)
        b = self.named(self.button("Start Verso Station", self.server), "go:server")
        b.set_halign(self.Gtk.Align.START)
        box.append(b)

    def start_state(self):
        """How the start asked for in this window goes: None when none was."""
        if self.started is None:
            return None
        return "starting" if time.monotonic() - self.started < START_WAIT else "failed"

    def build_monitoring(self, box):
        """The charts live in their own module, like Statistics; refreshed in place on every poll."""
        here = os.path.dirname(os.path.realpath(__file__))
        if here not in sys.path:
            sys.path.insert(0, here)
        import monitoring
        monitoring.build(self, box)

    def build_engines(self, box):
        """The engines live in their own module, like the actions."""
        here = os.path.dirname(os.path.realpath(__file__))
        if here not in sys.path:
            sys.path.insert(0, here)
        import engines
        engines.build(self, box)

    def build_actions(self, box):
        """The station's own actions live in their own module, like Statistics and Monitoring."""
        here = os.path.dirname(os.path.realpath(__file__))
        if here not in sys.path:
            sys.path.insert(0, here)
        import actions
        actions.build(self, box)

    def fold(self, title, content, name):
        """A fold of our own: one line with an arrow, the contents hidden until the line is
        clicked — a collapsed fold takes no room at all. `name` keeps it open across the redraws.
        `content` makes the contents, and only for a fold that is opened."""
        Gtk = self.Gtk
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        start = name in self.unfolded
        head = Gtk.Button(label=("\u25be " if start else "\u25b8 ") + self.tr(title), name=name)
        head.add_css_class("flat")
        head.set_halign(Gtk.Align.START)
        rev = Gtk.Revealer(transition_type=Gtk.RevealerTransitionType.NONE, reveal_child=start)
        if start:
            rev.set_child(content())
        rev.set_transition_type(Gtk.RevealerTransitionType.SLIDE_DOWN)   # only for the click

        def toggle(_b):
            open_now = not rev.get_reveal_child()
            if rev.get_child() is None:
                rev.set_child(content())
            rev.set_reveal_child(open_now)
            (self.unfolded.add if open_now else self.unfolded.discard)(name)
            head.set_label(("\u25be " if open_now else "\u25b8 ") + self.tr(title))

        head.connect("clicked", toggle)
        box.append(head)
        box.append(rev)
        return box

    def copy_text(self, text):
        """The clipboard of this display; a display without one simply keeps the note."""
        if getattr(self, "Gdk", None) is None or not text:
            return
        self.Gdk.Display.get_default().get_clipboard().set(text)
        self.note(self.tr("Copied"))

    def build_gallery(self, box):
        """The Files page is a page of its own module, next to this file; nothing here of its
        details, but which of its two lists is drawn."""
        self.build_files(box, hidden=False)

    def build_hidden(self, box):
        self.build_files(box, hidden=True)

    def build_files(self, box, hidden):
        here = os.path.dirname(os.path.realpath(__file__))
        if here not in sys.path:
            sys.path.insert(0, here)
        import files
        files.build(self, box, hidden)
        self.marks.sync()

    def build_storage(self, box):
        here = os.path.dirname(os.path.realpath(__file__))
        if here not in sys.path:
            sys.path.insert(0, here)
        import storage
        storage.build(self, box)

    def build_statistics(self, box):
        """The statistics page is a module of its own, next to this file; its heading is clamped
        with it, so nothing here but the module call."""
        here = os.path.dirname(os.path.realpath(__file__))
        if here not in sys.path:
            sys.path.insert(0, here)
        import insights
        insights.build(self, box)

    def build_tools(self, box):
        import tools
        tools.build(self, box)

    def build_devices(self, box):
        import devices
        devices.build(self, box)

    def build_settings(self, page):
        import page as frame
        frame.start(self, page, "Settings")
        import insights
        import limits
        page.append(self.segments([(name, name) for name in SECTIONS], self.section, "Settings",
                                  self.set_section, equal=False))   # the longest name whole
        if self.section == "General":
            self.look_settings(page)
            limits.preview_settings(self, page)
            self.key_settings(page)
        elif self.section == "Network":
            import network
            network.settings(self, page)
        elif self.section == "Monitoring":
            limits.threshold_settings(self, page)
            insights.settings(self, page)           # the journals of this machine
        else:
            insights.update_settings(self, page)

    def set_section(self, name):
        """The part of the Settings page on screen, kept for this session only."""
        self.section = name
        self.render()
        if name == "Network":     # a read of them runs a program: not held over to the next poll
            self.read_soon()

    def segments(self, choices, current, label, choose, equal=True, across=False):
        """One choice of a few: the parts of Settings, the spans of the charts; the colour scheme goes
        across the whole width."""
        group = self.Adw.ToggleGroup(homogeneous=equal, valign=self.Gtk.Align.CENTER,
                                     halign=self.Gtk.Align.FILL if across else self.Gtk.Align.START)
        for name, title in choices:
            group.add(self.Adw.Toggle(name=name, label=self.tr(title)))
        self.named(group, "go:segments:" + label)
        group.set_active_name(current)       # before the handler: only a real change is a choice
        group.update_property([self.Gtk.AccessibleProperty.LABEL], [self.tr(label)])
        group.connect("notify::active-name", lambda g, _p: choose(g.get_active_name()))
        return group

    def look_settings(self, page):
        Adw, Gtk = self.Adw, self.Gtk
        look = Adw.PreferencesGroup(title=self.tr("Appearance"))

        def on_mode(mode):
            if mode != self.theme:       # only a real change, never a loop back into set_theme
                self.set_theme(mode)

        group = self.segments([(mode, mode.capitalize()) for mode in THEMES], self.theme,
                              "Color scheme", on_mode, across=True)
        group.set_margin_top(12)
        self.theme_group = group
        lrow = Adw.ActionRow(title=self.tr("Language"))
        langs = list(LANGS)
        drop = Gtk.DropDown.new_from_strings([link.language_name(k) for k in langs])
        drop.set_selected(langs.index(self.language) if self.language in langs else 0)
        drop.set_valign(Gtk.Align.CENTER)

        def on_lang(_d, _p, langs=langs):
            want = langs[drop.get_selected()]
            if want != self.language:   # only a real change, never a loop back into set_language
                self.set_language(want)

        drop.connect("notify::selected", on_lang)
        lrow.add_suffix(drop)
        look.add(lrow)
        whole = Adw.SwitchRow(title=self.tr("Open on the whole screen"), active=self.size == "maximized",
                              subtitle=self.tr("From the next time the window is opened"))
        whole.connect("notify::active", lambda r, _p: self.set_size("maximized" if r.get_active() else "window"))
        look.add(whole)
        # the scheme under the row, filling the width of the page: as a suffix of a row it was
        # clipped at 640, and the Russian words have no room left
        look.add(group)
        page.append(look)

    def key_settings(self, page):
        Adw, Gtk = self.Adw, self.Gtk
        keys = Adw.PreferencesGroup(title=self.tr("Keyboard shortcuts"))
        for title, shortcut, cb in (("Check for updates", "Ctrl+Shift+U", self.update),
                                    ("Open the downloads folder", "Ctrl+O", self.open_downloads),
                                    ("Connect a device", "Ctrl+Shift+P", self.pair)):
            k = Adw.ActionRow(title=self.tr(title), activatable=True)
            cap = Gtk.Label(label=shortcut, valign=Gtk.Align.CENTER)
            cap.add_css_class("station-key")
            k.add_suffix(cap)
            k.add_suffix(Gtk.Image(icon_name="go-next-symbolic"))
            k.connect("activated", lambda _r, cb=cb: cb())
            keys.add(k)
        page.append(keys)

    def policy(self, name):
        """A policy of the server ("history" or "updates") with what was changed here and is not
        read back yet; None while the server has not told it."""
        saved = self.data.get(name)
        if name == "history" and isinstance(saved, dict):
            saved = saved.get("policy")
        return {**saved, **self.drafts.get(name, {})} if isinstance(saved, dict) else None

    def save_policy(self, name, **changes):
        """A setting of a policy, sent by itself: the changes made within SAVE_WAIT go together, and
        wait for an action that is still running. The server takes the policy whole."""
        self.drafts.setdefault(name, {}).update(changes)
        if name in self.saving:
            self.GLib.source_remove(self.saving[name])

        def send():
            if self.busy and self.drafts.get(name):
                return True
            del self.saving[name]
            if self.drafts.get(name):        # an answer that was a no has dropped them
                self.admin_call(f"/admin/{name}", "PATCH", body=self.policy(name),
                                done=self.tr("Settings saved"))
            return False
        self.saving[name] = self.GLib.timeout_add(SAVE_WAIT, send)

    def color_scheme(self):
        """The libadwaita scheme of self.theme; anything unknown is the system's own."""
        return {"system": self.Adw.ColorScheme.DEFAULT, "light": self.Adw.ColorScheme.FORCE_LIGHT,
                "dark": self.Adw.ColorScheme.FORCE_DARK}.get(self.theme, self.Adw.ColorScheme.DEFAULT)

    def apply_theme(self):
        """The chosen scheme onto the style manager, so no window is drawn in the wrong one first."""
        if getattr(self, "settings", None) is not None:
            self.settings.set_color_scheme(self.color_scheme())

    def set_theme(self, mode):
        if mode not in THEMES:
            return
        self.theme = mode
        if self.prefs:
            save_theme(mode)       # kept for the next start; a test window writes nothing
        self.apply_theme()
        self.render()

    def set_size(self, size):
        """How the window opens next time; the open one stays as it is."""
        self.size = size
        if self.prefs:
            save_choice(SIZE_FILE, SIZES, size)

    def set_limit(self, key, value):
        """One number of the Settings page; the other pages read it when they are drawn."""
        import limits
        self.limits[key] = value
        if self.prefs:
            limits.save(config_dir(), self.limits)   # a test window writes nothing

    def relabel(self):
        """Sidebar names and tooltips, the title and the status line in the new language, in place."""
        for name, _icon, label in VIEWS:
            lab = self.side_labels.get(name)
            if lab is not None:
                lab.set_text(self.tr(label))
            b = self.side_buttons.get(name)
            if b is not None:
                b.set_tooltip_text(self.tr(label))
        self.win.set_title(self.tr("Verso Station"))
        self.title.set_title(self.tr("Verso Station"))
        self.note_label.set_text("")
        version = (self.data.get("status") or {}).get("server_version")
        self.status.set_text(self.tr("Verso · {version}", version=version.split("+")[0])
                             if version else self.tr("Verso Station is not answering"))
        import updates
        updates.show(self)

    def set_language(self, lang):
        """The interface language: kept for the next start and put to work at once — the helpers switch,
        the sidebar and the header are relabelled in place, the open page is drawn again and the next
        read goes out with the new Accept-Language. Nothing is restarted."""
        if lang not in LANGS:
            return
        self.language = lang
        if self.prefs:
            save_language(lang)       # kept for the next start; a test window writes nothing
        set_lang = self.h.get("set_language") if hasattr(self.h, "get") else None
        if set_lang:
            set_lang(lang)
        if not self.pages:
            return
        self.relabel()
        self.select(self.selected)
        self.read_soon()              # the localized texts of the API come with the next read


    def queue_active(self):
        """Tasks run or wait, or something else keeps the station busy: a start may be put off."""
        import tasks
        counts = tasks.run_counts((self.data.get("runs") or {}).get("runs"))
        queue = (self.data.get("status") or {}).get("runs") or {}
        return bool(counts["running"] or counts["queued"] or queue.get("running") or queue.get("queued")
                    or (self.data.get("station") or {}).get("busy"))

    def ask_later(self, engine, preset=None):
        """The start made after the queue finds nobody at the screen, so what it stops is agreed now."""
        name = engine.get("title") or engine["engine_id"]
        self.confirm(self.tr("When the queue is empty, the station stops the engine that runs then and starts "
                             "{engine}. An answer in progress is cut off. Keep this window open: closing it "
                             "cancels the start.", engine=name),
                     lambda: self.defer_switch(engine, preset),
                     heading=self.tr("Start {engine} after the queue?", engine=name), agree="After queue")

    def defer_switch(self, engine, preset=None):
        """Asking for a switch only: the engine is started later, when nothing is running."""
        self.pending = {"engine": engine, "preset": preset}
        self.render()

    def clear_pending(self):
        self.pending = None
        self.render()

    def pending_row(self):
        """What was asked for later and the way to give it up: nothing is sent from here."""
        p = self.pending
        engines = (self.data.get("station") or {}).get("engines") or []
        e = next((x for x in engines if x.get("engine_id") == p["engine"].get("engine_id")),
                 None) or p["engine"]
        want = [q.get("title") or q["preset_id"] for q in e.get("presets") or []
                if q.get("preset_id") == p["preset"]]
        c = self.card()
        c.append(self.label(self.tr("After the queue: {engine}",
                                    engine=e.get("title") or e.get("engine_id")), "big"))
        c.append(self.muted(" \u00b7 ".join(want + [self.tr("Waits for the queue to empty. Keep this window open.")])))
        b = self.button("Cancel", self.clear_pending)
        b.set_halign(self.Gtk.Align.START)
        c.append(b)
        return c

    def maybe_switch(self):
        """A switch asked for later is made only on a fresh poll, and only when the way is clear:
        nothing running or waiting, no action of ours going, the station free and controllable, the
        engine and its preset still reported. It is then consumed once, through the ordinary start."""
        p = self.pending
        if not p or self.busy or self.data.get("runs") is None or self.data["runs"].get("stale"):
            return
        runs = (self.data.get("runs") or {}).get("runs")
        if not isinstance(runs, list):
            return                      # no list of runs: nothing is known about the queue
        import tasks
        counts = tasks.run_counts(runs)
        queue = (self.data.get("status") or {}).get("runs") or {}
        if counts["running"] != 0 or counts["queued"] != 0:
            return
        if queue.get("running") != 0 or queue.get("queued") != 0:
            return
        st = self.data.get("station") or {}
        if st.get("busy") or st.get("controllable") is not True:
            return        # silence here is not consent: only a station that says so is switched
        e = next((x for x in st.get("engines") or []
                  if x.get("engine_id") == p["engine"].get("engine_id")), None)
        presets = (e or {}).get("presets") or []
        ids = [q.get("preset_id") for q in presets]
        preset = p["preset"]
        if e is None or (preset and preset not in ids):
            self.pending = None        # it cannot be done as asked: no silent guess
            self.note(self.tr("{engine}: the preset asked for is no longer offered",
                              engine=p["engine"].get("title") or p["engine"].get("engine_id")))
            return
        self.pending = None            # taken once, whatever the start then makes of it
        self.start_engine(e, preset if preset in ids else None, agreed=True)   # asked in ask_later()

    # ----- actions: every one of them a thread, every destructive one asked for -----
    def confirm(self, body, on_yes, danger=False, heading="Verso Station", agree="Continue",
                on_no=lambda: None, refuse="Cancel"):
        d = self.Adw.MessageDialog(transient_for=self.win, modal=True,
                                   heading=self.tr(heading), body=self.tr(body))
        d.add_response("no", self.tr(refuse))
        d.add_response("yes", self.tr(agree).replace("_", "__"))   # an underscore is a mnemonic
        d.set_default_response("no")
        d.set_response_appearance("yes", self.Adw.ResponseAppearance.DESTRUCTIVE if danger
                                  else self.Adw.ResponseAppearance.SUGGESTED)
        d.connect("response", lambda _d, r: on_yes() if r == "yes" else on_no())
        d.present()

    def station_action(self, action):
        """An action is asked for with the station's own question, and only what the user agreed to
        is sent with confirm: true. One without a question runs at once; an older server does not
        say, so it is asked, and its 409 brings the question."""
        path = f"/station/actions/{action['action_id']}"
        if action.get("confirm"):
            self.ask_action(action, action["confirm"], lambda: self.post(path, {"confirm": True}))
        else:
            self.post(path, {})

    def ask_action(self, action, question, yes):
        """The dialog of one action: its name is the heading and the button, never a bare "yes"."""
        title = str(action.get("title") or action["action_id"])
        self.confirm(question, yes, bool(action.get("danger")), heading=title, agree=title)

    def action_at(self, path):
        """The station's action behind a request path, or None for anything else."""
        head, _, aid = path.rpartition("/")
        if head != "/station/actions":
            return None
        return next((a for a in (self.data.get("station") or {}).get("actions") or []
                     if a.get("action_id") == aid), {"action_id": aid})

    def post(self, path, body=None, ok=None):
        """verso_post in a thread. A 409 confirmation_required asks the user first — it is never
        answered with confirm: true on its own, and one action runs at a time."""
        if self.busy:
            self.alarm("Another action is still running.")
            return
        self.busy = True
        if ok:
            self.note(ok)
        import engines
        at = engines.job_at(path)
        if at is not None:
            self.job = (*at, time.monotonic())
            self.job_errors.pop(at[0], None)
            self.render()            # its card tells what goes on and for how long
        action = self.action_at(path)
        if action is not None:
            self.acting = action["action_id"]
            self.render()            # its button spins and the others wait

        def work():
            code, answer = self.h["verso_post"](path, body or {})
            if code == 409 and answer.get("code") == "confirmation_required":
                self.GLib.idle_add(self.confirm409, answer, path, body)
            elif action is not None:
                self.GLib.idle_add(self.action_done, action, code, answer)
            else:
                self.GLib.idle_add(self.finish, code, answer)

        threading.Thread(target=work, daemon=True).start()

    def confirm409(self, answer, path, body):
        """The action is over and the slot is free before the dialog opens, and the note about the
        action that was starting is cleared. Yes asks with confirm: true; when this is the second
        ask — one the user already agreed to — a no is reported and nothing is sent."""
        self.busy = self.acting = self.job = None
        self.note("")
        self.render()
        if (body or {}).get("confirm"):
            self.note(self.tr("cancelled"))
            return False
        question = answer.get("detail") or self.h["SWITCH_QUESTION"]
        yes = lambda: self.post(path, {**(body or {}), "confirm": True})
        action = self.action_at(path)
        if action is not None:
            self.ask_action(action, question, yes)
            return False
        import engines
        if engines.job_at(path) is not None:
            heading, question, agree = engines.question(self.tr, self.data.get("station") or {}, path, body, question)
            self.confirm(question, yes, True, heading=heading, agree=agree)
        else:
            self.confirm(question, yes, True)
        return False

    def action_done(self, action, code, answer):
        """The end of a station action: the page follows the station the server answered with, and a
        toast says how it went — a failure in the driver's own words."""
        self.acting = None
        if 200 <= code < 300:
            if isinstance(answer.get("actions"), list):
                self.data["station"] = answer
            self.toast(self.tr("{action}: done", action=action.get("title") or action["action_id"]))
        self.finish(code, answer)
        self.read_soon()             # the journal has a new entry
        return False

    def finish(self, code, answer):
        self.busy = None
        self.station_at = float("-inf")
        job, self.job = self.job, None
        if job is not None:          # the card of the engine tells how it went, in full
            if 200 <= code < 300:
                if isinstance(answer.get("engines"), list):
                    self.data["station"] = answer
            else:
                self.job_errors[job[0]] = (self.tr("Verso Station is not answering.") if code == 0 else
                                           self.tr("Failed: {error}", error=str(answer.get("detail") or code)))
            self.note("")
        elif code == 0:
            self.alarm("Verso Station is not answering.")
        elif not 200 <= code < 300:
            self.note(self.tr("Failed: {error}", error=str(answer.get("detail") or code)[:160]))
        else:
            self.note("")
        self.render()
        return False

    def start_engine(self, engine, preset=None, agreed=False):
        """`agreed`: the user has already allowed the engine that runs to be stopped for this one."""
        self.pending = None      # a start of the user's own gives up what was asked for later
        body = {"preset": preset} if preset else {}
        self.post(f"/station/engines/{engine['engine_id']}/start", {**body, "confirm": True} if agreed else body)

    def stop_engine(self, engine):
        """Stopping cuts off work in progress, so it is always asked for — before the request."""
        def yes():
            self.pending = None  # a stop of the user's own gives up what was asked for later
            # the question has been answered already: the request itself carries the agreement
            self.post(f"/station/engines/{engine['engine_id']}/stop", {"confirm": True})
        name = engine.get("title") or engine["engine_id"]
        self.confirm(self.tr("An answer or a task in progress is cut off."), yes, True,
                     heading=self.tr("Stop {engine}?", engine=name), agree="Stop")

    def ask_delete(self, kind, ids, name=None, sizes=None):
        """The one deletion dialog of the station: Enter never confirms it on its own, and cancel
        sends nothing. `kind`: "gallery" and "files" — files for good, from Files and from Hidden
        (leaving the list is Hide, which does not ask); "tasks" — the record, and its files too when
        the box, unchecked at first, says so."""
        import gallery
        Adw, Gtk = self.Adw, self.Gtk
        ids = tuple(i for i in dict.fromkeys(str(i) for i in ids) if i)   # an immutable snapshot
        if not ids:
            return
        sizes = sizes or {}
        total = sum(sizes.get(i, 0) for i in ids)
        if kind == "tasks":      # the ids are tasks, the sizes are of their files
            total = sum(sizes.values())
        enough = f" \u00b7 {gallery.human(self, total)}" if total else ""
        if name:
            scope = str(name)
        elif kind == "tasks":
            scope = f"{len(ids)} {self.count_word(len(ids), 'task', 'tasks')}"
        else:
            scope = f"{len(ids)} {self.files_word(len(ids))}"
        if kind == "tasks":
            head = self.tr("Delete {scope}?", scope=scope)
            body = self.tr("The record leaves the history. The files it made stay in Files." if len(ids) == 1 else
                           "The records leave the history. The files they made stay in Files.")
        else:
            head = self.tr("Delete {scope} forever?", scope=scope)
            body = self.tr("It is removed from the station for good{size}. Downloads you made stay."
                           if len(ids) == 1 else
                           "They are removed from the station for good{size}. Downloads you made stay.",
                           size=enough)
            if kind == "gallery":
                body += " " + self.tr("To only clear them from the list, use Hide.")

        d = Adw.AlertDialog(heading=head, body=body)
        d.add_response("cancel", self.tr("Cancel"))
        d.add_response("yes", self.tr("Delete" if kind == "tasks" else "Delete forever"))
        d.set_default_response("cancel")   # Enter does nothing on its own
        d.set_close_response("cancel")     # Escape is the same no
        # red only for what cannot be undone
        d.set_response_appearance("yes", Adw.ResponseAppearance.SUGGESTED if kind == "tasks"
                                  else Adw.ResponseAppearance.DESTRUCTIVE)
        check = None
        if kind == "tasks":
            check = Gtk.CheckButton(label=self.tr("Delete the files it made"))
            d.set_extra_child(check)

            def toggled(_b):
                """The box changes what the dialog says before anything is sent."""
                on = check.get_active()
                d.set_heading(self.tr("Delete {scope} and its files?", scope=scope) if on else head)
                d.set_body(self.tr("Gone for good with the history, the hidden files too. Files: {n}{size}. "
                                   "Downloads you made stay.", n=len(sizes), size=enough) if on else body)
                d.set_response_label("yes", self.tr("Delete forever" if on else "Delete"))
                d.set_response_appearance("yes", Adw.ResponseAppearance.DESTRUCTIVE if on
                                          else Adw.ResponseAppearance.SUGGESTED)

            check.connect("toggled", toggled)

        def answer(_d, r):
            self.dialog = None            # answered: nothing keeps the dialog open now
            if r == "yes":
                self.delete_many("tasks" if kind == "tasks" else "gallery", ids,
                                 check is None or check.get_active(),
                                 view="hidden" if kind == "files" else None)

        self.dialog = d                   # kept while it is open, and only while it is open
        d.connect("response", answer)
        d.present(self.win)

    def delete_path(self, kind, rid, permanent):
        """Where one delete goes: a task's record or its files with it; a gallery file leaves the
        list only until it is taken for good. Downloads are reached by none of them."""
        q = self.quote_id(rid)
        if kind == "tasks":
            return f"/admin/runs/{q}/with-files" if permanent else f"/runs/{q}"
        return f"/artifacts/{q}" if permanent else f"/admin/gallery/{q}"

    def delete_many(self, kind, ids, permanent, undoable=False, view=None):
        """One batch, one worker: the ids go one after another, and only what really went leaves the
        marked set, so a failure stays selected for another try. `undoable` marks a batch that only
        left a list — its way back is one press, while the toast stays."""
        ids = [str(i) for i in ids if i]
        if not ids:
            return
        view = view or ("tasks" if kind == "tasks" else "gallery")
        if self.busy:
            self.alarm("Another action is still running.")
            return
        self.marks.marked[view].update(ids)
        self.busy = True
        self.note(self.tr("Hiding {n}\u2026" if undoable else "Deleting {n}\u2026", n=len(ids)))

        import tasks
        # what each id holds is noted now: a read meanwhile takes a deleted task off the list
        held = {r.get("run_id"): [a["artifact_id"] for a in r.get("artifacts") or []]
                for r in tasks.every(self)} if kind == "tasks" else {}

        def finish(done):
            if permanent:           # no small picture and no copy outlives its file
                import gallery
                import viewer
                aids = [aid for i in done for aid in held.get(i, [] if kind == "tasks" else [i])]
                gallery.forget(self, aids)
                viewer.forget(aids)
            return self.delete_done(kind, ids, done, undoable, view)

        self.each(ids, lambda rid: self.delete_path(kind, rid, permanent), "DELETE", finish)

    def each(self, ids, path, method, finish):
        """One request per id in one worker; `finish` gets the ids that went, on the GTK thread."""
        def work():
            done = []
            for rid in ids:                       # serially: one at a time
                code = 0
                try:
                    with self.h["verso_open"](path(rid), method=method,
                                              admin=True, timeout=10) as r:
                        code = getattr(r, "status", None) or getattr(r, "code", 0) or 0
                except urllib.error.HTTPError as e:    # before Exception: HTTPError is its subclass
                    code = e.code
                except Exception:
                    code = 0                        # the server said nothing: a failure, plainly
                if 200 <= code < 300:
                    done.append(rid)
            return self.GLib.idle_add(finish, done)

        threading.Thread(target=work, daemon=True).start()

    def delete_done(self, kind, ids, done, undoable=False, view=None):
        """The batch is over on the GTK thread: what went is forgotten, what failed stays marked,
        both counts are reported, and a fresh read shows what the server holds now. A batch that
        only left the list says so, with the way to take it back."""
        self.busy = None
        view = view or ("tasks" if kind == "tasks" else "gallery")
        self.marks.marked[view].difference_update(done)
        if not self.marks.on[view]:
            self.marks.marked[view].clear()     # one file from its menu: nothing was selected, nothing is now
        self.marks.changed(view)
        bad = len(ids) - len(done)
        if undoable:
            if bad:
                self.alarm(self.tr("Could not hide {n}.", n=bad))
            else:
                self.note("")
            if done:
                self.toast(self.tr("{n} files are out of the list", n=len(done)), "Undo",
                           lambda: self.restore_many(done))
        elif not bad:
            self.note(self.tr("Deleted: {n}", n=len(done)))
        elif not done:
            self.alarm(self.tr("Could not delete {n}.", n=bad))
        else:
            self.alarm(self.tr("Deleted {ok} \u00b7 failed {bad}", ok=len(done), bad=bad))
        # drawn again whatever went: a task may leave its tiles behind, and a batch that failed must
        # not keep the old picture of the page
        self.sigs.pop("tasks", None)
        self.sigs.pop("gallery", None)
        self.sigs.pop("hidden", None)
        self.files.read(fresh=True)
        self.read_soon()
        return False

    def restore_many(self, aids):
        """Files go back to the list — the undo of a hide and the button of the Hidden page — as one
        batch; what failed stays marked there, and the fresh read shows the rest."""
        ids = [str(i) for i in aids if i]
        if not ids:
            return
        if self.busy:
            self.alarm("Another action is still running.")
            return
        self.busy = True

        def finish(done):
            self.busy = None
            self.marks.marked["hidden"].difference_update(done)
            bad = len(ids) - len(done)
            if bad:
                self.alarm(self.tr("Restored {ok} \u00b7 failed {bad}", ok=len(done), bad=bad))
            else:
                self.note(self.tr("Files are back in the list: {n}", n=len(done)))
            self.marks.changed("hidden")
            self.sigs.pop("gallery", None)
            self.sigs.pop("hidden", None)
            self.files.read(fresh=True)
            self.read_soon()
            return False

        self.each(ids, lambda aid: f"/admin/files/{self.quote_id(aid)}/restore", "POST", finish)

    # ----- devices and artifacts: asked for first, then one threaded request -----
    def quote_id(self, value):
        """An id inside a path is quoted, so nothing the server sent can reach another route."""
        return urllib.parse.quote(str(value or ""), safe="")

    def redraw_open(self):
        """The data did not change, so the page would not be drawn again on its own: the open page's
        cached signature is dropped and it is built once more from what the station holds, so a
        control that did not take — a switch, a check — is put back where the server has it."""
        self.sigs.pop(self.selected, None)
        self.render()

    def admin_call(self, path, method, body=None, ok="", done="", undo=None):
        """One request that changes the server, in a thread of its own and one at a time. The answer
        arrives on the GTK thread as a note, and a fresh poll shows what the server holds now. `done`
        is the note, or a function that makes it from the answer."""
        if self.busy:
            self.alarm("Another action is still running.")
            self.redraw_open()      # nothing was sent: the control goes back at once
            return
        self.busy = True
        self.pending_undo = undo if undo is not None else None   # the way back, while it lasts
        if ok:
            self.note(ok)

        def work():
            code, answer = 0, {}
            try:
                with self.h["verso_open"](path, method=method, body=body, admin=True,
                                          timeout=10) as r:
                    code = getattr(r, "status", None) or getattr(r, "code", 0)
                    try:
                        answer = json.load(r)
                    except ValueError:
                        answer = {}        # a 204 answers with nothing at all
            except urllib.error.HTTPError as e:     # before Exception: HTTPError is its subclass
                code, answer = e.code, {}
                try:
                    answer = json.load(e)
                except Exception:
                    pass
            except Exception:
                return self.GLib.idle_add(self.admin_done, 0, {}, done)
            return self.GLib.idle_add(self.admin_done, code, answer, done)

        # nothing below may run before the worker is up

        threading.Thread(target=work, daemon=True).start()

    def admin_done(self, code, answer, done):
        """The answer of that request: a note, then another read. A 409 is a station busy with a
        pipeline and says so; any other answer is reported as it came, and no file is touched."""
        self.busy = None
        failed = not 200 <= code < 300        # no answer, or one that is not a yes
        if code == 0:
            self.alarm("Verso Station is not answering.")
        elif code == 409:
            # a run that is still going is its own answer, and not a pipeline somewhere else
            if isinstance(answer, dict) and answer.get("code") == "run_active":
                self.alarm("This task is still running; stop it before deleting it.")
            elif isinstance(answer, dict) and answer.get("code") == "tool_in_use":
                self.alarm("This tool has unfinished tasks: wait for them or stop them, then remove it.")
            elif isinstance(answer, dict) and answer.get("code") in ("tool_unavailable", "invalid_package"):
                self.alarm(self.tr("Failed: {error}", error=str(answer.get("detail"))[:160]))
            else:
                self.alarm("Verso is busy with a pipeline; wait for it to finish and try again.")
        elif failed:
            detail = (answer.get("detail") or answer.get("error") or code) \
                if isinstance(answer, dict) else code
            self.alarm(self.tr("Failed: {error}", error=str(detail)[:160]))
        else:
            if callable(done):
                done = done(answer)
            self.note(done)
            undo = self.pending_undo          # a hide that went: the toast carries its undo
            self.pending_undo = None
            if undo is not None:
                self.toast(done or self.tr("Done"), "Undo", undo)
        if failed:
            self.drafts.clear()
            self.sigs.pop("tools", None)     # its switch may wait on a page that was left meanwhile
            self.redraw_open()   # the change did not go: the page shows the server, not the wish
        self.files.read(fresh=True)
        self.read_soon()
        return False

    def rename_prompt(self, device):
        """The name field of its own: prefilled with the name it has, Enter saves the edit, Cancel is
        the answer Escape gives, and what is typed is trimmed to 1..200 characters before it is sent."""
        Adw, Gtk = self.Adw, self.Gtk
        d = Adw.AlertDialog(heading=self.tr("Rename device"), body=self.tr("Up to 200 characters."))
        entry = Gtk.Entry()
        entry.set_text(str(device.get("name") or ""))
        entry.set_max_length(200)
        entry.set_activates_default(True)
        d.set_extra_child(entry)
        d.add_response("cancel", self.tr("Cancel"))
        d.add_response("save", self.tr("Rename"))
        d.set_default_response("save")   # Enter saves the edit
        d.set_close_response("cancel")   # Escape cancels

        def answer(_d, r):
            self.dialog = None            # answered: nothing keeps the dialog open now
            if r != "save":
                return
            name = (entry.get_text() or "").strip()[:200]
            if not name:
                self.note(self.tr("The name cannot be empty."))
                return
            self.rename_device(device, name)

        self.dialog = d                   # kept while it is open, and only while it is open
        d.connect("response", answer)
        d.present(self.win)     # an AlertDialog is no window of its own: it is presented on ours
        self.GLib.idle_add(self.focus_entry, entry)

    def focus_entry(self, entry):
        """The dialog is on screen: the field takes the keyboard at once."""
        entry.grab_focus()
        return False

    def rename_device(self, device, name):
        """Only the new name is sent; the device keeps the id it is paired under."""
        self.admin_call(f"/admin/devices/{self.quote_id(device.get('device_id'))}/name", "PATCH",
                        body={"name": name}, done=self.tr("Renamed to {name}", name=name))

    def downloads(self):
        base = self.GLib.get_user_special_dir(self.GLib.UserDirectory.DIRECTORY_DOWNLOAD) \
            if getattr(self, "GLib", None) else os.path.expanduser("~/Downloads")
        return os.path.join(base or os.path.expanduser("~/Downloads"), "Verso")

    def download_all(self, arts):
        """Files one after another: each waits for the one before it, the folder is shown once, after
        the last, and what failed is counted there."""
        arts = [a for a in (arts or []) if a.get("artifact_id")]
        if not arts:
            return
        if self.busy:
            self.alarm("Another action is still running.")
            return
        went = []
        self.halt.clear()

        def step(i=0):
            if i < len(arts) and not self.halt.is_set():
                self.batch = f"{i + 1}/{len(arts)} \u00b7 " if len(arts) > 1 else ""
                self.download(arts[i], after=lambda ok: (went.append(ok), step(i + 1)) and False)
                return False
            self.batch = ""
            self.downloading(False)
            ok, bad = sum(went), len(went) - sum(went)
            if self.halt.is_set():      # what came whole stays, and no folder jumps up after a stop
                self.note(self.tr("Download stopped \u00b7 saved {ok} of {n}", ok=ok, n=len(arts)))
                return False
            if bad:
                self.alarm(self.tr("Downloaded {ok} \u00b7 failed {bad}", ok=ok, bad=bad))
            else:
                self.note(self.tr("Downloaded: {n}", n=ok))
            if ok:
                self.open_folder()
            return False

        self.GLib.idle_add(step)

    def files_download_selected(self):
        """The marked files as copies in Downloads/Verso; the marks stay, a copy changes nothing."""
        if self.selected in ("gallery", "hidden"):
            self.download_all([{"artifact_id": i, "name": self.names.get(i), "size": self.marks.sizes.get(i)}
                               for i in sorted(self.marks.marked[self.selected])])

    def download(self, artifact, after=None):
        """Into Downloads/Verso, a fresh file each time, and the folder is shown — the file is never run.
        A batch passes `after`: it gets whether the file went, and says the rest itself."""
        if self.busy:
            self.alarm("Another action is still running.")
            if after is not None:
                self.GLib.idle_add(after, False)
            return
        self.busy = True
        if after is None:
            self.halt.clear()
        self.downloading(True)
        batch, size = self.batch, artifact.get("size") or 0
        self.note(batch + self.tr("Downloading {name}\u2026", name=artifact.get("name") or ""))

        def work():
            name = os.path.basename(artifact.get("name") or "artifact")
            path = None

            def fail(text):
                """Report one failure, and the half-written file it left, if any; the next file of
                a batch goes after it all the same."""
                self.unfinished = None
                if path:
                    try:
                        os.remove(path)              # a failed download leaves nothing behind
                    except OSError:
                        pass
                return self.GLib.idle_add(self.download_failed, text, after)

            try:
                os.makedirs(self.downloads(), exist_ok=True)
            except OSError as e:                     # the folder itself: a local problem
                return fail(self.tr("Could not save {name}: {error}",
                                    name=name, error=str(e)[:160]))
            try:                                     # opening the connection is its own phase
                src = self.h["verso_open"](f"/artifacts/{artifact['artifact_id']}/content", timeout=30)
            except urllib.error.HTTPError as e:      # before URLError: HTTPError is its subclass
                return fail(self.tr("Failed: {error}", error=f"HTTP {e.code}"))
            except Exception:                        # anything else while opening: the server is silent
                return fail(self.tr("Verso Station is not answering."))
            try:
                with src:
                    path = self.h["unique_path"](self.downloads(), name)
                    got, said = 0, time.monotonic()
                    self.unfinished = path
                    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644), "wb") as dst:
                        while True:                  # copy in a loop, so reading and writing differ
                            if self.halt.is_set():
                                return fail(self.tr("Download stopped"))
                            try:
                                chunk = src.read(1 << 20)
                            except (urllib.error.URLError, ConnectionError, TimeoutError,
                                    http.client.HTTPException):
                                return fail(self.tr("Verso Station is not answering."))
                            if not chunk:
                                break
                            try:
                                dst.write(chunk)     # a local problem: the folder or the file
                            except OSError as e:
                                return fail(self.tr("Could not save {name}: {error}",
                                                    name=name, error=str(e)[:160]))
                            got += len(chunk)
                            if size and time.monotonic() - said > .3:    # a small file needs no number
                                said = time.monotonic()
                                self.GLib.idle_add(self.note, f"{batch}{min(99, got * 100 // size)} % \u00b7 {name}")
            except OSError as e:                     # unique_path, os.open or the copy: local problems
                return fail(self.tr("Could not save {name}: {error}",
                                    name=name, error=str(e)[:160]))
            self.unfinished = None
            return self.GLib.idle_add(self.downloaded, path, artifact["artifact_id"], after)

        threading.Thread(target=work, daemon=True).start()

    def downloading(self, on):
        """The way to stop is on screen while files come."""
        if getattr(self, "halt_button", None) is not None:
            self.halt_button.set_visible(on)
            self.halt_button.set_sensitive(not self.halt.is_set())

    def download_stop(self):
        """The file under way is dropped with its unfinished copy, the rest of the batch never starts."""
        self.halt.set()
        self.halt_button.set_sensitive(False)       # a silent server may hold the last read a while
        self.note("Stopping")

    def download_drop(self):
        """The window closes and its threads die with it: half a file must not pass for a whole one."""
        self.halt.set()
        path, self.unfinished = self.unfinished, None
        if path:
            try:
                os.remove(path)
            except OSError:
                pass            # its own thread was faster
        return False            # and the window does close

    def download_failed(self, text, after=None):
        """A download that failed or was stopped, reported from its thread onto the GTK thread."""
        self.busy = None
        if after is None:
            self.downloading(False)
        (self.alarm if after is None and not self.halt.is_set() else self.note)(text)
        self.render()
        if after is not None:
            self.GLib.idle_add(after, False)
        return False

    def downloaded(self, path, artifact_id, after=None):
        self.saved[artifact_id] = path   # on the GTK thread only: signature() reads self.saved
        self.busy = None
        self.note(self.tr("Saved to {folder}", folder=os.path.dirname(path)))
        if after is None:
            self.downloading(False)
            self.open_folder()           # a single file shows its folder; a batch waits for the last
        self.render()
        if after is not None:
            self.GLib.idle_add(after, True)
        return False

    def open_folder(self):
        if getattr(self, "Gio", None) is None:
            return
        folder = self.downloads()
        os.makedirs(folder, exist_ok=True)
        self.Gio.AppInfo.launch_default_for_uri(self.GLib.filename_to_uri(folder), None)

    def open_downloads(self):
        self.open_folder()

    def pair(self):
        import devices
        self.select("devices")
        devices.pair(self)

    def update(self):
        """The check of the sidebar button: what is new is shown, and only a yes builds it."""
        import updates
        updates.soon(self)

    def server(self):
        subprocess.Popen(["systemctl", "--user", "start", "verso-station"], start_new_session=True)
        self.started = time.monotonic()
        self.render()


def main():
    import needs
    if not needs.met():
        return needs.explain(APP_ID, ICONS)
    import gi
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gio, GLib
    app = Adw.Application(application_id=APP_ID, flags=Gio.ApplicationFlags.DEFAULT_FLAGS)
    window, pairing = [], ["--pair" in sys.argv]    # --pair: straight to "Connect a device…"
    asked = next((a.partition("=")[2] for a in sys.argv if a.startswith("--view=")), "")   # from a menu or a notification
    view = [asked if asked.partition("/")[0] in ["updates", *(v[0] for v in VIEWS)] else ""]      # "updates": the check, on any page; "tasks/ID": one task

    def on_activate(_app):
        if not window:
            window.append(Station(app))
        window[0].win.present()
        if view[0]:
            name, view[0] = view[0], ""
            name, _, rid = name.partition("/")
            if name == "updates":
                window[0].update()
            elif name == "tasks" and rid:
                window[0].tasks.reveal(rid)
            else:
                window[0].select(name)
        if pairing[0]:
            pairing[0] = False
            window[0].pair()

    def on_pair(*_):
        pairing[0] = True
        app.activate()

    def on_view(_a, name):
        view[0] = name.get_string()
        app.activate()

    app.connect("activate", on_activate)
    show = Gio.SimpleAction.new("view", GLib.VariantType.new("s"))
    show.connect("activate", on_view)
    app.add_action(show)
    action = Gio.SimpleAction.new("pair", None)
    action.connect("activate", on_pair)
    app.add_action(action)
    app.register(None)
    if (pairing[0] or view[0]) and app.get_is_remote():     # a window is open already: it shows the dialog or the section
        if pairing[0]:
            app.activate_action("pair", None)
        else:
            app.activate_action("view", GLib.Variant("s", view[0]))
        app.get_dbus_connection().flush_sync(None)
        return 0
    return app.run(None)   # nothing is started or stopped here: opening the window changes nothing


if __name__ == "__main__":
    main()
