#!/usr/bin/python3
"""What is marked on Files, Hidden and Tasks, and the bar that acts on it: one selection for the pages
that delete, hide or restore. It is `station.marks`; the frame drawn with the mouse is files.rubber_band()."""
import json
import threading
import urllib.parse

import files
import gallery
import tasks

VIEWS = ("gallery", "hidden", "tasks")   # the pages that can be marked for a batch action
PAGE_ROWS = 200     # files one read answers — the most the server takes


class Marks:
    def __init__(self, station):
        self.station = station
        self.marked = {v: set() for v in VIEWS}     # ids asked to be deleted, minus what went
        self.on = {v: False for v in VIEWS}         # which pages are in the selection mode
        self.auto = set()       # the pages whose mode a mark opened: it goes with the last one
        self.anchor = {}        # the file a Shift+click counts from, by page
        self.tiles = {"tasks": {}}      # page -> id -> what puts the marks of that tile on screen
        self.sizes = {}         # id -> size of what a page marked, for the bar's total

    def asked(self, view):
        """The selection mode was opened by its button, not by a mark: it stays without marks."""
        return self.on[view] and view not in self.auto

    def delete(self, view):
        """What is marked goes through the one deletion dialog of the station, as a single batch."""
        ids = sorted(self.marked.get(view) or ())
        if not ids:
            return
        sizes = self.sizes
        if view == "tasks":     # the files of the marked tasks and of no other
            sizes = {str(a.get("artifact_id")): a.get("size") or 0
                     for r in tasks.every(self.station) if str(r.get("run_id")) in ids
                     for a in r.get("artifacts") or []}
        self.station.ask_delete("files" if view == "hidden" else view, ids, sizes=sizes)

    def build_bar(self):
        """The bar in the corner of the page while something is selected: how much,
        everything that matches at once, the batch action, and the way out."""
        Gtk, Adw = self.station.Gtk, self.station.Adw
        bar = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10, halign=Gtk.Align.END,
                      valign=Gtk.Align.END, margin_end=26)
        bar.add_css_class("station-float")
        self.texts, self.counts = {}, ["", ""]
        self.count = Gtk.Label(xalign=0, ellipsize=self.station.Pango.EllipsizeMode.END)
        self.count.add_css_class("station-name")
        bar.append(self.count)
        every = self.station.button("Select all", self.all_or_none, "flat")
        self.all = every
        bar.append(every)
        self.get = self.station.button("Download", self.station.files_download_selected)
        bar.append(self.get)
        self.hide = self.station.button("Hide", self.hide_marked)
        bar.append(self.hide)
        act = self.station.button("Delete", self.act, "destructive-action")
        self.act_button = act
        bar.append(act)
        close = Gtk.Button(icon_name="window-close-symbolic", tooltip_text=self.station.tr("Clear"))
        close.add_css_class("flat")
        close.connect("clicked", lambda _b: self.unpick())
        bar.append(close)
        return bar

    def sync(self):
        """The bar follows the selection of the open page in place: its count, its total
        and what the batch button does — and it is hidden entirely outside the selection mode."""
        if not hasattr(self, "bar"):
            return
        self.sync_keys()
        view = self.station.selected
        on = view in VIEWS and self.on.get(view, False) and bool(self.station.data.get("up"))
        self.bar.set_visible(on)
        if not on:
            self.place()
            return
        ids = sorted(self.marked.get(view) or ())
        total = sum(self.sizes.get(i, 0) for i in ids)
        self.counts = [self.station.tr("Tasks selected: {n}", n=len(ids)) if view == "tasks" else
                             self.station.tr("{n} {word} selected", n=len(ids), word=self.station.files_word(len(ids)))] * 2   # in full, compact
        if view != "tasks" and total:
            self.counts[0] += " · " + gallery.human(self.station, total)
        page, total = self.pickable(view), self.total(view)
        whole = all(str(i) in self.marked[view] for i, _ in page)     # the page is taken: now the rest
        self.texts = {self.get: self.station.tr("Download"), self.hide: self.station.tr("Hide"), self.all:
                            self.station.tr("Clear") if ids and len(ids) >= total else
                            self.station.tr("Select all \u00b7 {n}", n=total) if whole and total > len(page)
                            else self.station.tr("Select page" if total > len(page) else "Select all")}
        self.all.set_sensitive(bool(total))
        self.get.set_visible(view != "tasks")
        self.get.set_sensitive(bool(ids))
        self.hide.set_visible(view == "gallery")      # a task has no list to leave
        self.hide.set_sensitive(bool(ids))
        self.act_button.set_label(self.station.tr("Restore" if view == "hidden" else "Delete"))
        self.act_button.remove_css_class("destructive-action" if view == "hidden" else "suggested-action")
        self.act_button.add_css_class("suggested-action" if view == "hidden" else "destructive-action")
        self.act_button.set_sensitive(bool(ids))
        self.place()

    def place(self):
        """The bar stands beside the pager when the room at its right is wide enough, and above it
        otherwise; there the page gets as much to scroll as the bar covers."""
        view, H, V = self.station.selected, self.station.Gtk.Orientation.HORIZONTAL, self.station.Gtk.Orientation.VERTICAL
        on = self.bar.get_visible()
        slot = self.station.pager_slot.get(view)
        pager = slot.get_first_child() if slot is not None else None
        wide, high = (pager.measure(H, -1)[1], slot.measure(V, -1)[1]) if pager is not None else (0, 0)
        room = (self.station.stack.get_width() - wide) / 2 if pager is not None else 0
        for compact in (False, True):       # icons for words, when that is what puts it beside
            self.compact(compact)
            beside = room >= self.bar.measure(H, -1)[1] + 12   # its margin is in
            if beside:
                break
        else:                               # above the pager: words again, if the page holds them
            self.compact(False)
            if 0 < self.station.stack.get_width() < self.bar.measure(H, -1)[1] + 12:
                self.compact(True)
        self.bar.set_margin_bottom(0)      # measured without the margin it had
        tall = self.bar.measure(V, -1)[1]
        self.bar.set_margin_bottom(max(0, high - tall) if beside else high + 10)
        for name, page in self.station.pages.items():
            page.set_margin_bottom(64 if on and not beside and name == view else 0)

    def compact(self, on):
        """The mild buttons of the bar as icons, their words in the tooltip, or as words; the
        size of what is marked goes to the tooltip with them."""
        self.count.set_text(self.counts[on])
        self.count.set_tooltip_text(self.counts[0] if on else None)
        for b, icon in ((self.all, "edit-select-all-symbolic"),
                        (self.get, "folder-download-symbolic"), (self.hide, "view-conceal-symbolic")):
            text = self.texts.get(b, "")
            if on:
                b.set_icon_name(icon)
            else:
                b.set_label(text)
            b.set_tooltip_text(text if on else None)

    def switch(self, view):
        """In or out of the selection mode: the checks appear, the individual buttons go, and the
        bar rises. The marks of the page are kept while it stays open."""
        if view not in VIEWS:
            return
        self.on[view] = not self.on[view]
        self.auto.discard(view)
        if not self.on[view]:
            self.marked[view].clear()
        self.station.render()
        self.changed(view)

    def changed(self, view):
        """The marks of a page are other ones: a first mark opens the selection mode, the last one
        closes the mode it opened (a frame being drawn may pass over none: it closes at its end),
        and the tiles, the keys and the bar follow in place."""
        if self.marked[view] and not self.on[view]:
            self.on[view] = True
            self.auto.add(view)
        elif not self.marked[view] and view in self.auto and self.station.band_off is None:
            self.on[view] = False
            self.auto.discard(view)
        self.refresh(view)
        self.sync()

    def refresh(self, view):
        page = self.station.pages.get(view)
        if page is not None:
            (page.add_css_class if self.on[view] else page.remove_css_class)("picking")
        for sync in list(self.tiles.get(view, {}).values()):
            sync()

    def span(self, view, art):
        """Shift+click: everything between the last file clicked and this one becomes what this one
        does — a click on a marked file lets the span go, and the next span starts here."""
        aid, page = str(art["artifact_id"]), self.pickable(view)
        order = [str(i) for i, _ in page]
        if self.anchor.get(view) not in order or aid not in order:
            self.toggle(view, art, aid not in self.marked[view])
            return
        a, b = sorted((order.index(self.anchor[view]), order.index(aid)))
        self.anchor[view] = aid
        if aid in self.marked[view]:
            self.marked[view].difference_update(order[a:b + 1])
            self.changed(view)
        else:
            self.add(view, page[a:b + 1])

    def add(self, view, found):
        for i, size in found:
            self.marked[view].add(str(i))
            self.sizes[str(i)] = size
        self.changed(view)

    def total(self, view):
        """How many the open list holds on all its pages, under the filters it has now."""
        if view == "tasks":
            return len(self.pickable(view))
        return files.current(self.station, view == "hidden")[1]

    def add_everything(self, view):
        """Every page of the open list, read in the background with the query on screen; an answer
        that comes after the query changed is dropped."""
        query = self.station.files.query()

        def work():
            found, failed = [], False
            try:
                while True:
                    params = urllib.parse.urlencode({**query, "limit": PAGE_ROWS, "offset": len(found),
                                                     "hidden": "true" if view == "hidden" else "false"})
                    with self.station.h["verso_open"](f"/admin/files?{params}", admin=True, timeout=10) as r:
                        got = json.load(r)["files"]
                    found += [(a["artifact_id"], a.get("size") or 0) for a in got]
                    self.station.names.update((str(a["artifact_id"]), a.get("name")) for a in got)
                    if len(got) < PAGE_ROWS:
                        break
            except Exception:
                failed = True

            def done():
                if failed:
                    self.station.toast("Verso Station is not answering")
                elif self.on[view] and query == self.station.files.query():
                    self.add(view, found)
                return False
            self.station.GLib.idle_add(done)
        threading.Thread(target=work, daemon=True).start()

    def unpick(self):
        """Escape: the frame being drawn, or else the selection mode of the open page."""
        if self.station.band_off is not None:
            self.station.band_off()
            return
        if self.station.selected in VIEWS and self.on.get(self.station.selected):
            self.switch(self.station.selected)

    def all_or_none(self):
        """The button of the bar: more and more of the list, and once all of it is marked, none."""
        view = self.station.selected
        if self.marked[view] and len(self.marked[view]) >= self.total(view):
            self.marked[view].clear()
            self.changed(view)
        else:
            self.add_all()

    def add_all(self):
        """Ctrl+A: everything the open page shows, and pressed again everything on the pages behind it
        too. It opens the selection mode by itself."""
        view = self.station.selected
        if view not in VIEWS:
            return
        if view == "tasks":
            self.station.tasks.unfold()
        page = self.pickable(view)
        if page and self.total(view) > len(page) and all(str(i) in self.marked[view] for i, _ in page):
            self.add_everything(view)
            return
        self.add(view, page)

    def pickable(self, view):
        """`(id, size)` of what the open page may mark: the files it lists, the tasks over for good."""
        out = []
        if view in ("gallery", "hidden"):
            hidden = view == "hidden"
            items, _total, _size, _ok = files.current(self.station, hidden)
            for a in files.page_of(self.station, hidden, items):
                out.append((a["artifact_id"], a.get("size") or 0))
        elif view == "tasks":
            out = [(rid, 0) for rid in self.station.tasks.picks]
        return out

    def toggle(self, view, art, active):
        """One file marked or let go: its tile draws the frame, the bar counts."""
        aid = str(art.get("artifact_id") or art.get("run_id") or "")
        if not aid:
            return
        if active:
            self.marked[view].add(aid)
            self.sizes[aid] = art.get("size") or 0
        else:
            self.marked[view].discard(aid)
        self.anchor[view] = aid
        self.changed(view)

    def sync_keys(self):
        """The keys of the selection mode are on only in it, and never while a text field, a dialog
        or a menu has the focus: there Escape, Delete and Ctrl+A mean what they mean everywhere."""
        Gtk, focus = self.station.Gtk, self.station.win.get_focus()
        free = focus is None or not (isinstance(focus, Gtk.Editable) or focus.get_ancestor(self.station.Adw.Dialog)
                                     or focus.get_ancestor(Gtk.Popover))
        on = free and self.station.selected in VIEWS and self.on.get(self.station.selected, False)
        for action in self.actions:
            action.set_enabled(on)
        self.actions[0].set_enabled(free and self.station.selected in VIEWS)       # Ctrl+A opens the mode itself

    def hide_marked(self):
        """Out of the list at once: nothing is lost, and the toast takes the whole batch back."""
        if self.station.selected == "gallery":
            self.station.delete_many("gallery", sorted(self.marked["gallery"]), False, undoable=True)

    def act(self):
        """The button of the bar does what it says: Restore on the Hidden page, Delete elsewhere."""
        if self.station.selected == "hidden":
            self.station.restore_many(sorted(self.marked["hidden"]))
        else:
            self.delete_marked()

    def delete_marked(self):
        """The Delete key: the confirmation of the marked ones, and nothing before the answer."""
        view = self.station.selected
        if view in VIEWS and self.on.get(view):
            self.delete(view)
