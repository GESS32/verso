#!/usr/bin/python3
"""Files and Hidden — the station's file manager: one page of result files with search, a category,
a sort and a grid or a list, as many a page as the window holds, with a selection mode of its own.

The list comes from `GET /admin/files`: the search, the categories and the sort are the server's, and
nothing of them is repeated here. Thumbnails are the gallery's: bounded reads, a small cache, nothing
fetched for a file that has nothing to show; an opened file is the viewer's."""
import json
import os
import threading
import time
import urllib.parse

import gallery
import link
import page as frame
import viewer

FILE = "station-files-view"   # the layout and the sort, kept across restarts
PER_PAGE = 12       # the fewest files on a page; a bigger window gets more, see page_size()
MAX_PAGE = 96       # the most, whatever the monitor: the thumbnails cache holds one such page
TILE_H = 196        # the height of a tile and of a list row, as they are drawn with the stock font
ROW_H = 44
HEADS_H = 30        # the column titles over the list
THUMB = 32          # the preview of a list row
CHROME = 190        # what a page spends on its heading, the toolbar, the pager and the paddings
GAP = 12            # pixels between two tiles
DRAG = 8            # pixels a press moves before it is a frame and not a click
EDGE = 40           # pixels from the edge of the page where a frame scrolls it
PREVIEW = 132       # the height of the picture area, the same in every tile
ICON = 44           # pixels of a file icon, for what we never fetch
ELLIPSIZE_MIDDLE, ELLIPSIZE_END = 2, 3   # Pango's values
KINDS = (("all", "All files"), ("image", "Images"), ("video", "Video"), ("audio", "Audio"),
         ("document", "Documents"), ("archive", "Archives"), ("other", "Other"))
SORTS = (("new", "Newest first"), ("old", "Oldest first"), ("name", "By name"),
         ("size_desc", "Largest first"), ("size_asc", "Smallest first"))


def date_of(millis, now=None):
    """A compact moment of a file: the hour today, the day and the hour this year, the date before;
    nothing when the server said nothing — a missing date stays missing."""
    if not isinstance(millis, (int, float)) or millis <= 0:
        return ""
    t = (now if now is not None else time.time())
    local = time.localtime(millis / 1000)
    today = time.localtime(t)
    if local[:3] == today[:3]:
        return time.strftime("%H:%M", local)
    return f"{link.day(local)}, {time.strftime('%H:%M', local)}" if local[0] == today[0] else link.day(local, True)


def facts(station, a):
    """Files often share a name: the type, the size, the minute it was made and, on a line of its own,
    the tool that made it say which one this is."""
    import tasks
    about = [ext_of(a), gallery.human(station, a.get("size"))]
    if date_of(a.get("created_at")):
        made = time.localtime(a["created_at"] / 1000)
        about.append(f"{link.day(made, True)}, {time.strftime('%H:%M', made)}")
    tool = tasks.tool_titles(station.data).get(a.get("tool_id"))
    return " \u00b7 ".join(about) + (f"\n{tool}" if tool else "")


def ext_of(art):
    """The short type of a file: its extension in capitals when it has one, else its media type."""
    name = str(art.get("name") or "")
    if "." in name:
        ext = name.rsplit(".", 1)[1]
        if 1 < len(ext) <= 5 and ext.isalnum():
            return ext.upper()
    mime = str(art.get("media_type") or "")
    return mime.split("/")[-1].upper() if "/" in mime else (mime or "?")


def current(station, hidden):
    """What the page shows now: `(items, total, total_size, complete)`, as the server answered.
    `complete` is false while there is no answer for this page, and why() says what is wrong."""
    answer = (station.data or {}).get("files")
    if not answer or answer.get("missing") or answer.get("hidden", False) != hidden:
        return [], 0, 0, False
    return answer.get("files") or [], answer.get("total") or 0, answer.get("total_size") or 0, True


def why(station):
    """Why there is no list: a server without one, a read that failed, or one still under way."""
    data = station.data or {}
    if (data.get("files") or {}).get("missing"):
        return "This server has no list of files yet: update Verso Station"
    return "Verso Station is not answering" if "files" in data and data["files"] is None else "Loading\u2026"


def page_size(width, height, layout):
    """How many files fill a page of this room without scrolling: whole rows, never under PER_PAGE."""
    room = height - CHROME
    if layout == "list":
        fit = (room - HEADS_H) // (ROW_H + 6)
    else:
        fit = gallery.columns(width) * ((room + GAP) // (TILE_H + GAP))
    return max(PER_PAGE, min(MAX_PAGE, fit))


def page_of(station, hidden, items):
    """The files of the open page out of `items`: the server sends one page and poll() notes its
    offset. Empty while the page is still being read."""
    per = station.files.per
    offset = ((station.data or {}).get("files") or {}).get("offset") or 0
    start = station.files.page.get("hidden" if hidden else "gallery", 0) * per - offset
    return items[max(0, start):max(0, start + per)]


class FilesPage:
    """What Files and Hidden show and how it is read: the query they share, a page number for each, the
    layout, and what one file can be asked. It is `station.files`; the marks are the window's, since
    Tasks has them too. `folder` keeps the layout and the sort between two runs, None keeps nothing."""

    def __init__(self, station, folder=None):
        self.station, self.folder = station, folder
        self.q, self.type, self.sort, self.layout = "", "all", "new", "grid"
        self.page = {"gallery": 0, "hidden": 0}
        self.per = PER_PAGE         # files on a page, by the size of the window: fit()
        self.asked = None           # the query of the list that is being read, see read()
        self.fit_timer = None       # the debounce of a window being resized
        self.timer = None           # the debounce of the search field
        saved = None
        if folder:
            try:
                with open(os.path.join(folder, FILE), encoding="utf-8") as f:
                    saved = json.load(f)
            except (OSError, ValueError):
                pass
        if isinstance(saved, dict):
            if saved.get("layout") in ("grid", "list"):
                self.layout = saved["layout"]
            if isinstance(saved.get("sort"), str):
                self.sort = saved["sort"]

    def save(self):
        """One small JSON, moved into place like the theme: the page keeps what the user chose."""
        if self.folder is None:
            return
        tmp = os.path.join(self.folder, FILE + ".tmp")
        try:
            os.makedirs(self.folder, exist_ok=True)
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump({"layout": self.layout, "sort": self.sort}, f)
            os.replace(tmp, os.path.join(self.folder, FILE))
        except OSError:
            pass

    def query(self):
        """What the list is asked for, whatever its page and its layout are."""
        return {"q": self.q, "type": self.type, "sort": self.sort}

    def read(self, fresh=False):
        """The open page of the list, read on its own: it waits for nothing else the window asks. An
        answer to a query that is not the last one is dropped. `fresh`: what is on its way was asked
        before a change, so it is asked again."""
        view = self.station.selected
        if view not in ("gallery", "hidden") or not getattr(self.station, "GLib", None):
            return
        per = self.per
        offset = self.page.get(view, 0) * per
        query = {"limit": per, "offset": offset, "q": self.q or "", "type": self.type,
                 "sort": self.sort, "hidden": "true" if view == "hidden" else "false"}
        if query == self.asked and not fresh:
            return
        self.asked = query

        def work():
            try:
                with self.station.h["verso_open"]("/admin/files?" + urllib.parse.urlencode(query), admin=True,
                                          timeout=4) as r:
                    got = dict(json.load(r), offset=offset)   # which page this is
            except Exception as e:      # a server from before the list is told from a silent one
                got = {"missing": True} if getattr(e, "code", 0) == 404 else None

            def done():
                if self.asked is query:
                    self.asked = None
                    self.station.data["files"] = got
                    if (got or {}).get("counts"):
                        self.station.data["counts"] = got["counts"]
                        self.station.side_count_update()
                    self.station.render()
                    if self.station.selected == view and self.page.get(view, 0) * per != offset:
                        self.read()       # the list got shorter: the page went back to its end
                return False
            self.station.GLib.idle_add(done)

        threading.Thread(target=work, daemon=True).start()

    def fit(self):
        """The page size follows the room the window gives; the first file on screen stays on the
        page. True when it changed."""
        width, height = self.station.stack.get_width(), self.station.stack.get_height()
        if width <= 0 or height <= 0:
            return False
        per = page_size(width - 52, height, self.layout)   # 52: .page padding
        if per == self.per:
            return False
        for view, page in self.page.items():
            self.page[view] = page * self.per // per
        self.per = per
        return True

    def resized(self, *_size):
        """A resize comes as a burst: the page is fitted once, when the window has settled."""
        if self.fit_timer is not None:
            self.station.GLib.source_remove(self.fit_timer)
        self.fit_timer = self.station.GLib.timeout_add(150, self.resized_now)

    def resized_now(self):
        self.fit_timer = None
        self.station.marks.sync()
        if self.fit() and self.station.selected in ("gallery", "hidden"):
            self.station.render()
            self.read(fresh=True)
        return False

    def typed(self, text):
        """A keystroke waits its moment, so a typed word is read once. The text the list was read with
        asks for nothing."""
        if self.timer is not None:
            self.station.GLib.source_remove(self.timer)
            self.timer = None
        if text == self.q:
            return
        self.timer = self.station.GLib.timeout_add(250, self.typed_now, text)

    def typed_now(self, text):
        self.timer = None
        self.ask(q=text)
        return False

    def ask(self, q=None, type=None, sort=None):
        """The query changes: both pages that share it go back to their first, and the list is read
        at once. Another search or category lets the marks go: nobody deletes what is out of sight."""
        before = self.query()
        if q is not None:
            self.q = q
        if type is not None:
            self.type = type
        if sort is not None and sort != self.sort:
            self.sort = sort
            self.save()
        if before != self.query():
            self.page = dict.fromkeys(self.page, 0)
        if (before["q"], before["type"]) != (self.q, self.type):
            for view in self.page:
                self.station.marks.marked[view].clear()
                self.station.marks.changed(view)
        self.station.render()
        self.read(fresh=True)

    def lay_out(self, name):
        """Tile or list: the query, the page and the marks stay — only the way they are drawn."""
        if name == self.layout:
            return
        self.layout = name
        self.save()
        fitted = self.fit()    # a list holds more rows than a grid
        self.station.render()
        if fitted:
            self.read(fresh=True)

    def go(self, page):
        """Another page of the open list; the view goes back to its top, as a new page should."""
        view = self.station.selected if self.station.selected in ("gallery", "hidden") else "gallery"
        page = max(0, int(page))
        if page == self.page.get(view, 0):
            return
        self.page[view] = page
        self.station.render()
        scroll = self.station.pages[view].get_parent()
        if scroll is not None:
            scroll.get_vadjustment().set_value(0)
        self.read(fresh=True)

    def hide(self, art):
        """Out of the list, not off the disk — and the undo is one press away while the toast stays."""
        aid = str(art.get("artifact_id") or "")
        if not aid:
            return
        self.station.admin_call(f"/admin/gallery/{self.station.quote_id(aid)}", "DELETE",
                                done=self.station.tr("File is out of the list"),
                                undo=lambda a=art: self.restore(a))

    def restore(self, art):
        aid = str(art.get("artifact_id") or "")
        if not aid:
            return
        self.station.admin_call(f"/admin/files/{self.station.quote_id(aid)}/restore", "POST",
                                done=self.station.tr("File is back in the list"))

    def delete(self, art, permanent=False):
        """The confirmation of one file; `permanent` — it is asked from the Hidden page."""
        aid = str(art.get("artifact_id") or "")
        if not aid:
            return
        self.station.ask_delete("files" if permanent else "gallery", [aid], name=art.get("name") or aid,
                                sizes={aid: art.get("size") or 0})

    def show_info(self, art, hidden):
        """What is not a picture: its own small window — the name whole, the type, the size, and
        the way to get the file."""
        Adw, Gtk = self.station.Adw, self.station.Gtk
        app = viewer.app_for(art)
        d = Adw.AlertDialog(heading=str(art.get("name") or "?"),
                            body=self.station.tr("{t} · {s}", t=str(art.get("media_type") or "?"),
                                                 s=gallery.human(self.station, art.get("size"))))
        d.add_response("close", self.station.tr("Close"))
        d.add_response("get", self.station.tr("Download"))
        if app is not None:
            d.add_response("open", self.station.tr("Open in {app}", app=app.get_display_name()))
        d.set_default_response("close")
        d.set_close_response("close")
        d.set_response_appearance("get", Adw.ResponseAppearance.SUGGESTED)

        def answer(_d, r):
            self.station.dialog = None
            if r == "get":
                self.station.download(art)
            elif r == "open":
                viewer.launch(self.station, art)

        self.station.dialog = d
        d.connect("response", answer)
        d.present(self.station.win)

    def show(self, kind):
        """The Files page with one category, from its first page and without an old search."""
        self.q, self.type = "", kind
        self.page["gallery"] = 0
        self.station.select("gallery")


# ----- the page -----
def build(station, box, hidden=False):
    """One page of the manager: heading with the count, the toolbar, the files, the pager. The
    selection mode is the station's own, and so are the delete dialogs behind it."""
    Gtk = station.Gtk
    st = gallery.state(station)
    items, total, size, complete = current(station, hidden)
    view = "hidden" if hidden else "gallery"
    per = station.files.per
    page = min(max(0, station.files.page.get(view, 0)), max(0, (total + per - 1) // per - 1))
    station.files.page[view] = page
    shown = page_of(station, hidden, items)
    slot = station.pager_slot.get(view)      # pinned under the scroller, never scrolled away
    while slot is not None and (old := slot.get_first_child()) is not None:
        slot.remove(old)

    pick = Gtk.Button()
    pick.set_tooltip_text(station.tr("Ctrl+click marks one more file, Shift+click everything in between, "
                                     "Ctrl+A the page"))
    pick.connect("clicked", lambda _b: station.marks.switch(view))
    # what follows the selection in place: this button and every tile below, see marks.Marks.refresh()
    station.spots[view] = {}
    tiles = station.marks.tiles[view] = {
        None: lambda: pick.set_label(station.tr("Done" if station.marks.on[view] else "Select"))}
    tiles[None]()
    sub = station.tr("{files} \u00b7 {size}", files=f"{total} {station.files_word(total)}",
                     size=gallery.human(station, size)) if complete and total else ""
    frame.start(station, box, "Hidden" if hidden else "Files",
                *([pick] if station.data.get("up") and (total or not complete or station.marks.on[view]) else []), sub=sub)
    if not frame.ready(station, box):
        return
    if hidden and total:
        note = station.muted(station.tr("Hidden files stay on the disk; they are only out of the list."))
        box.append(note)
    box.append(toolbar(station, box))
    if not complete:
        box.append(station.muted(station.tr(why(station))))
        return
    if not total:
        empty(station, box)
        return
    if not shown:                            # the page was turned, its files are on the way
        box.append(station.muted(station.tr("Loading\u2026")))
    elif station.files.layout == "list":
        rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, valign=Gtk.Align.START)
        room = box.get_allocated_width() or 900
        cols = {k: Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)
                for k in ("check", "name", "kind", "day", "size", "menu")}
        rows.append(heads(station, room, cols))
        for a in shown:
            rows.append(row(station, a, room, cols))
        box.append(rows)
    else:
        grid = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=GAP,
                       halign=Gtk.Align.FILL, hexpand=True, valign=Gtk.Align.START)
        grid.set_layout_manager(gallery.tile_manager()())
        box.append(grid)
        for a in shown:
            card(station, st, grid, a, hidden)
    pager(station, slot if slot is not None else box, page, total)


def toolbar(station, box):
    """Search, category, sort and the layout switch — one wrapping row that never widens the page."""
    Gtk, Adw = station.Gtk, station.Adw
    bar = Adw.WrapBox(child_spacing=8, line_spacing=8)
    entry = station.search.get(station.selected)   # the same field through every redraw: a key
    if entry is None:                               # pressed while the list is read is not lost
        entry = station.search[station.selected] = Gtk.SearchEntry(hexpand=True)
        entry.set_width_chars(12)
        entry.connect("changed", lambda e: station.files.typed(e.get_text()))
    elif entry.get_parent() is not None:
        entry.get_parent().remove(entry)
    entry.set_placeholder_text(station.tr("Search by name"))
    if station.files.timer is None and entry.get_text() != station.files.q:
        entry.set_text(station.files.q)         # changed from elsewhere: cleared, or another page
    bar.append(entry)

    kinds = Gtk.DropDown.new_from_strings([station.tr(text) for _, text in KINDS])
    kinds.set_tooltip_text(station.tr("Filter by type"))
    kinds.set_selected(next((i for i, (key, _) in enumerate(KINDS)
                             if key == station.files.type), 0))
    kinds.connect("notify::selected", lambda _d, _p: station.files.ask(type=KINDS[kinds.get_selected()][0]))
    bar.append(kinds)

    sorts = Gtk.DropDown.new_from_strings([station.tr(text) for _, text in SORTS])
    sorts.set_tooltip_text(station.tr("Sort"))
    sorts.set_selected(next((i for i, (key, _) in enumerate(SORTS)
                             if key == station.files.sort), 0))
    sorts.connect("notify::selected", lambda _d, _p: station.files.ask(sort=SORTS[sorts.get_selected()][0]))
    bar.append(sorts)

    seg = Adw.ToggleGroup()
    for name, icon, tip in (("grid", "view-grid-symbolic", "Grid"), ("list", "view-list-symbolic", "List")):
        seg.add(Adw.Toggle(name=name, icon_name=icon, tooltip=station.tr(tip)))
    seg.set_active_name(station.files.layout)
    seg.connect("notify::active-name", lambda g, _p: station.files.lay_out(g.get_active_name()))
    bar.append(seg)
    return bar


def empty(station, box):
    """The one empty state: what is missing, and the way out of it when a search brought nothing."""
    Gtk = station.Gtk
    if station.files.q or station.files.type not in (None, "all"):
        again = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, halign=Gtk.Align.CENTER,
                        margin_top=24)
        again.append(station.muted(station.tr("Nothing found.")))
        clear = station.button("Clear the search" if station.files.type in (None, "all") else "Clear the search and the filter",
                               lambda: station.files.ask(q="", type="all"), "pill")
        clear.set_halign(Gtk.Align.CENTER)
        again.append(clear)
        box.append(again)
    elif station.selected == "hidden":
        frame.empty(station, box, "view-conceal-symbolic", "No hidden files",
                    "Hide takes a file out of the list and keeps it on the disk.")
    else:
        frame.empty(station, box, "folder-symbolic", "No files yet", "What the tools make will appear here.")


def pager(station, box, page, total):
    """‹ 1 2 3 … 12 › with the range beside it; one page needs no pager at all."""
    Gtk = station.Gtk
    per = station.files.per
    pages = (total + per - 1) // per
    if pages <= 1:
        return
    row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=4, halign=Gtk.Align.CENTER,
                  margin_top=10)
    rng = station.muted(station.tr("{first}\u2013{last} of {total}",
                                   first=page * per + 1,
                                   last=min(total, (page + 1) * per), total=total))
    rng.set_wrap(False)
    row.append(rng)

    def arrow(icon, target, enabled, tip):
        b = Gtk.Button(icon_name=icon, tooltip_text=station.tr(tip))
        b.add_css_class("flat")
        b.set_valign(Gtk.Align.CENTER)
        b.set_sensitive(enabled)
        b.connect("clicked", lambda _b: station.files.go(target))
        return b

    row.append(arrow("go-previous-symbolic", page - 1, page > 0, "Previous page"))
    for shown in page_window(page, pages):
        if shown is None:
            dots = Gtk.Label(label="\u2026")
            row.append(dots)
            continue
        b = Gtk.Button(label=str(shown + 1))
        b.set_tooltip_text(station.tr("Go to page {n}", n=shown + 1))
        if shown == page:
            b.add_css_class("sel")
        b.connect("clicked", lambda _b, n=shown: station.files.go(n))
        row.append(b)
    row.append(arrow("go-next-symbolic", page + 1, page < pages - 1, "Next page"))
    box.append(row)


def page_window(page, pages, span=5):
    """The page numbers around the current one, with None for a gap: 1 2 3 4 … 12 near the start,
    1 … 8 9 10 11 12 near the end, and the current one always in the middle of the window."""
    if pages <= span + 2:
        return list(range(pages))
    if page < span:
        lo, hi = 1, min(pages - 2, span)
    elif page > pages - 1 - span:
        hi, lo = pages - 2, max(1, pages - 1 - span)
    else:
        lo = max(1, page - span // 2)
        hi = min(pages - 2, lo + span - 1)
    out = [0]
    if lo > 1:
        out.append(None)
    out.extend(range(lo, hi + 1))
    if hi < pages - 1:
        out.append(None)
    out.append(pages - 1)
    return out


# ----- one file -----
def card(station, st, grid, a, hidden, preview_h=PREVIEW):
    """One tile: the picture area, the name in one line, the metadata in one, and over it the check
    and the menu of controls()."""
    Gtk = station.Gtk
    view = "hidden" if hidden else "gallery"
    card_box = Gtk.Button(hexpand=True)
    card_box.add_css_class("station-card")
    card_box.set_tooltip_text(str(a.get("name") or "") + "\n" + facts(station, a))
    inside = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    card_box.set_child(inside)

    holder = Gtk.Overlay()
    hole = Gtk.Box()
    hole.set_size_request(-1, preview_h)   # the floor; a taller row is absorbed by vexpand
    hole.set_hexpand(True)
    holder.set_child(hole)
    holder.set_vexpand(True)
    picture(station, a, holder, st)
    inside.append(holder)

    name = Gtk.Label(label=str(a.get("name") or "?"), wrap=False, xalign=0, hexpand=True)
    name.set_ellipsize(ELLIPSIZE_MIDDLE)     # the end tells versions of one name apart
    inside.append(name)
    what = station.tr("{t} · {s}", t=ext_of(a), s=gallery.human(station, a.get("size")))
    day = date_of(a.get("created_at"))
    if day:
        what += " · " + day
    sub = station.muted(what)
    sub.set_wrap(False)
    sub.set_ellipsize(ELLIPSIZE_END)
    sub.set_xalign(0)
    sub.set_hexpand(True)
    inside.append(sub)

    tile = Gtk.Overlay(child=card_box)
    check, menu = controls(station, view, a, tile, card_box)
    check.set_halign(Gtk.Align.START)
    menu.set_halign(Gtk.Align.END)
    for w in (check, menu):
        w.set_valign(Gtk.Align.START)
        tile.add_overlay(w)
    grid.append(tile)


def controls(station, view, a, tile, body):
    """The check and the menu of one file, the same on a tile and on a row. The check shows under the
    pointer and in the selection mode; the menu is there outside it, a right click opens it too. All
    of it follows the selection in place, so no mark ever tears the page down."""
    Gtk, aid = station.Gtk, str(a["artifact_id"])
    station.names[aid] = a.get("name")
    tile.add_css_class("station-file")
    check = Gtk.CheckButton(tooltip_text=station.tr("Select"))
    check.add_css_class("station-check")
    menu = Gtk.MenuButton(icon_name="view-more-symbolic", tooltip_text=station.tr("More actions"))
    menu.add_css_class("flat")
    menu.add_css_class("station-more")
    menu.set_create_popup_func(lambda b: menu_popover(station, b, a, view == "hidden"))

    def sync():
        on = aid in station.marks.marked[view]
        if check.get_active() != on:
            check.set_active(on)
        (body.add_css_class if on else body.remove_css_class)("picked")
        menu.set_sensitive(not station.marks.on[view])      # it keeps its room: a row never moves
        menu.set_opacity(0 if station.marks.on[view] else 1)

    def pressed(on):
        """A click that selects: the whole span with Shift, this one file otherwise."""
        if held(station, "SHIFT_MASK"):
            station.marks.span(view, a)
        else:
            station.marks.toggle(view, a, on)
        sync()

    def clicked(_b):
        if station.marks.on[view] or held(station, "SHIFT_MASK") or held(station, "CONTROL_MASK"):
            pressed(aid not in station.marks.marked[view])
        else:
            open_file(station, a, view == "hidden")

    check.connect("toggled", lambda b: b.get_active() != (aid in station.marks.marked[view])
                  and pressed(b.get_active()))
    body.connect("clicked", clicked)
    right = Gtk.GestureClick(button=3)
    right.connect("pressed", lambda *_: None if station.marks.on[view] else menu.popup())
    tile.add_controller(right)
    station.marks.tiles[view][aid] = sync
    station.spots[view][aid] = tile
    sync()
    return check, menu


def rubber_band(station, view, scroll):
    """The frame drawn with the mouse over the files or the tasks of one page: what it touches is marked and
    nothing else, as in a file manager. With Shift it adds to the marks, with Ctrl it turns them round;
    what it leaves then gets back the mark it had. It may start on a file too — the gaps
    are narrow and a file is dragged nowhere — and then it is no click. All positions are the scroller's
    own, the start moves with the page when the edge scrolls it. A plain click between the files lets
    the marks go."""
    Gtk, now, adj = station.Gtk, {}, scroll.get_vadjustment()
    drag = Gtk.GestureDrag(button=1, propagation_phase=Gtk.PropagationPhase.CAPTURE)

    def bounds():
        for aid, tile in station.spots[view].items():
            ok, r = tile.compute_bounds(scroll)
            if ok and r.get_width():
                yield aid, r.get_x(), r.get_y(), r.get_x() + r.get_width(), r.get_y() + r.get_height()

    def start():
        """Where the list begins: under the toolbar of the page. A task that goes on has no mark, but it is of the list."""
        tops = [top for _a, _l, top, _r, _b in bounds()]
        cards = station.tasks.list if view == "tasks" else None
        if cards is not None and cards.get_mapped():
            ok, r = cards.compute_bounds(scroll)
            tops += [r.get_y()] if ok else []
        return min(tops, default=float("inf")) - GAP

    def empty(w):
        """Nothing to press there: no file, no card and no button."""
        while w is not None and w is not scroll:
            if isinstance(w, (Gtk.Button, Gtk.CheckButton, Gtk.MenuButton)) or w.has_css_class("station-file") \
                    or w.has_css_class("card"):
                return False
            w = w.get_parent()
        return True

    def begin(_g, x, y):
        now.clear()
        event = drag.get_last_event(None)
        if event is not None and (event.get_surface() != station.win.get_surface()     # a menu over the page
                                  or event.get_device().get_source() == station.Gdk.InputSource.TOUCHSCREEN):
            return
        under = scroll.pick(x, y, Gtk.PickFlags.DEFAULT)
        if isinstance(under, Gtk.Scrollbar) or under is not None and under.get_ancestor(Gtk.Scrollbar):
            return
        if isinstance(under, Gtk.Label) and under.get_selectable():     # its words are taken with the mouse
            return
        if y >= start():
            now.update(x=x, y=y, to=(x, y), at=adj.get_value(), on=False,
                       base=set(station.marks.marked[view]), hit=set(), free=empty(under),
                       flip=held(station, "CONTROL_MASK"), more=held(station, "SHIFT_MASK"))

    def update(_g, dx, dy):
        if not now:
            return
        if not now["on"]:
            if max(abs(dx), abs(dy)) < DRAG:
                return
            now["on"] = True
            drag.set_state(Gtk.EventSequenceState.CLAIMED)      # the button under it gets no click
            station.win.set_focus(None)                         # Escape and Delete mean the marks now
            station.band_off = drop
            station.GLib.timeout_add(30, tick)
        now["to"] = now["x"] + dx, now["y"] + dy
        stretch()

    def stretch():
        left, right = sorted((now["x"], now["to"][0]))
        top, bottom = sorted((now["y"] - adj.get_value() + now["at"], now["to"][1]))
        now["hit"] = hit = {aid for aid, x0, y0, x1, y1 in bounds()
                            if x0 < right and left < x1 and y0 < bottom and top < y1}
        put(now["base"] ^ hit if now["flip"] else now["base"] | hit if now["more"] else hit)
        left, top = max(0, left), max(0, top)
        band = station.band
        band.set_margin_start(int(left))
        band.set_margin_top(int(top))
        band.set_size_request(max(1, int(min(right, scroll.get_width()) - left)),
                              max(1, int(min(bottom, scroll.get_height()) - top)))
        band.set_visible(True)

    def put(marks):
        if marks != station.marks.marked[view]:
            station.marks.sizes.update((str(i), size) for i, size in station.marks.pickable(view))
            station.marks.marked[view].clear()
            station.marks.marked[view].update(marks)
            station.marks.changed(view)

    def tick():
        """The page scrolls while the pointer rests at its edge, faster the further out it is."""
        if not now.get("on"):
            return False
        y, high = now["to"][1], scroll.get_height()
        step = min(0, y - EDGE) + max(0, y - high + EDGE)
        adj.set_value(adj.get_value() + max(-EDGE, min(EDGE, step)) / 2)
        stretch()
        return True

    def end(*_):
        if now.get("on"):
            station.band.set_visible(False)
            station.band_off = None
            if not station.marks.marked[view]:
                station.marks.changed(view)               # the mode waited for the end of the frame
            new = [str(i) for i, _ in station.marks.pickable(view) if str(i) in station.marks.marked[view] & now["hit"]]
            if new:
                station.marks.anchor[view] = new[-1]      # a Shift+click goes on from here
        now.clear()

    def release(*_):
        if now and not now["on"] and now["free"] and not now["flip"] and not now["more"]:
            put(set())
        end()

    def drop(*_):
        """Escape, or the system took the pointer away: the marks are what they were."""
        if now.get("on"):
            put(now["base"])
        end()

    drag.connect("drag-begin", begin)
    drag.connect("drag-update", update)
    drag.connect("drag-end", release)
    drag.connect("cancel", drop)
    scroll.add_controller(drag)


def held(station, name):
    """Whether a modifier is down now: a button's own signal does not say."""
    seat = station.Gdk.Display.get_default().get_default_seat()
    keys = seat.get_keyboard() if seat is not None else None
    return keys is not None and bool(keys.get_modifier_state() & getattr(station.Gdk.ModifierType, name))


def picture(station, a, holder, st):
    """The preview area: the icon of the type, and over it what the file itself shows — a picture,
    a frame of a video under a play sign, the first lines of a text."""
    Gtk = station.Gtk
    form = gallery.tile_form(station, a)

    def middle(icon, *classes):
        img = Gtk.Image(icon_name=icon, pixel_size=ICON, halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER)
        for c in classes:
            img.add_css_class(c)
        holder.add_overlay(img)
        return img

    icon = middle(gallery.file_icon(a.get("media_type")))

    def draw(got):
        if not got:
            return                  # a video without a frame, an empty text: the icon stays
        icon.set_visible(False)
        if isinstance(got, str):
            lines = [line[:80] for line in got.expandtabs(4).splitlines()[:gallery.TEXT_LINES]]
            page = Gtk.Label(label="\n".join(lines), xalign=0, yalign=0, wrap=False)
            page.set_ellipsize(ELLIPSIZE_END)
            page.add_css_class("station-page")
            holder.add_overlay(page)
            holder.set_clip_overlay(page, True)
            return
        pic = Gtk.Picture(can_shrink=True, hexpand=True, vexpand=True)
        pic.set_content_fit(Gtk.ContentFit.CONTAIN)
        pic.set_paintable(gallery.texture(got))
        holder.add_overlay(pic)
        if form == "video":
            middle("media-playback-start-symbolic", "station-play").set_pixel_size(20)

    if form not in ("image", "video", "text"):
        return
    cached = st["cache"].get(a["artifact_id"])
    if cached is not None:
        draw(cached)
    else:
        gallery.fill(station, st, a, draw)


def heads(station, room, cols):
    """The titles over the list. A press sorts by the column, another one turns the order round where
    the station can; the arrow is on the column the list is sorted by."""
    Gtk, now = station.Gtk, station.files.sort
    line = Gtk.Box(spacing=2)
    line.add_css_class("station-heads")
    ends = [Gtk.Box(), Gtk.Box()]
    cols["check"].add_widget(ends[0])
    cols["menu"].add_widget(ends[1])
    inside = Gtk.Box(spacing=10, hexpand=True, margin_start=12, margin_end=12)   # as inside a row
    inside.append(Gtk.Box(width_request=THUMB))
    for key, text, sorts, least in (("name", "Name", ("name",), 0), ("kind", "Type", (), 700),
                                    ("day", "Date", ("new", "old"), 860), ("size", "Size", ("size_desc", "size_asc"), 0)):
        if room < least:
            continue
        title = Gtk.Box(spacing=2, halign=Gtk.Align.START if key == "name" else Gtk.Align.END)
        label = Gtk.Label(label=station.tr(text), xalign=1, hexpand=not sorts)
        label.add_css_class("station-muted")
        title.append(label)
        if now in sorts:
            title.append(Gtk.Image(icon_name="pan-up-symbolic" if now in ("name", "old", "size_asc")
                                   else "pan-down-symbolic"))
        if sorts:
            cell = Gtk.Button(child=title, tooltip_text=station.tr("Sort"))
            cell.add_css_class("flat")
            then = sorts[(sorts.index(now) + 1) % len(sorts)] if now in sorts else sorts[0]
            cell.connect("clicked", lambda _b, then=then: station.files.ask(sort=then))
        else:
            cell = title
        cell.set_hexpand(key == "name")
        cols[key].add_widget(cell)
        inside.append(cell)
    for w in (ends[0], inside, ends[1]):
        line.append(w)
    return line


def row(station, a, room, cols):
    """One line of the list: a small preview or the icon, name, and as much of type, date and size as the width allows —
    the name, the size and the menu stay at any width. The menu sits beside the line, not inside
    it: a button never holds another button."""
    Gtk = station.Gtk
    view = "hidden" if station.selected == "hidden" else "gallery"
    line = Gtk.Button(hexpand=True)
    inside = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10)
    line.set_child(inside)
    line.add_css_class("station-row")
    icon = Gtk.Image()
    icon.set_pixel_size(24)
    icon.set_size_request(THUMB, THUMB)
    icon.set_from_icon_name(gallery.file_icon(a.get("media_type")))
    inside.append(icon)

    def draw(got):
        if not got or isinstance(got, str):
            return                  # nothing to draw this small: the icon stays
        icon.set_from_paintable(gallery.texture(got))
        icon.set_pixel_size(THUMB)      # a square of it, whatever the shape: the names stay in line

    if gallery.tile_form(station, a) in ("image", "video"):
        st = gallery.state(station)
        cached = st["cache"].get(a["artifact_id"])
        draw(cached) if cached is not None else gallery.fill(station, st, a, draw)
    name = Gtk.Label(label=str(a.get("name") or "?"), wrap=False, xalign=0, hexpand=True)
    name.set_ellipsize(ELLIPSIZE_MIDDLE)
    line.set_tooltip_text(str(a.get("name") or "") + "\n" + facts(station, a))
    cols["name"].add_widget(name)
    inside.append(name)
    if room >= 700:
        kind = Gtk.Label(label=ext_of(a), wrap=False)
        kind.add_css_class("station-muted")
        kind.set_size_request(56, -1)
        kind.set_xalign(1)
        cols["kind"].add_widget(kind)
        inside.append(kind)
    if room >= 860:
        day = Gtk.Label(label=date_of(a.get("created_at")), wrap=False)
        day.add_css_class("station-muted")
        day.set_size_request(96, -1)
        day.set_xalign(1)
        cols["day"].add_widget(day)
        inside.append(day)
    size = Gtk.Label(label=gallery.human(station, a.get("size")), wrap=False)
    size.add_css_class("station-muted")
    size.set_size_request(80, -1)
    size.set_xalign(1)
    cols["size"].add_widget(size)
    inside.append(size)
    whole = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=2,
                    hexpand=True)
    check, menu = controls(station, view, a, whole, line)
    cols["check"].add_widget(check)
    cols["menu"].add_widget(menu)
    for w in (check, line, menu):
        w.set_valign(Gtk.Align.CENTER)
        whole.append(w)
    return whole


def popup_menu(station, button, title, sub, groups):
    """The menu of one thing: what it is, then its actions in groups of (icon, text, callback, hint),
    a line between the groups. The last group is red: it is the one that removes."""
    Gtk = station.Gtk
    pop = Gtk.Popover(has_arrow=False, halign=Gtk.Align.END)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    box.add_css_class("station-menu")
    pop.set_child(box)
    for text, css in ((title, "station-name"), (sub, "station-muted")):
        if text:
            head = Gtk.Label(label=text, xalign=0, wrap=True, lines=2, max_width_chars=34,
                             wrap_mode=station.Pango.WrapMode.WORD_CHAR,
                             ellipsize=station.Pango.EllipsizeMode.MIDDLE if css == "station-name"
                             else station.Pango.EllipsizeMode.END)
            head.add_css_class(css)
            head.add_css_class("station-menu-head")
            box.append(head)
    for group in groups:
        if not group:
            continue
        box.append(Gtk.Separator())
        for icon, text, cb, hint in group:
            b = Gtk.Button()
            b.add_css_class("flat")
            if group is groups[-1]:
                b.add_css_class("station-remove")
            line = Gtk.Box(spacing=10)
            line.append(Gtk.Image(icon_name=icon))
            line.append(Gtk.Label(label=text, xalign=0, hexpand=True))
            if hint:
                key = Gtk.Label(label=hint)
                key.add_css_class("station-muted")
                line.append(key)
            b.set_child(line)
            b.update_property([Gtk.AccessibleProperty.LABEL], [text])
            b.connect("clicked", lambda _b, cb=cb: (pop.popdown(), cb()))
            box.append(b)

    def arrows(_c, key, *_):
        step = {station.Gdk.KEY_Down: Gtk.DirectionType.TAB_FORWARD,
                station.Gdk.KEY_Up: Gtk.DirectionType.TAB_BACKWARD}.get(key)
        if step is None:
            return False
        pop.child_focus(step)
        return True

    keys = Gtk.EventControllerKey(propagation_phase=Gtk.PropagationPhase.CAPTURE)
    keys.connect("key-pressed", arrows)
    pop.add_controller(keys)
    button.set_popover(pop)
    return pop


def menu_popover(station, button, a, hidden):
    """The menu of one file, only what means something for it; its head says which one this is."""
    tr, aid, view = station.tr, str(a["artifact_id"]), "hidden" if hidden else "gallery"
    app = viewer.app_for(a)
    look = [("view-reveal-symbolic", tr("View"), lambda: open_file(station, a, hidden), "")]
    if app is not None:
        look.append(("adw-external-link-symbolic", tr("Open in {app}", app=app.get_display_name()),
                     lambda: viewer.launch(station, a), ""))
    look.append(("folder-download-symbolic", tr("Download"), lambda: station.download(a), ""))
    more = []
    if gallery.form_of(a) == "image":
        more.append(("edit-copy-symbolic", tr("Copy the image"), lambda: viewer.to_clipboard(station, a), ""))
    more.append(("selection-mode-symbolic", tr("Select"),
                 lambda: station.marks.toggle(view, a, True), tr("Ctrl+click")))
    if a.get("run_id"):
        more.append(("go-jump-symbolic", tr("Show the task"), lambda: station.tasks.show(a["run_id"]), ""))
    if hidden:
        more.append(("edit-undo-symbolic", tr("Restore"), lambda: station.files.restore(a), ""))
        gone = [("user-trash-symbolic", tr("Delete forever\u2026"),
                 lambda: station.files.delete(a, permanent=True), "")]
    else:
        more.append(("view-conceal-symbolic", tr("Hide"), lambda: station.files.hide(a), ""))
        gone = [("user-trash-symbolic", tr("Delete\u2026"), lambda: station.files.delete(a), "")]
    popup_menu(station, button, str(a.get("name") or aid),
               facts(station, a), [look, more, gone])


def open_file(station, a, hidden):
    """What can be shown here opens in the viewer; anything else as its information, with the way
    to get it."""
    if gallery.form_of(a) is not None:
        viewer.show(station, a)
    else:
        station.files.show_info(a, hidden)
