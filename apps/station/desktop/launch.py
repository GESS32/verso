"""A new task from the window: the form of a tool's input, built from the schema in the catalogue, and the
sending of it. Files go to the station first, one by one, then the task; the page Tasks shows how it goes.
An engine is stopped for the task only when the user says so in the form; without that the task waits in
the queue and asks there, as one started anywhere else."""
import json
import os
import threading
import time
import uuid

import engines
import forms
import gallery
import tasks


GONE = "The station no longer keeps the files of that task: choose them again"


class Kept(str):
    """A file of an earlier task, known by the id of its upload: it is at the station and has no path here."""


def listed_tool(data, tool_id):
    """A turned on tool as the catalogue describes it; one that is not there is empty."""
    return next((t for t in (data.get("tools") or {}).get("tools") or [] if t.get("tool_id") == tool_id), {})


def schema_of(data, tool_id):
    """The input of a turned on tool, or None."""
    found = listed_tool(data, tool_id)
    return found.get("input_schema") if isinstance(found.get("input_schema"), dict) else None


def open_form(station, r):
    schema = schema_of(station.data, r["tool_id"])
    if schema is not None:
        TaskDialog(station, r, schema)


def changeable(data, run):
    """Whether the tool of this task can take it once more with something changed."""
    return isinstance(run.get("input"), dict) and schema_of(data, run.get("tool_id")) is not None \
        and listed_tool(data, run["tool_id"]).get("available") is not False


def open_again(station, run):
    """The form filled with what a task was given; the consent to stop an engine is not carried over."""
    tool = listed_tool(station.data, run["tool_id"])
    TaskDialog(station, {"tool_id": run["tool_id"], "title": str(tool.get("title") or run["tool_id"]),
                         "engine": tool.get("engine")}, tool["input_schema"], run)


def in_the_way(data, engine):
    """(the engine a tool needs, the names of the ones that run instead of it); nothing in the way — ()."""
    need = engines.needed(data, engine)
    if need is None or need.get("state") in engines.ON:
        return need, []
    return need, [engines.name_of(e) for e in (data.get("station") or {}).get("engines") or []
                  if e.get("state") in engines.ON]


def series(fields):
    """File fields told apart only by a number — `image`, `image2`, `image3` — are one field for several
    files; `names` of a file field are the inputs its files go to, in order. A field that is a list by itself, with
    `count`, takes them all under its one name."""
    out = []
    for f in fields:
        last = out[-1] if out else {}
        if f["kind"] == "file" and last.get("kind") == "file" and not f["required"] and "count" not in {**f, **last} \
                and f["field_id"] == f"{last['names'][0]}{len(last['names']) + 1}":
            last["names"].append(f["field_id"])
            continue
        out.append({**f, "names": [f["field_id"]] * f.get("count", (0, 1))[1]} if f["kind"] == "file" else f)
    return out


class Stopped(Exception):
    """The dialog was closed while a file was on its way."""


class Lost(Exception):
    """The files of the earlier task are gone from the station, and they were never here."""


class Refused(Exception):
    """Why the task was not taken, as it is told in the form."""


class Reading:
    """A file as the body of a request: exactly as long as was promised, telling how far it is."""

    def __init__(self, path, halt, tell):
        self.file, self.halt, self.tell = open(path, "rb"), halt, tell
        self.size = self.left = os.fstat(self.file.fileno()).st_size
        self.trouble = None

    def read(self, n=-1):
        if self.halt.is_set():
            raise Stopped
        try:
            chunk = self.file.read(self.left if n < 0 else min(n, self.left))
            if not chunk and self.left:
                raise OSError("the file became shorter")
        except OSError as e:
            self.trouble = e
            raise
        self.left -= len(chunk)
        self.tell(1 - self.left / self.size if self.size else 1)
        return chunk


class TaskDialog(forms.SchemaForm):
    def __init__(self, station, r, schema, run=None):
        """`r`: a tool, or a ready pipeline with its `template_id`. `run`: the task whose input the form starts with."""
        super().__init__(station, r["title"])
        self.tool, self.halt, self.closed = r, threading.Event(), False
        self.uploads, self.key = {}, uuid.uuid4()      # a second try sends no file twice and starts no second task
        self.files = {}                                # the chosen files of each file field
        # what was typed over an old task is not the draft of a new one
        self.what = "template_id" if "template_id" in r else "tool_id"
        self.draft = str(run.get("run_id")) if run is not None else r["tool_id"] if self.what == "tool_id" else \
            ("pipeline", r["template_id"])
        given, there = (run or {}).get("input") or {}, run is not None and tasks.repeatable(run)
        draft = station.task_drafts.get(self.draft)
        fields, lost = series(self.describe(schema, given if draft is None else draft)), False
        for f in fields:
            if f["kind"] == "file":
                if draft is None:
                    old = [given.get(n) for n in dict.fromkeys(f["names"])]
                    old = [x for v in old for x in (v if isinstance(v, list) else [v])]
                    old = [x["upload_id"] for x in old if isinstance(x, dict) and x.get("upload_id")]
                    kept, lost = [Kept(x) for x in old if there], lost or bool(old) and not there
                else:
                    was = draft.get(f["field_id"]) or []
                    kept = [p for p in was if (there if isinstance(p, Kept) else os.path.isfile(p))]
                    lost = lost or any(isinstance(p, Kept) for p in was) and not there
                self.files[f["field_id"]] = kept[:len(f["names"])]
            elif f["kind"] == "text" and "default" not in self.props[f["field_id"]]:
                f["kind"] = "long"      # a prompt, a question, lyrics: the user's own words may take many lines
        wanted = r["engines"] if "engines" in r else [r["engine"]]
        way = [in_the_way(station.data, e) for e in wanted]
        need, others = next((w for w in way if w[1]), (None, []))
        self.fill(r["title"], fields, "Start")
        self.switch = None
        # two kinds may be one engine of this station
        needs = list(dict.fromkeys(engines.name_of(n) if n else str(e) for e, (n, _others) in zip(wanted, way)))
        if len(needs) > 1:
            # the station holds one of them at a time: even with nothing running now, a step stops the one before
            self.switch = station.Adw.SwitchRow(
                use_markup=False, title=station.tr("Switch engines for this pipeline"),
                subtitle=station.tr("Its steps need {engines} in turn. Whatever works on an engine that is stopped is "
                                    "cut off. Without your permission such a step waits in the queue.",
                                    engines=", ".join(needs)))
        elif others:
            names = ", ".join(others)
            self.switch = station.Adw.SwitchRow(
                use_markup=False, title=station.tr("Stop {names} for this task", names=names),
                subtitle=station.tr("The task needs {engine}. Work in progress on {names} is cut off. Without your "
                                    "permission the task waits in the queue.", engine=engines.name_of(need), names=names))
        if self.switch is not None:
            group = station.Adw.PreferencesGroup()
            group.add(self.switch)
            self.page.add(group)
        if lost:
            self.refuse(station.tr(GONE))
        self.dialog.connect("closed", self.on_closed)
        self.dialog.present(station.win)

    def on_closed(self, *_):
        self.closed = True
        self.halt.set()
        self.station.task_drafts[self.draft] = {k: get() for k, (_r, get, _f) in self.rows.items()}

    def row(self, f):
        if f["kind"] == "long":
            return self.long_row(f)
        return self.file_row(f) if f["kind"] == "file" else super().row(f)

    def framed_row(self, f, *children):
        """A row with its title above what it holds."""
        Gtk, title = self.station.Gtk, self.text(f["title"])
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        for side in ("top", "bottom", "start", "end"):
            getattr(box, f"set_margin_{side}")(12)
        for w in children:
            box.append(w)
        return self.station.Adw.PreferencesRow(title=title, use_markup=False, child=box, activatable=False, focusable=False)

    def long_row(self, f):
        station = self.station
        Gtk, Gdk, title = station.Gtk, station.Gdk, self.text(f["title"])
        view = Gtk.TextView(wrap_mode=Gtk.WrapMode.WORD_CHAR, accepts_tab=False)
        view.add_css_class("station-long")
        view.update_property([Gtk.AccessibleProperty.LABEL], [title])
        words = view.get_buffer()
        words.set_text(f["default"])
        keys = Gtk.EventControllerKey()

        def pressed(_c, value, _code, mods):
            if value in (Gdk.KEY_Return, Gdk.KEY_KP_Enter) and mods & Gdk.ModifierType.CONTROL_MASK:
                if self.add.get_sensitive():
                    self.send()
                return True
            return False
        keys.connect("key-pressed", pressed)
        view.add_controller(keys)
        about = " \u00b7 ".join(w for w in (title, self.text(f["detail"])) if w)
        f["detail"] = ""        # said here, not in a line under the field
        least = 66 if f["required"] else 22
        # the scrollbar alone is taller than one line, so there is none: the field grows with its text
        # and, once it is tall, scrolls after the cursor
        scroll = Gtk.ScrolledWindow(child=view, hscrollbar_policy=Gtk.PolicyType.NEVER, max_content_height=220,
                                    vscrollbar_policy=Gtk.PolicyType.EXTERNAL, min_content_height=least)

        def grow(*_):
            if view.get_width():
                tall = view.measure(Gtk.Orientation.VERTICAL, view.get_width())[1]
                scroll.set_min_content_height(max(least, min(220, tall)))
            return False
        view.connect("map", lambda _v: station.GLib.timeout_add(50, grow))      # a draft, once it has its width
        row = self.framed_row(f, station.plain_label(about, "muted"), scroll)
        row.view = view
        words.connect("changed", lambda *_: (self.check(row), station.GLib.idle_add(grow)))
        return row, lambda: words.get_text(*words.get_bounds(), False).strip(), f

    def file_row(self, f):
        """The chosen files by name, each with its way out; more are added until the tool takes no more."""
        station, chosen, most = self.station, self.files[f["field_id"]], len(f["names"])
        Gtk, tr, title = station.Gtk, station.tr, self.text(f["title"])
        head, listed = Gtk.Box(spacing=12), Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        words = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True, valign=Gtk.Align.CENTER)
        words.append(station.plain_label(title))
        hint = [self.text(f["detail"])] if f["detail"] else []
        f["detail"] = ""        # said here, not in a line under the field
        if most > 1:
            hint.append(tr("up to {n} files", n=most))
        if hint:
            words.append(station.plain_label(" \u00b7 ".join(hint), "muted"))
        pick = station.button("Choose\u2026", lambda: self.pick_files(title, most, add))
        pick.set_valign(Gtk.Align.CENTER)
        pick.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('Choose a file')}: {title}"])
        head.append(words)
        head.append(pick)
        row = self.framed_row(f, head, listed)
        row.view = pick

        def line(path):
            at_station = isinstance(path, Kept)
            called = tr("File of that task") if at_station else os.path.basename(path)
            if at_station and sum(isinstance(x, Kept) for x in chosen) > 1:
                called += f" \u00b7 {chosen.index(path) + 1}"
            box = Gtk.Box(spacing=8)
            box.append(Gtk.Image(icon_name="text-x-generic-symbolic"))
            name = station.plain_label(called)
            name.set_wrap(False)
            name.set_ellipsize(station.Pango.EllipsizeMode.MIDDLE)
            name.set_tooltip_text(tr("It is still at the station and is not sent again") if at_station else path)
            name.set_hexpand(True)
            box.append(name)
            try:
                if not at_station:
                    size = station.plain_label(gallery.human(station, os.path.getsize(path)), "muted")
                    size.set_wrap(False)
                    box.append(size)
            except OSError:
                pass                    # gone meanwhile: the start tells it
            out = Gtk.Button(icon_name="window-close-symbolic", tooltip_text=tr("Take this file out"))
            out.add_css_class("flat")
            out.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('Take this file out')}: {called}"])

            def drop(_b):
                chosen.remove(path)
                draw()
                pick.grab_focus()
            out.connect("clicked", drop)
            box.append(out)
            return box

        def draw():
            while (old := listed.get_first_child()) is not None:
                listed.remove(old)
            for path in chosen:
                listed.append(line(path))
            listed.set_visible(bool(chosen))
            pick.set_sensitive(most == 1 or len(chosen) < most)
            if hasattr(self, "add") and f["field_id"] in self.rows:
                self.check(row)

        def add(paths):
            fresh = [p for p in dict.fromkeys(paths) if p and os.path.isfile(p) and p not in chosen]
            if not fresh:
                return
            if most == 1:
                chosen.clear()          # another choice replaces the one before
            room = most - len(chosen)
            chosen.extend(fresh[:room])
            draw()
            if len(fresh) > room:
                self.refuse(tr("{title}: no more than {n}, the rest were not added", title=title, n=most))
        row.add_files, row.draw = add, draw
        drop = Gtk.DropTarget.new(station.Gdk.FileList, station.Gdk.DragAction.COPY)
        drop.connect("drop", lambda _d, files, _x, _y: add([x.get_path() for x in files.get_files()]) or True)
        row.add_controller(drop)
        draw()
        return row, lambda: list(chosen), f

    def pick_files(self, title, most, add):
        def done(dialog, result):
            try:
                if most > 1:
                    got = dialog.open_multiple_finish(result)
                    add([got.get_item(i).get_path() for i in range(got.get_n_items())])
                else:
                    add([dialog.open_finish(result).get_path()])
            except self.station.GLib.Error:       # closed without a choice
                pass
        chooser = self.station.Gtk.FileDialog(title=title, modal=True)
        (chooser.open_multiple if most > 1 else chooser.open)(self.station.win, None, done)

    def refuse(self, text):
        super().refuse(text)
        field = text.partition(": ")[0]
        if field in self.rows and hasattr(self.rows[field][0], "view"):
            self.rows[field][0].view.grab_focus()

    def send(self):
        given, files = {}, []
        for name, (_row, get, f) in self.rows.items():
            if f["kind"] == "file":
                chosen, least = get(), f.get("count", (0,))[0]
                if chosen and len(chosen) < least:
                    self.refuse(self.station.tr("{title}: at least {n} files", title=self.text(f["title"]), n=least))
                    return
                if "count" in f and chosen:
                    given[name] = []        # each file joins the list when it is there
                files += zip(f["names"], chosen)
                continue
            try:
                value = self.read(name, get())
            except ValueError as e:
                self.refuse(f"{name}: {e}")
                return
            if value is not None:
                given[name] = value
        self.wrong.set_revealed(False)
        self.wait(True)
        body = {self.what: self.tool[self.what], "input": given}
        if self.switch is not None and self.switch.get_active():
            body["allow_engine_switch"] = True
        threading.Thread(target=self.work, args=(body, files), daemon=True).start()

    def work(self, body, files):
        """Off the GTK thread. A later file may be refused, so nothing is started before all are there."""
        station = self.station
        try:
            limits = (station.h["verso"]("/capabilities", timeout=6) or {}).get("limits") or {} if files else {}
            for name, path in files:
                file = {"upload_id": self.upload(path, limits)}
                if isinstance(body["input"].get(name), list):
                    body["input"][name].append(file)
                else:
                    body["input"][name] = file
            if self.halt.is_set():
                raise Stopped
            # the same task sent again after a lost answer is the task of the first time
            key = str(uuid.uuid5(self.key, json.dumps(body, sort_keys=True)))
            code, answer = station.h["verso_post"]("/pipelines" if self.what == "template_id" else "/runs", body, 30, {"Idempotency-Key": key})
            if not 200 <= code < 300:
                if answer.get("code") == "upload_not_found":
                    self.uploads.clear()        # kept for a day only: the next try sends them again
                    if any(isinstance(path, Kept) for _name, path in files):
                        raise Lost
                raise Refused(engines.reason(station, code, answer))
        except Stopped:
            return
        except Lost:
            station.GLib.idle_add(self.forget)
        except Refused as e:
            station.GLib.idle_add(self.failed, str(e))
        else:
            station.GLib.idle_add(self.started, answer)

    def upload(self, path, limits):
        """The id of this file at the station; one that is there already is not sent again."""
        if isinstance(path, Kept):
            return str(path)
        station, tr, name = self.station, self.station.tr, os.path.basename(path)
        try:
            stat = os.stat(path)
            mark = (path, stat.st_size, stat.st_mtime_ns)
            if mark in self.uploads:
                return self.uploads[mark]
            # told before sending: a server that refuses midway closes the connection without a word
            for key, words in (("max_upload_bytes", "{name} is larger than the station takes: {size}"),
                               ("upload_space_bytes", "{name} does not fit: free space for files is {size}")):
                if limits.get(key) is not None and stat.st_size > limits[key]:
                    raise Refused(tr(words, name=name, size=gallery.human(self.station, limits[key])))
            said = [time.monotonic()]

            def tell(part):
                if time.monotonic() - said[0] > .3:         # a small file needs no number
                    said[0] = time.monotonic()
                    station.GLib.idle_add(self.sending, name, part)
            source = Reading(path, self.halt, tell)
        except OSError as e:
            raise Refused(f"{name}: {e.strerror or e}") from None
        with source.file:
            code, answer = station.h["verso_post"](
                "/uploads?filename=" + station.quote_id(name), source, 120,
                {"Content-Type": "application/octet-stream", "Content-Length": str(source.size)})
        if source.trouble:
            raise Refused(f"{name}: {source.trouble.strerror or source.trouble}")
        if not 200 <= code < 300:
            raise Refused(f"{name}: {engines.reason(station, code, answer)}")
        self.uploads[mark] = answer["upload_id"]
        return answer["upload_id"]

    def sending(self, name, part):
        if self.spinner.get_visible() and not self.closed:
            self.wrong.set_title(self.station.tr("Sending {name}: {n} %", name=name, n=min(99, int(part * 100))))
            self.wrong.set_revealed(True)
        return False

    def forget(self):
        """The files of the earlier task leave the form: only the user can bring them back."""
        for name, chosen in self.files.items():
            chosen[:] = [path for path in chosen if not isinstance(path, Kept)]
            if not self.closed:
                self.rows[name][0].draw()
        return self.failed(self.station.tr(GONE))

    def failed(self, why):
        if not self.closed:
            self.wait(False)
            self.refuse(why)
        return False

    def started(self, run):
        station = self.station
        if not self.closed:
            self.wait(False)
            self.dialog.close()
        if self.what == "template_id":
            station.toast(station.tr("{tool}: the pipeline is started", tool=self.tool["title"]), "Show",
                          lambda: station.tasks.open("all"))
            station.read_soon()         # its steps come with the next answer
            return False
        listed = (station.data.get("runs") or {}).get("runs")
        if isinstance(listed, list) and all(x.get("run_id") != run.get("run_id") for x in listed):
            listed.insert(0, run)       # known at once, before the next poll brings it
        station.toast(station.tr("{tool}: the task is in the queue", tool=self.tool["title"]), "Show",
                      lambda: station.tasks.show(run.get("run_id")))
        station.read_soon()
        return False
