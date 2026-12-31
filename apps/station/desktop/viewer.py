#!/usr/bin/python3
"""One file of the station, opened: a picture, a video, a sound or a text in a window of its own, and
the way on — its neighbours in the list, the program this computer opens such files with, a download.

A player and another program need a file on the disk, so those two get a copy in the cache folder;
clean() keeps the folder small, when the window starts and before every copy. Nothing from the station is ever run: a file
is handed to the viewer of its type, a text (a script or a page too) to the text editor, and what
has no such viewer can only be downloaded."""
import json
import os
import shutil
import threading
import time
import urllib.parse

import gallery

TEXT_LIMIT = 1024 * 1024    # bytes of a text shown here; the whole of it opens in the editor
CHUNK = 50                  # files read at once past the edge of the page
MIN_ZOOM, MAX_ZOOM = 0.1, 8     # of the size of the file
KEEP = 24 * 3600            # seconds a copy stays: another program may open it once more
COPIES = 5 * 2 ** 30        # bytes of copies kept at most, but for the one that is asked for


def folder():
    return os.path.join(os.environ.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache"), "verso", "open")


def home_of(aid):
    """The id comes from the server: only its last component may name anything here."""
    name = os.path.basename(str(aid))
    return os.path.join(folder(), name if name not in ("", ".", "..") else "file")


def clean(wanted=None, more=0):
    """Copies nobody opened for a day go, and the oldest of the rest while they and the `more` bytes
    to come are over COPIES. The one at `wanted` and one still being written stay. A program that
    has a copy open reads it to the end all the same."""
    found, total = [], more
    try:
        homes = [e.path for e in os.scandir(folder())]
    except OSError:
        return
    for home in homes:
        try:
            files = list(os.scandir(home))
            at, size = os.path.getmtime(home), sum(e.stat().st_size for e in files)
        except OSError:             # gone meanwhile, or not a copy of ours
            continue
        old = time.time() - at > KEEP
        busy = any(e.name.endswith(".part") for e in files) and not old
        found.append((at, size, home, old, home == wanted or busy))
    for _at, size, home, old, stays in sorted(found, reverse=True):     # the freshest first
        total += size
        if not stays and (old or total > COPIES):
            shutil.rmtree(home, ignore_errors=True)
            total -= size


def forget(ids):
    """A file deleted for good leaves no copy behind."""
    for aid in ids:
        shutil.rmtree(home_of(aid), ignore_errors=True)


def copy(station, a, stopped=lambda: False):
    """The file as a private copy on this disk, under its own name; made once. None if stopped."""
    home = home_of(a["artifact_id"])
    os.makedirs(home, mode=0o700, exist_ok=True)
    name = os.path.basename(str(a.get("name") or "").replace("\0", ""))
    path = os.path.join(home, name if name not in ("", ".", "..") else "file")
    if os.path.isfile(path) and os.path.getsize(path) == a.get("size"):
        os.utime(home)
        return path
    clean(home, a.get("size") or 0)
    part = f"{home}/.{threading.get_ident()}.part"
    try:
        with station.h["verso_open"](f"/artifacts/{a['artifact_id']}/content", timeout=20) as src, \
                open(part, "wb") as out:
            while block := src.read(1 << 20):
                if stopped():
                    return None
                out.write(block)
        os.replace(part, path)
    finally:
        if os.path.exists(part):
            os.unlink(part)
    return path


def app_for(a):
    """The program of this computer for such a file, or None: only types that are looked at."""
    from gi.repository import Gio
    mime = gallery.mime_of(a)
    if gallery.form_of(a) == "text":
        mime = "text/plain"         # never a browser or an interpreter
    elif mime != "application/pdf" and mime.split("/")[0] not in ("image", "video", "audio", "model"):
        return None
    return Gio.AppInfo.get_default_for_type(mime, False)


def launch(station, a, say=None):
    """Hand a copy to that program. `say` gets the progress and the failure, else a toast does."""
    say = say or (lambda text: text and station.toast(text))
    app = app_for(a)
    if app is None:
        say(station.tr("No program here opens this type of file."))
        return
    say(station.tr("Loading\u2026"))

    def work():
        try:
            path = copy(station, a)
        except Exception:
            path = None

        def done():
            from gi.repository import Gio
            try:
                if path is None:
                    raise OSError("no copy")
                app.launch([Gio.File.new_for_path(path)], None)
                say("")
            except Exception:
                say(station.tr("The file could not be opened."))
            return False
        station.GLib.idle_add(done)
    threading.Thread(target=work, daemon=True).start()


def to_clipboard(station, a):
    """The picture itself, for a chat or an editor, and its file, for a folder."""
    station.note(station.tr("Loading\u2026"))

    def work():
        try:
            path = copy(station, a)
            with open(path, "rb") as f:
                data = f.read()
        except Exception:
            data = None

        def done():
            if data is None:
                station.note("")
                station.toast("The file could not be read.")
                return False
            Gdk, Gio, GLib = station.Gdk, station.Gio, station.GLib
            both = Gdk.ContentProvider.new_union([
                Gdk.ContentProvider.new_for_bytes(gallery.mime_of(a), GLib.Bytes.new(data)),
                Gdk.ContentProvider.new_for_bytes(
                    "text/uri-list", GLib.Bytes.new((Gio.File.new_for_path(path).get_uri() + "\r\n").encode()))])
            Gdk.Display.get_default().get_clipboard().set_content(both)
            station.note("")
            station.toast("The image is copied")
            return False
        station.GLib.idle_add(done)
    threading.Thread(target=work, daemon=True).start()


class Neighbours:
    """The files around the opened one, in the order of the list it was opened from: the page on screen
    first, and beyond its edges what the station answers for the same query. The query is kept as it
    was, whatever happens to the page behind the window. `at` is None for a file of no list."""

    def __init__(self, station, a, among=None):
        if among is not None:       # a list of its own, whole: the results of one task
            self.known = dict(enumerate(among))
            self.at = next((i for i, x in self.known.items() if x["artifact_id"] == a["artifact_id"]), None)
            self.total = len(among) if self.at is not None else 0
            return
        import files
        self.station, hidden = station, station.selected == "hidden"
        items, total, _size, _ok = files.current(station, hidden)
        page = files.page_of(station, hidden, items)
        first = station.files.page.get("hidden" if hidden else "gallery", 0) * station.files.per
        self.known = {first + i: x for i, x in enumerate(page)}
        self.at = next((i for i, x in self.known.items() if x["artifact_id"] == a["artifact_id"]), None)
        self.total = total if self.at is not None else 0
        self.query = station.files.query()
        self.query["hidden"] = "true" if hidden else "false"

    def has(self, step):
        return self.at is not None and 0 <= self.at + step < self.total

    def read(self, index):
        """The file at `index`, in a thread; None when the list got shorter."""
        if index not in self.known:
            first = index // CHUNK * CHUNK
            params = urllib.parse.urlencode({**self.query, "limit": CHUNK, "offset": first})
            with self.station.h["verso_open"](f"/admin/files?{params}", admin=True, timeout=10) as r:
                for i, x in enumerate(json.load(r)["files"]):
                    self.known.setdefault(first + i, x)
        return self.known.get(index)


def canvas(station, on_zoom):
    """A picture that is fitted to the window or enlarged under the pointer: `(widget, show, zoom)`.
    `zoom(None)` fits, `zoom(1)` is one pixel of the file per pixel of the screen; the wheel and a
    double click zoom, a drag moves what does not fit. `on_zoom` hears the scale on screen."""
    Gtk, Gdk = station.Gtk, station.Gdk
    pic = Gtk.Picture(can_shrink=True)
    scroll = Gtk.ScrolledWindow(child=pic, vexpand=True, hexpand=True)
    bars = (scroll.get_hadjustment(), scroll.get_vadjustment())
    now = {"scale": None, "want": None, "real": False, "mouse": None}

    def size():
        p, dense = pic.get_paintable(), pic.get_scale_factor()
        return (p.get_intrinsic_width() / dense, p.get_intrinsic_height() / dense) if p else (1, 1)

    def fitted():
        w, h = size()
        return min(1, scroll.get_width() / w, scroll.get_height() / h) or 1

    def tell():
        if now["real"]:
            on_zoom(now["scale"] or fitted(), now["scale"] is None)

    def zoom(scale, at=None):
        if not now["real"]:
            return
        old = now["scale"] or fitted()
        if scale is not None:
            scale = min(MAX_ZOOM, max(min(MIN_ZOOM, fitted()), scale))
        room = (scroll.get_width(), scroll.get_height())
        at = at or (room[0] / 2, room[1] / 2)
        now["scale"] = scale
        align = Gtk.Align.FILL if scale is None else Gtk.Align.CENTER
        pic.set_halign(align)
        pic.set_valign(align)
        pic.set_content_fit(Gtk.ContentFit.SCALE_DOWN if scale is None else Gtk.ContentFit.FILL)
        if scale is None:
            now["want"] = None
            pic.set_size_request(-1, -1)
        else:
            want = []
            for bar, full, seen, p in zip(bars, size(), room, at):
                left = max(0, (seen - full * old) / 2)          # a small picture stands in the middle
                point = (bar.get_value() + p - left) / old      # the pixel under the pointer stays there
                want.append(point * scale + max(0, (seen - full * scale) / 2) - p)
            now["want"] = want
            pic.set_size_request(*(max(1, round(n * scale)) for n in size()))
        tell()

    def settled(*_):
        """The new size is known to the scroller only after the layout: the place is put back then."""
        if now["want"] is not None:
            for bar, value in zip(bars, now["want"]):
                bar.set_value(value)
        elif now["scale"] is None:
            tell()

    for bar in bars:
        bar.connect("changed", settled)

    def show(texture, real):
        """`real` — the file itself; before it comes, its small preview stands in, stretched."""
        now.update(real=False, scale=None, want=None)
        pic.set_size_request(-1, -1)
        pic.set_halign(Gtk.Align.FILL)
        pic.set_valign(Gtk.Align.FILL)
        pic.set_content_fit(Gtk.ContentFit.SCALE_DOWN if real else Gtk.ContentFit.CONTAIN)
        pic.set_paintable(texture)
        now["real"] = real
        tell()

    def toggle(_g, presses, x, y):
        if presses == 2:
            zoom(None if now["scale"] else 1, (x, y))

    def wheel(_c, _dx, dy):
        zoom((now["scale"] or fitted()) * 1.2 ** -dy, now["mouse"])
        return True

    def begin(*_):
        now["want"], now["from"] = None, [bar.get_value() for bar in bars]

    def move(_g, dx, dy):
        for bar, start, d in zip(bars, now["from"], (dx, dy)):
            bar.set_value(start - d)

    click = Gtk.GestureClick()
    click.connect("pressed", toggle)
    drag = Gtk.GestureDrag()
    drag.connect("drag-begin", begin)
    drag.connect("drag-update", move)
    spin = Gtk.EventControllerScroll(flags=Gtk.EventControllerScrollFlags.VERTICAL,
                                     propagation_phase=Gtk.PropagationPhase.CAPTURE)
    spin.connect("scroll", wheel)
    mouse = Gtk.EventControllerMotion()
    mouse.connect("motion", lambda _c, x, y: now.update(mouse=(x, y)))
    mouse.connect("leave", lambda *_: now.update(mouse=None))
    for c in (click, drag, spin, mouse):
        scroll.add_controller(c)
    scroll.zoom_by = lambda k: zoom((now["scale"] or fitted()) * k)
    return scroll, show, zoom


def show(station, a, among=None):
    """The window of one file and, by the arrows, of its neighbours in the list. What it holds follows
    from the type; Escape closes it."""
    Gtk, Gdk = station.Gtk, station.Gdk
    around = Neighbours(station, a, among)
    win = Gtk.Window(transient_for=station.win, modal=True, default_width=900,
                     default_height=200 if gallery.form_of(a) == "audio" else 700)
    win.add_css_class("station")
    root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, margin_end=12, margin_start=12,
                   margin_top=12, margin_bottom=12)
    win.set_child(root)
    body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, vexpand=True)
    root.append(body)
    wait = station.muted("")
    root.append(wait)
    now = {"a": a, "turn": 0, "zoom": None, "by": None}     # `turn` drops the answers for a file left behind
    streams = []

    def stop():
        now["turn"] += 1
        for s in streams:           # the sound stops with its file
            s.pause()
            s.clear()
        streams.clear()
    win.connect("destroy", lambda *_: stop())
    win.connect("close-request", lambda *_: stop() and False)

    def background(read, use, failed):
        """`read` in a thread, `use` its answer on the GTK thread — unless another file is open now."""
        turn = now["turn"]
        wait.set_text(station.tr("Loading\u2026"))

        def work():
            try:
                got = read(lambda: now["turn"] != turn)
            except Exception:
                got = None

            def done():
                if now["turn"] == turn:
                    if got is None:
                        wait.set_text(station.tr(failed))
                    else:
                        wait.set_text("")
                        use(got)
                return False
            station.GLib.idle_add(done)
        threading.Thread(target=work, daemon=True).start()

    # ----- the row below: the neighbours, the scale, the ways on -----
    row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.END)

    def icon(name, tip, cb):
        b = Gtk.Button(icon_name=name, tooltip_text=station.tr(tip), valign=Gtk.Align.CENTER)
        b.add_css_class("flat")
        b.connect("clicked", lambda _b: cb())
        row.append(b)
        return b

    back = icon("go-previous-symbolic", "Previous file", lambda: go(-1))
    place = station.muted("")
    place.set_wrap(False)
    row.append(place)
    ahead = icon("go-next-symbolic", "Next file", lambda: go(1))
    scale = Gtk.Button(valign=Gtk.Align.CENTER)
    scale.add_css_class("flat")
    scale.connect("clicked", lambda _b: now["zoom"] and now["zoom"](1 if now["fit"] else None))
    row.append(scale)
    row.append(Gtk.Box(hexpand=True))
    outside = station.button("Open in another program", lambda: other(), "pill")
    outside.get_child().set_ellipsize(station.Pango.EllipsizeMode.END)
    row.append(outside)
    row.append(station.button("Download", lambda: station.download(now["a"]), "pill"))
    row.append(station.button("Close", win.close, "pill"))
    root.append(row)

    def other():
        turn = now["turn"]
        for s in streams:           # one player at a time
            s.pause()
        launch(station, now["a"], lambda text: now["turn"] == turn and wait.set_text(text))

    def zoomed(value, fit):
        now["fit"] = fit
        scale.set_label(f"{value * 100:.0f} %")
        scale.set_tooltip_text(station.tr("Actual size" if fit else "Fit to the window"))

    def go(step):
        if not around.has(step):
            return
        around.at += step
        index = around.at
        stop()
        sync()
        if index in around.known:
            fill(around.known[index])
        else:
            background(lambda _left: around.read(index), fill, "The file could not be read.")

    def sync():
        many = around.total > 1
        for w in (back, place, ahead):
            w.set_visible(many)
        back.set_sensitive(around.has(-1))
        ahead.set_sensitive(around.has(1))
        if many:
            place.set_text(station.tr("{n} of {total}", n=around.at + 1, total=around.total))

    def fill(a):
        """The body for one file; the one before it is gone already."""
        form = gallery.form_of(a)
        now.update(a=a, zoom=None, by=None, fit=True)
        win.set_title(str(a.get("name") or "?"))
        wait.set_text("")
        scale.set_visible(False)
        while (old := body.get_first_child()) is not None:
            body.remove(old)
        app = app_for(a)
        outside.set_visible(app is not None)
        if app is not None:
            outside.set_label(station.tr("Open in {app}", app=app.get_display_name()))
        if form == "image":
            box, paint, zoom = canvas(station, zoomed)
            body.append(box)
            small = gallery.state(station)["cache"].get(a["artifact_id"])
            if small:
                paint(gallery.texture(small), False)

            def whole(got):
                pix, (w, h) = got
                paint(gallery.texture(pix), True)
                now.update(zoom=zoom, by=box.zoom_by)
                scale.set_visible(True)
                text = f"{w} \u00d7 {h}"
                if pix.get_width() < w:     # past what is held in memory: said, not passed off
                    text += " \u00b7 " + station.tr("shown at {w} \u00d7 {h}", w=pix.get_width(), h=pix.get_height())
                wait.set_text(text)
            background(lambda left: gallery.picture(station, a, left), whole,
                       "This file is not a picture we can show.")
        elif form == "text":
            view = Gtk.TextView(editable=False, cursor_visible=False, monospace=True,
                                wrap_mode=Gtk.WrapMode.WORD_CHAR, left_margin=10, right_margin=10,
                                top_margin=10, bottom_margin=10)
            body.append(Gtk.ScrolledWindow(vexpand=True, hexpand=True, child=view))

            def read(text):
                view.get_buffer().set_text(text)
                if (a.get("size") or 0) > TEXT_LIMIT:
                    wait.set_text(station.tr("The first {n} of the file.", n=gallery.human(station, TEXT_LIMIT)))
            background(lambda _left: gallery.head(station, a, TEXT_LIMIT), read, "The file could not be read.")
        elif form is not None:          # a video or a sound
            def play(path):
                media = Gtk.MediaFile.new_for_filename(path)
                streams.append(media)
                media.connect("notify::error", lambda m, _p: m.get_error() is not None and wait.set_text(
                    station.tr("This file cannot be played here. Open it in another program.")))
                if form == "video":
                    screen = Gtk.Video(vexpand=True, hexpand=True)
                    screen.set_media_stream(media)
                else:
                    screen = Gtk.MediaControls(media_stream=media, hexpand=True, vexpand=True,
                                               valign=Gtk.Align.CENTER)
                body.append(screen)
                media.play()
            background(lambda left: copy(station, a, left), play, "The file could not be read.")
        else:                           # an archive between two pictures: named, not skipped
            body.append(Gtk.Image(icon_name=gallery.file_icon(a.get("media_type")), pixel_size=96, vexpand=True))
            wait.set_text(station.tr("This file cannot be shown here."))

    def key(_c, value, _code, mods):
        if mods & (Gdk.ModifierType.CONTROL_MASK | Gdk.ModifierType.ALT_MASK):
            return False
        if value == Gdk.KEY_Escape:
            win.close()
        elif value in (Gdk.KEY_Left, Gdk.KEY_Right) and not isinstance(win.get_focus(), Gtk.Range):
            go(1 if value == Gdk.KEY_Right else -1)     # on the slider of a player they seek
        elif now["zoom"] and value in (Gdk.KEY_plus, Gdk.KEY_equal, Gdk.KEY_KP_Add):
            now["by"](1.25)
        elif now["zoom"] and value in (Gdk.KEY_minus, Gdk.KEY_KP_Subtract):
            now["by"](0.8)
        elif now["zoom"] and value in (Gdk.KEY_0, Gdk.KEY_KP_0):
            now["zoom"](None)
        elif now["zoom"] and value in (Gdk.KEY_1, Gdk.KEY_KP_1):
            now["zoom"](1)
        else:
            return False
        return True

    keys = Gtk.EventControllerKey(propagation_phase=Gtk.PropagationPhase.CAPTURE)
    keys.connect("key-pressed", key)
    win.add_controller(keys)
    sync()
    fill(a)
    win.present()
