#!/usr/bin/python3
"""Gallery — the artifacts of the last runs as pictures: a grid of small tiles, each filled by
one read of /artifacts/{id}/content, and a large preview when a tile is clicked.

A picture (PNG/JPEG/WEBP) is drawn small, a video as one of its frames (ffmpeg, over a copy that is
deleted at once), a text as its first lines. Bounded and polite: at most three reads at a time, a size
limit for each, a small cache per window and a bigger one on the disk, so a picture is read whole
only once; what a turned page still waited for is dropped, and every widget touched from the GTK thread with idle_add.
Nothing is requested unless this page is really being drawn."""
import functools
import os
import shutil
import subprocess
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from page import number

TILE = 210          # the width one tile is measured for; the columns follow from the width given
PIXELS = 100_000_000   # of an opened picture held in memory, 400 MB; a bigger one is scaled to it
SIDE = 16384        # the longest side a texture may have
MAX_BYTES = 256 * 1024 * 1024   # of a picture held in memory, opened or not; tiles have limits.py
TEXT_HEAD = 2048                # bytes of a text read for its tile
TEXT_LINES = 9                  # lines of them that fit the picture area
CONCURRENT = 3      # reads at the same time
PREVIEWABLE = ("image/png", "image/jpeg", "image/webp")
TEXT_TYPES = ("application/json", "application/xml", "application/yaml", "application/x-yaml",
              "application/toml", "application/x-subrip", "application/javascript",
              "application/x-sh", "application/x-shellscript", "application/x-ndjson")
CACHE = 96          # tiles kept for this window: the biggest page of Files (files.MAX_PAGE)
KEEP_BYTES = 200 * 2 ** 20      # of small pictures kept on the disk between two runs
KEEP_DAYS = 30                  # without a look, and one is gone: its file may be, too
GAP = 12            # pixels between two tiles
PREVIEW = 120       # the height of the picture area, the same in every tile


def columns(width):
    """How many equal columns the tiles get: the widest set that fits the width given, never
    fewer than two. It looks at the width alone — never at how many artifacts there are — so a
    page keeps its shape while the data comes and goes."""
    for cols in (6, 4, 3):
        if width >= cols * TILE + (cols - 1) * GAP:
            return cols
    return 2


@functools.lru_cache(maxsize=1)
def tile_manager():
    """The class of the layout manager of the tiles, built once per process: Gtk is imported here
    and nowhere earlier, so this module can be read without any display. It puts the tiles in as
    many equal columns as the width given allows, gives every tile of a page the height of the
    tallest of them, and keeps no cache of its own — the widget asks, it answers. Every grid is
    given a fresh instance of the class this returns."""
    import gi
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gdk, Gtk

    class TileLayoutManager(Gtk.LayoutManager):
        __gtype_name__ = "StationTileGrid"

        def _children(self, widget):
            out = []
            child = widget.get_first_child()
            while child is not None:
                out.append(child)
                child = child.get_next_sibling()
            return out

        def _plan(self, widget, width):
            """The columns, the width of one cell, the children and the one height they all get."""
            cols = columns(width)
            cell = max(1, (width - (cols - 1) * GAP) // cols)
            kids = self._children(widget)
            tall = 0
            for child in kids:
                tall = max(tall, child.measure(Gtk.Orientation.VERTICAL, cell)[1])
            return cols, cell, kids, tall

        def do_get_request_mode(self, widget):
            return Gtk.SizeRequestMode.HEIGHT_FOR_WIDTH

        def do_measure(self, widget, orientation, for_size):
            if orientation != Gtk.Orientation.VERTICAL:
                return 0, 0, -1, -1
            width = for_size if for_size and for_size > 0 else 450
            cols, _cell, kids, tall = self._plan(widget, width)
            rows = (len(kids) + cols - 1) // cols
            total = max(0, rows * (tall + GAP) - GAP) if rows else 0   # the last gap is not a gap
            return total, total, -1, -1

        def do_allocate(self, widget, width, height, baseline):
            w = width if width and width > 0 else 450
            cols, cell, kids, tall = self._plan(widget, w)
            # tiles keep their natural height; the room under a short page stays empty, as the
            # design asked before it tried to fill the screen
            row_h = tall
            x = 0
            y = 0
            for i, child in enumerate(kids):
                if i and i % cols == 0:
                    x = 0
                    y += row_h + GAP
                rect = Gdk.Rectangle()      # empty, then field by field: kwargs are ignored
                rect.x, rect.y = x, y
                rect.width, rect.height = cell, row_h
                child.size_allocate(rect, -1)
                x += cell + GAP
            return

    return TileLayoutManager


FALLBACK_ICON = "text-x-generic-symbolic"   # GNOME has no application-x-generic-symbolic


def file_icon(media_type):
    """What a file we cannot draw shows: the icon its own type asks for, so a video is not passed
    off as an unknown picture and an archive is not a picture either."""
    mime = str(media_type or "").lower().split(";")[0].strip()
    if mime.startswith("image/"):
        return "image-x-generic-symbolic"
    if mime.startswith("video/"):
        return "video-x-generic-symbolic"
    if mime.startswith("audio/"):
        return "audio-x-generic-symbolic"
    if mime.startswith("text/") or mime in ("application/json", "application/xml"):
        return "text-x-generic-symbolic"
    if mime == "application/pdf":
        return "x-office-document-symbolic"
    if mime in ("application/zip", "application/gzip", "application/x-tar",
                "application/x-7z-compressed", "application/x-bzip2"):
        return "package-x-generic-symbolic"
    return FALLBACK_ICON


def mime_of(art):
    return str(art.get("media_type") or "").lower().split(";")[0].strip()


def form_of(art):
    """How a file can be shown here: "image", "video", "audio", "text", or None for its icon only."""
    mime = mime_of(art)
    size = art.get("size")
    if not isinstance(size, (int, float)) or size <= 0:
        return None
    if mime in PREVIEWABLE:
        return "image" if size <= MAX_BYTES else None   # beyond that another program opens it
    if mime.startswith(("video/", "audio/")):
        return mime.split("/")[0]
    return "text" if mime.startswith("text/") or mime in TEXT_TYPES else None


def tile_form(station, art):
    """form_of() for a tile: None too for a file over the size the user set for previews."""
    form = form_of(art)
    limit = station.limits.get(f"preview_{form}")
    return None if limit is not None and art["size"] > limit * 2 ** 20 else form


def human(station, size):
    """A size as the server reports it — unknown stays an em dash, never a zero."""
    if not isinstance(size, (int, float)) or size < 0:
        return "\u2014"
    for unit in ("B", "KiB", "MiB", "GiB", "TiB"):
        if size < 1024 or unit == "TiB":
            return f"{number(station, size, 0 if unit == 'B' else 1)} {station.tr(unit)}"
        size /= 1024


def kind_of(data):
    """What the bytes really are, from their own head: the claimed type alone is never trusted."""
    if data[:8] == b"\x89PNG\r\n\x1a\n":
        return "png"
    if data[:3] == b"\xff\xd8\xff":
        return "jpeg"
    if data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        return "webp"
    return None


def decode(data, kind, size, seen=None):
    """Decode down to `size` while reading, so a big file never becomes a big image in memory. `seen`
    is a list that gets the width and the height the file itself has."""
    import gi
    from gi.repository import GdkPixbuf
    loader = None
    try:
        loader = GdkPixbuf.PixbufLoader.new_with_type(kind)

        def on_size(_loader, width, height):
            w, h = max(1, width), max(1, height)
            big = max(w, h)
            scale = min(1.0, size / big, (PIXELS / (w * h)) ** 0.5)
            if seen is not None:
                seen[:] = w, h
            loader.set_size(max(1, int(w * scale)), max(1, int(h * scale)))

        loader.connect("size-prepared", on_size)
        loader.write(data)
        loader.close()
        return loader.get_pixbuf()
    except Exception:
        return None


def texture(pix):
    """A picture to paint: a texture, so the widget keeps the real shape of the bytes."""
    from gi.repository import Gdk
    return Gdk.Texture.new_for_pixbuf(pix)


def state(station):
    """One small record per window: the tile cache, what is being read now, and the one pool."""
    st = getattr(station, "_gallery", None)
    if st is None:
        st = station._gallery = {"cache": {}, "order": [], "live": {},
                                 "pool": ThreadPoolExecutor(max_workers=CONCURRENT)}
        threading.Thread(target=sweep, daemon=True).start()
    return st


def remember(st, aid, pix):
    """Keep at most CACHE tiles; the oldest go first, so the window cannot grow forever."""
    if aid in st["cache"]:      # one tile is kept once, so the order holds no duplicates
        st["order"].remove(aid)
    st["cache"][aid] = pix
    st["order"].append(aid)
    while len(st["order"]) > CACHE:
        st["cache"].pop(st["order"].pop(0), None)


def head(station, a, limit):
    """The first `limit` bytes of a text, as text; a character cut in two at the end is dropped."""
    with station.h["verso_open"](f"/artifacts/{a['artifact_id']}/content", timeout=20) as src:
        data = src.read(limit)
    if data[:2] in (b"\xff\xfe", b"\xfe\xff"):
        return data.decode("utf-16", "ignore").replace("\0", "")
    return data.decode("utf-8-sig", "replace").rstrip("\ufffd").replace("\0", "")


def frame(path, size):
    """One frame of a video as PNG bytes: a second in, past a black start, or the very first one."""
    for skip in ("1", "0"):
        got = subprocess.run(
            ["ffmpeg", "-nostdin", "-v", "error", "-threads", "2", "-ss", skip, "-i", "file:" + path,
             "-map", "0:v:0", "-frames:v", "1", "-vf", f"scale={size}:{size}:force_original_aspect_ratio=decrease",
             "-f", "image2pipe", "-c:v", "png", "-"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=30)
        if got.stdout:
            return got.stdout
    return b""


def folder():
    """Where the small pictures stay between two runs of the window."""
    return os.path.join(os.environ.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache"), "verso", "thumbs")


def thumb_path(a, size):
    """The small picture of a file: a file never changes under its id, so nothing ever goes stale.
    The id comes from the server: only its last component may name anything here."""
    aid = os.path.basename(str(a["artifact_id"])).lstrip(".")
    return os.path.join(folder(), f"{aid}.{a.get('size')}.{size}.png") if aid else None


def kept(path):
    """The small picture kept at `path`, or None; reading it says it is still wanted."""
    from gi.repository import GdkPixbuf
    try:
        pix = GdkPixbuf.Pixbuf.new_from_file(path)
        os.utime(path)
        return pix
    except Exception:       # GLib.Error for a file that is not there or not whole
        return None


def keep(path, pix):
    """Written beside and moved into place; a disk that is full costs only the next read."""
    part = f"{path}.{threading.get_ident()}.part"
    try:
        os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
        pix.savev(part, "png", [], [])
        os.replace(part, path)
    except Exception:
        try:
            os.unlink(part)
        except OSError:
            pass


def sweep():
    """The small pictures nobody looked at for KEEP_DAYS go, and the oldest over KEEP_BYTES."""
    found, total = [], 0
    try:
        with os.scandir(folder()) as entries:
            for e in entries:
                info = e.stat()
                found.append((info.st_mtime, info.st_size, e.path))
    except OSError:
        return
    for at, size, path in sorted(found, reverse=True):      # the freshest first
        total += size
        if total > KEEP_BYTES or time.time() - at > KEEP_DAYS * 86400:
            try:
                os.unlink(path)
            except OSError:
                pass


def forget(station, ids):
    """Files deleted for good leave no small picture behind, neither here nor on the disk."""
    st, gone = state(station), {os.path.basename(str(i)).lstrip(".") for i in ids}
    for aid in ids:
        st["cache"].pop(aid, None)
        if aid in st["order"]:
            st["order"].remove(aid)
        if aid in st["live"]:
            st["live"][aid]["forget"] = True        # what is being read now is not kept either
    try:
        names = [n for n in os.listdir(folder()) if n.split(".")[0] in gone]
    except OSError:
        return
    for name in names:
        try:
            os.unlink(os.path.join(folder(), name))
        except OSError:
            pass


class Left(Exception):
    """Nobody waits for this file any more."""


def whole(src):
    """A connection that broke is a failure to try again, not a picture that cannot be drawn."""
    if getattr(src, "length", None):
        raise OSError("the answer was cut short")


def load(station, a, size, left=lambda: False):
    """What the tile of a file shows: a picture, the first lines of a text, or None when it has
    nothing to show. In a thread; `left` says the page was turned, and then a copy stops."""
    form = form_of(a)
    if form == "text":
        return head(station, a, TEXT_HEAD)
    if form not in ("image", "video"):
        return None
    path = thumb_path(a, size)
    pix = kept(path) if path else None
    if pix is not None or form == "video" and not shutil.which("ffmpeg"):
        return pix
    with station.h["verso_open"](f"/artifacts/{a['artifact_id']}/content", timeout=20) as src:
        if form == "video":
            with tempfile.NamedTemporaryFile(prefix="verso-frame-", dir="/var/tmp") as tmp:
                while block := src.read(1 << 20):
                    if left():
                        raise Left
                    tmp.write(block)
                whole(src)
                tmp.flush()
                data = frame(tmp.name, size)
        else:
            data = src.read(MAX_BYTES + 1)
            whole(src)
    kind = kind_of(data) if len(data) <= MAX_BYTES else None
    pix = decode(data, kind, size) if kind else None
    if pix is not None and path:
        keep(path, pix)
    return pix


def picture(station, a, left=lambda: False):
    """An opened picture at its own size: `(pixbuf, (width, height))`, or None. In a thread; `left`
    says nobody waits any more, and then nothing is decoded."""
    with station.h["verso_open"](f"/artifacts/{a['artifact_id']}/content", timeout=20) as src:
        data = src.read(MAX_BYTES + 1)
    kind, seen = kind_of(data) if len(data) <= MAX_BYTES else None, []
    pix = decode(data, kind, SIDE, seen) if kind and not left() else None
    return (pix, tuple(seen)) if pix is not None else None


def fill(station, st, a, apply):
    """Read one tile in a thread and hand it back on the GTK thread; a failure just leaves the tile
    as it was — a missing picture is said as missing, never invented."""
    live, aid = st["live"], a["artifact_id"]
    if aid in live:         # a newer tile asks for its own picture, not the old one's
        live[aid].update(apply=apply, left=False)
        return
    job = live[aid] = {"apply": apply, "left": False, "forget": False}

    def work():
        got, failed, left = None, False, False
        try:
            got = load(station, a, TILE, lambda: job["left"])
        except Left:
            left = True
        except Exception:
            failed = True

        def done():
            live.pop(aid, None)
            if job["forget"]:
                forget(station, [aid])
            elif left:
                if not job["left"]:         # the page came back while its copy was being given up
                    fill(station, st, a, job["apply"])
            elif not failed:
                # what a file cannot give is remembered too: the next redraw reads nothing again
                remember(st, aid, got if got is not None else "")
                if got is not None:
                    job["apply"](got)
            return False

        station.GLib.idle_add(done)

    job["future"] = st["pool"].submit(work)


def leave(station):
    """The page is drawn anew or another one is opened: what only the old one waited for is not read.
    The new page asks for its own right after, so what both show is still on its way."""
    live = state(station)["live"]
    for aid, job in list(live.items()):
        job["left"] = True
        if job["future"].cancel():
            del live[aid]
