#!/usr/bin/python3
"""Engines — what the station can run: one list of rows per engine: its state, the preset it runs, its version, and
only the buttons that would work now. The rows are built once and then follow every poll in place, so an
open list, the focus and the page under the hand stay where they are. The names, the preset details and
the reasons are the station's own words: they are shown as plain text and never translated here."""
import json
import threading
import time
import urllib.error

import page as frame

STATES = {"running": "Up and running", "starting": "Starting", "stopped": "Stopped now"}
KINDS = {"chat": "Chat", "images": "Images", "3d": "3D models", "upscale": "Upscaling",
         "video": "Video", "voice": "Speech from text", "transcribe": "Text from speech", "music": "Music and sounds",
         "embeddings": "Search by meaning (embeddings)"}
REMOVE = "user-trash-symbolic"
JOBS = {"start": "Starting", "stop": "Stopping", "update": "Updating", "update-check": "Checking for updates"}
ON = ("running", "starting")


def name_of(engine):
    return str(engine.get("title") or engine.get("engine_id") or "?")


def preset_of(engine, preset_id):
    """The preset of this id as the station reports it, or None."""
    return next((p for p in engine.get("presets") or [] if preset_id and p.get("preset_id") == preset_id), None)


def preset_name(preset):
    return str(preset.get("title") or preset.get("preset_id") or "?")


def running_preset(engine):
    """The preset the engine runs now: a stopped one runs none."""
    return preset_of(engine, engine.get("preset")) if engine.get("state") in ON else None


def about(station, e):
    """The line under the name: what kind it is, its state or our request under way, the preset, the speed."""
    tr, runs = station.tr, running_preset(e)
    job = station.job if station.job and station.job[0] == e.get("engine_id") else None
    words = tr(STATES.get(e.get("state"), "State unknown"))
    if job:
        words = f"{tr(JOBS.get(job[1], 'Starting'))} \u00b7 {clock(time.monotonic() - job[2])}"
    speed = (e.get("speed") or {}).get("tokens_per_second") if e.get("state") == "running" else None
    kind = [tr(KINDS[e["kind"]])] if e.get("kind") in KINDS else []
    return " \u00b7 ".join(kind + [words] + ([preset_name(runs)] if runs else [])
                           + ([tr("{v} tok/s", v=round(speed))] if speed else []))


def needed(data, wanted):
    """The engine a tool asks for: by its id, else the first one of that kind, as the server finds it."""
    every = (data.get("station") or {}).get("engines") or []
    return next((e for key in ("engine_id", "kind") for e in every if wanted and e.get(key) == wanted), None)


def used_by(data, engine):
    """The names of the turned on tools that need this engine."""
    return sorted(str(t.get("title") or t.get("tool_id")) for t in (data.get("tools") or {}).get("tools") or []
                  if (needed(data, t.get("engine")) or {}).get("engine_id") == engine.get("engine_id"))


def missing_mode(station_data, preset):
    """None when the preset can start in the mode of now; else the action that switches to its mode,
    reduced to its id when the station does not offer that action."""
    need = (preset or {}).get("requires_mode")
    if not need:
        return None
    action = next((a for a in station_data.get("actions") or [] if a.get("action_id") == need), None)
    if action is None:
        return {"action_id": need}
    return None if action.get("active") else action


def job_at(path):
    """(engine id, verb) of a request path of an engine, or None for anything else."""
    parts = path.split("/")
    return (parts[3], parts[4]) if len(parts) == 5 and parts[1:3] == ["station", "engines"] else None


def question(tr, station_data, path, body, detail):
    """What a refusal of the station asks, as (heading, body, button). The driver speaks English only,
    so what will stop is told from the state of the engines; when they do not explain the refusal, the
    driver's own words are shown."""
    eid, verb = job_at(path)
    engines = station_data.get("engines") or []
    engine = next((e for e in engines if e.get("engine_id") == eid), {"engine_id": eid})
    name, on = name_of(engine), engine.get("state") in ON
    others = [name_of(e) for e in engines if e.get("engine_id") != eid and e.get("state") in ON]
    if verb == "update" and on:
        return (tr("Update {engine}?", engine=name),
                tr("{engine} restarts: an answer or a task in progress is cut off.", engine=name), tr("Update"))
    if verb == "start" and on:
        preset = preset_of(engine, (body or {}).get("preset"))
        return (tr("Switch {engine} to {preset}?", engine=name, preset=preset_name(preset or {})),
                tr("{engine} restarts: an answer or a task in progress is cut off.", engine=name), tr("Switch"))
    if verb == "start" and others:
        return (tr("Start {engine}?", engine=name),
                tr("To free the GPU the station stops: {names}. Work in progress there is cut off.",
                   names=", ".join(others)), tr("Stop and start"))
    return name, detail, tr("Continue")


def clock(seconds):
    return f"{int(seconds) // 60}:{int(seconds) % 60:02d}"


def shape(data):
    """What decides which widgets the page has; everything else is refreshed in place."""
    st = data.get("station")
    return ["status" in data, data.get("up"), st is None, data.get("station_error"), bool(data.get("engine_templates")),
            [[e.get("engine_id"), e.get("title"), e.get("kind"), isinstance(e.get("update"), dict), e.get("removable"),
              [[p.get("preset_id"), p.get("title")] for p in e.get("presets") or []]]
             for e in (st or {}).get("engines") or []]]


def build(station, page):
    st = station.data.get("station")
    add = None
    if station.data.get("up") and station.data.get("engine_templates"):    # an older server, or a driver
        add = station.button("Add engine\u2026", lambda: AddDialog(station), "suggested-action")  # that adds nothing
    frame.start(station, page, "Engines", *([add] if add and (st or {}).get("engines") else []))
    if station.pending:
        page.append(station.pending_row())
    if not frame.ready(station, page):
        return
    if st is None:
        page.append(station.muted("The station cannot tell about its engines"))
        if station.data.get("station_error"):
            page.append(station.plain_label(str(station.data["station_error"]), "bad"))
        return
    notice = station.plain_label("", "muted")
    page.append(notice)

    def tell():
        now, lines = station.data.get("station") or {}, []
        if now.get("busy"):
            lines.append(station.tr("The station is busy: {reason}", reason=str(now["busy"])))
        if now.get("gpu_others"):
            lines.append(station.tr("GPU taken by another process: {names}",
                                    names=", ".join(map(str, now["gpu_others"]))))
        if now.get("engines") and now.get("controllable") is False:
            lines.append(station.tr("This station does not let its engines be started or stopped from here."))
        notice.set_text("\n".join(lines))
        notice.set_visible(bool(lines))
    follow(station, tell)
    if add is not None and not st.get("engines"):
        frame.empty(station, page, "applications-engineering-symbolic", "No engine yet",
                    "Add a model server or another program of this station, and Verso will start and stop it.", add)
    elif not st.get("engines"):
        page.append(station.muted("The station reports no engines."))
    for e in st.get("engines") or []:
        page.append(card(station, e))


def follow(station, fn):
    """Run now and again on every refresh of the open page."""
    fn()
    station.on_live(fn)


def preset_list(station, presets, name):
    """The list of presets: a long name is shortened instead of widening the window."""
    Gtk = station.Gtk

    def factory(ellipsize):
        f = Gtk.SignalListItemFactory()
        f.connect("setup", lambda _f, item: item.set_child(Gtk.Label(
            xalign=0, ellipsize=station.Pango.EllipsizeMode.END if ellipsize
            else station.Pango.EllipsizeMode.NONE)))
        f.connect("bind", lambda _f, item: item.get_child().set_text(item.get_item().get_string()))
        return f

    drop = Gtk.DropDown(model=Gtk.StringList.new([preset_name(p) for p in presets]), hexpand=True)
    drop.set_factory(factory(True))
    drop.set_list_factory(factory(False))
    drop.update_property([Gtk.AccessibleProperty.LABEL], [station.tr("Preset of {engine}", engine=name)])
    return drop


def card(station, first):
    """One engine: a list of what can be told and changed about it. `first` only shapes the rows; every number
    and button is read from the last poll."""
    Gtk, tr = station.Gtk, station.tr
    eid, name = first.get("engine_id"), name_of(first)
    presets = first.get("presets") or []
    now = lambda: next((e for e in (station.data.get("station") or {}).get("engines") or []
                        if e.get("engine_id") == eid), first)
    c = station.Adw.PreferencesGroup()
    c.add_css_class("station-engine")

    def bare(child):
        """A row of its own widgets, in the margins of the others."""
        child.set_margin_top(8)
        child.set_margin_bottom(8)
        child.set_margin_start(12)
        child.set_margin_end(12)
        line = station.Adw.PreferencesRow(child=child, activatable=False, focusable=False)
        c.add(line)
        return line

    def button(text, cb, *classes):
        b = station.button(text, cb, *classes)
        b.set_valign(Gtk.Align.CENTER)
        b.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr(text)}: {name}"])
        return b

    chosen = lambda: presets[drop.get_selected()] if drop is not None else None
    chosen_id = lambda: (chosen() or {}).get("preset_id")
    start = lambda: station.start_engine(now(), chosen_id())
    later = lambda: station.ask_later(now(), chosen_id())

    head = frame.row(station, name)
    dot = Gtk.Box(valign=Gtk.Align.CENTER)
    dot.add_css_class("station-dot")
    head.add_prefix(dot)
    spinner = station.Adw.Spinner()
    after_start, go = button("After queue", later), button("Start", start)
    stop = button("Stop", lambda: station.stop_engine(now()), "destructive-action")
    for w in (spinner, after_start, go, stop):
        head.add_suffix(w)
    remove = None
    if first.get("removable"):
        remove = Gtk.Button(icon_name=REMOVE, valign=Gtk.Align.CENTER)
        remove.add_css_class("flat")
        remove.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('Remove from the station')}: {name}"])
        remove.connect("clicked", lambda _b: ask_remove(station, now()))
        head.add_suffix(remove)
    c.add(head)
    failed = station.plain_label("", "bad")
    failed_row = bare(failed)

    drop = switch = after_switch = preset = mode = row = None
    seen = [None]      # the preset that ran at the last refresh
    if presets:
        drop = preset_list(station, presets, name)
        drop.set_hexpand(False)
        drop.set_valign(Gtk.Align.CENTER)
        preset = frame.row(station, tr("Preset"), "", drop)
        c.add(preset)
        # under the list, not beside it: a narrow window would cut the name that was just chosen
        buttons = Gtk.Box(spacing=8, halign=Gtk.Align.END)
        switch, after_switch = button("Switch", start, "suggested-action"), button("After queue", later)
        mode = station.button("", lambda: station.station_action(missing_mode(
            station.data.get("station") or {}, preset_of(now(), chosen_id()))))
        for w in (switch, after_switch, mode):
            buttons.append(w)
        row = bare(buttons)

        ids = [p.get("preset_id") for p in presets]
        kept = station.preset_sel.get(eid)
        if kept in ids:
            drop.set_selected(ids.index(kept))
        runs = running_preset(now())
        seen[0] = runs and runs.get("preset_id")
        if kept not in ids and seen[0]:
            drop.set_selected(ids.index(seen[0]))

    version = check = install = auto = None
    if isinstance(first.get("update"), dict):
        path = f"/station/engines/{station.quote_id(eid)}/"
        install = button("Update", lambda: station.post(path + "update", {}))
        check = Gtk.Button(icon_name="view-refresh-symbolic", tooltip_text=tr("Check for updates"),
                           valign=Gtk.Align.CENTER)
        check.add_css_class("flat")
        check.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('Check for updates')}: {name}"])
        check.connect("clicked", lambda _b: station.post(path + "update-check", {}))
        version = frame.row(station, "", "", install, check)
        c.add(version)
        auto = station.Adw.SwitchRow(use_markup=False)
        c.add(auto)

        def on_auto(*_):
            policy = station.policy("updates") or {}
            if policy.get("auto") and auto.get_active() != (eid not in policy["manual"]):    # the hand, not sync()
                rest = [i for i in policy["manual"] if i != eid]
                station.save_policy("updates", manual=rest if auto.get_active() else rest + [eid])
        auto.connect("notify::active", on_auto)

    def sync():
        e, st = now(), station.data.get("station") or {}
        runs, on = running_preset(e), e.get("state") in ON
        if drop is not None and (runs and runs["preset_id"]) != seen[0]:
            # another preset runs now, whoever started it: the list follows it, an old choice is over
            seen[0] = runs and runs["preset_id"]
            if runs:
                station.preset_sel.pop(eid, None)
                drop.set_selected(presets_index(presets, seen[0]))
        job = station.job if station.job and station.job[0] == eid else None
        want = preset_of(e, chosen_id())
        names = used_by(station.data, e)
        said = str(e.get("detail") or "")
        head.set_subtitle("\n".join(filter(None, (
            about(station, e), names and tr("Needed for: {names}", names=", ".join(names)),
            said if said != str((want or {}).get("detail") or "") else ""))))      # the preset row says it already
        show(failed, station.job_errors.get(eid))
        failed_row.set_visible(failed.get_visible())
        spinner.set_visible(bool(job) or e.get("state") == "starting")
        for cls, yes in (("on", e.get("state") == "running"), ("wait", bool(job) or e.get("state") == "starting")):
            (dot.add_css_class if yes else dot.remove_css_class)(cls)

        need = missing_mode(st, want)
        other = drop is not None and want is not runs       # a choice that is not what runs now
        allowed = st.get("controllable") is not False
        free = allowed and not station.busy and not st.get("busy")
        queued = station.queue_active()
        go.set_visible(not on)
        go.set_sensitive(free and need is None)
        after_start.set_visible(not on and queued and need is None)
        after_start.set_sensitive(allowed)
        stop.set_visible(on)
        stop.set_sensitive(free)
        if remove is not None:
            remove.set_sensitive(allowed and not station.busy and not on)
            remove.set_tooltip_text(tr("Stop the engine to remove it" if on else "Remove from the station"))
        if drop is not None:
            switch.set_visible(on and other and need is None)
            switch.set_sensitive(free)
            after_switch.set_visible(on and other and queued and need is None)
            after_switch.set_sensitive(allowed)
            lines = [str(want["detail"])] if want and want.get("detail") else []
            if need is not None:
                lines.append(tr("Works only in this mode: {mode}", mode=need.get("title") or need["action_id"]))
            preset.set_subtitle(" \u00b7 ".join(lines))
            mode.set_visible(need is not None and bool(need.get("title")))
            mode.set_sensitive(free)
            row.set_visible(switch.get_visible() or mode.get_visible())
            if need is not None:
                mode.set_label(tr("Turn on: {mode}", mode=need.get("title") or need["action_id"]))
        u = e.get("update")
        if version is not None and isinstance(u, dict):
            first, *rest = update_lines(station, u)
            version.set_title(first)
            version.set_subtitle(" \u00b7 ".join(rest))
            install.set_visible(bool(u.get("available")))
            install.set_sensitive(free)
            check.set_sensitive(not station.busy)
            policy = station.policy("updates") or {}
            auto.set_visible("manual" in policy)     # an older server cannot leave one engine out
            if "manual" in policy:
                auto.set_title(tr("Update automatically" if policy.get("auto") else
                                       "Update automatically: turned off for all engines in Settings"))
                auto.set_active(bool(policy.get("auto")) and eid not in policy["manual"])
                auto.set_sensitive(bool(policy.get("auto")))

    if drop is not None:
        def picked(*_):
            if chosen_id() != seen[0]:
                station.preset_sel[eid] = chosen_id()
            else:
                station.preset_sel.pop(eid, None)
            sync()
        drop.connect("notify::selected", picked)
    follow(station, sync)
    return c


def request(station, method, path, body, done):
    """One administrator's request about the list of engines, in a thread; `done(code, answer)` on GTK's.
    The slot of the window is taken, so nothing else changes the station meanwhile."""
    station.busy = True
    station.render()

    def work():
        code, answer = 0, {}
        try:
            with station.h["verso_open"](path, method=method, body=body, admin=True, timeout=60) as r:
                code, answer = getattr(r, "status", 200), json.load(r)
        except urllib.error.HTTPError as e:
            code = e.code
            try:
                answer = json.load(e)
            except ValueError:
                pass
        except (OSError, ValueError):
            pass
        station.GLib.idle_add(finish, code, answer if isinstance(answer, dict) else {})

    def finish(code, answer):
        station.busy = None
        if 200 <= code < 300 and isinstance(answer.get("engines"), list):
            station.data["station"] = answer
        station.render()
        done(code, answer)
        return False
    threading.Thread(target=work, daemon=True).start()


def reason(station, code, answer):
    return station.tr("Verso Station is not answering.") if code == 0 else str(answer.get("detail") or code)


def ask_remove(station, engine):
    name = name_of(engine)

    def done(code, answer):
        if 200 <= code < 300:
            station.preset_sel.pop(engine["engine_id"], None)
            station.toast(station.tr("{engine} is removed from the station", engine=name))
        else:
            station.job_errors[engine["engine_id"]] = station.tr("Failed: {error}", error=reason(station, code, answer))
            station.refresh_live()

    def yes():
        if station.busy:                # something began while the question was open
            station.alarm("Another action is still running.")
            return
        request(station, "DELETE", f"/admin/engines/{station.quote_id(engine['engine_id'])}", None, done)
    station.confirm(station.tr("The station forgets how to start it. The program, the models and the containers "
                               "stay on the disk, and it can be added again."), yes, True,
                    heading=station.tr("Remove {engine}?", engine=name), agree="Remove")


class Form:
    """A dialog with fields the station declares; `send` of the subclass takes them where they belong."""

    def __init__(self, station, title):
        self.station, self.rows = station, {}
        self.nav = station.Adw.NavigationView()
        self.dialog = station.Adw.Dialog(title=title, content_width=520, child=self.nav)

    def text(self, words):
        """The words of the station: the ones this window knows are translated."""
        return self.station.tr("{words}", words=str(words)) if words else ""

    def framed(self, child, title, *end):
        Adw = self.station.Adw
        view, bar = Adw.ToolbarView(content=child), Adw.HeaderBar()
        for w in end:
            bar.pack_end(w)
        view.add_top_bar(bar)
        return Adw.NavigationPage(title=title, child=view)

    def fill(self, title, fields, agree):
        """The page of the fields, with the button that sends them in its header."""
        station = self.station
        Adw, Gtk = station.Adw, station.Gtk
        self.rows = {}
        self.wrong = Adw.Banner(use_markup=False)    # above the page: seen wherever the form is scrolled
        self.page = page = Adw.PreferencesPage()
        group = Adw.PreferencesGroup()
        page.add(group)
        for f in fields:
            self.rows[f["field_id"]] = row = self.row(f)
            group.add(row[0])
            if f.get("detail") and not isinstance(row[0], Adw.ActionRow):      # an entry has no subtitle
                hint = station.label("", "muted")
                hint.set_text(self.text(f["detail"]))
                for side in ("start", "end"):
                    getattr(hint, f"set_margin_{side}")(12)
                hint.set_margin_top(6)
                hint.set_margin_bottom(6)
                group.add(Gtk.ListBoxRow(child=hint, activatable=False, selectable=False, focusable=False))
        self.add = station.button(agree, self.send, "suggested-action")
        self.spinner = Adw.Spinner(visible=False)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        box.append(self.wrong)
        box.append(page)
        page.set_vexpand(True)
        self.dialog.set_content_height(600)      # the list of templates is shorter than any form
        self.nav.push(self.framed(box, title, self.add, self.spinner))
        self.check()
        first = next((r for r, get, f in self.rows.values() if f.get("required") and not get()), None)
        if first is not None:
            station.GLib.idle_add(station.focus_entry, first)

    def row(self, f):
        """(row, how to read its value, the field)."""
        station = self.station
        Adw, Gtk = station.Adw, station.Gtk
        title, detail, start = self.text(f.get("title")), self.text(f.get("detail")), str(f.get("default") or "")
        choices = f.get("choices") or []
        if f.get("kind") == "switch":
            row = Adw.SwitchRow(title=title, subtitle=detail, use_markup=False, active=start == "true")
            return row, lambda: "true" if row.get_active() else "false", f
        if f.get("kind") == "choice" and choices:
            row = Adw.ComboRow(title=title, subtitle=detail, use_markup=False,
                               model=Gtk.StringList.new([self.text(c.get("title")) for c in choices]))
            ids = [str(c.get("choice_id")) for c in choices]
            row.set_selected(ids.index(start) if start in ids else 0)
            return row, lambda: ids[row.get_selected()], f
        row = Adw.EntryRow(title=title, use_markup=False, text=start)
        if f.get("kind") in ("port", "number"):
            row.set_input_purpose(Gtk.InputPurpose.DIGITS)
        if f.get("kind") in ("path", "folder"):
            folder = f["kind"] == "folder"
            tip = station.tr("Choose a folder" if folder else "Choose a file")
            pick = Gtk.Button(icon_name="folder-open-symbolic" if folder else "document-open-symbolic",
                              valign=Gtk.Align.CENTER, tooltip_text=tip)
            pick.add_css_class("flat")
            pick.update_property([Gtk.AccessibleProperty.LABEL], [f"{tip}: {title}"])
            pick.connect("clicked", lambda _b: self.pick(row, title, folder))
            row.add_suffix(pick)
        row.connect("changed", lambda _r: self.check(row))
        row.connect("entry-activated", lambda _r: self.add.get_sensitive() and self.send())
        return row, lambda: row.get_text().strip(), f

    def pick(self, row, title, folder=False):
        Gtk, Gio = self.station.Gtk, self.station.Gio

        def chosen(dialog, result):
            try:
                file = (dialog.select_folder_finish if folder else dialog.open_finish)(result)
            except self.station.GLib.Error:       # closed without a choice
                return
            if file is not None and file.get_path():
                row.set_text(file.get_path())
        chooser = Gtk.FileDialog(title=title, modal=True)
        if row.get_text().startswith("/"):
            start = chooser.set_initial_folder if folder else chooser.set_initial_file
            start(Gio.File.new_for_path(row.get_text()))
        (chooser.select_folder if folder else chooser.open)(self.station.win, None, chosen)

    def check(self, changed=None):
        """`Add` waits for every required field; a field being corrected is not wrong any more."""
        if changed is not None:
            changed.remove_css_class("error")
            self.wrong.set_revealed(False)
        self.add.set_sensitive(not self.spinner.get_visible()
                               and all(get() or not f.get("required") for _r, get, f in self.rows.values()))

    def wait(self, on):
        """While the station answers, the form is not sent twice."""
        self.spinner.set_visible(on)
        self.check()

    def refuse(self, text):
        """Why it was not added: at its field when the station names one, else as it came."""
        field, sep, why = text.partition(": ")
        if sep and field in self.rows:
            row = self.rows[field][0]
            row.add_css_class("error")
            row.grab_focus()
            text = f"{self.text(self.rows[field][2].get('title'))}: {self.text(why)}"
        self.wrong.set_title(text)
        self.wrong.set_revealed(True)


class AddDialog(Form):
    """Add an engine: first what it is, then the form the station declared for it. Nothing is started
    here; the toast offers it, and a start asks before it stops another engine."""

    def __init__(self, station):
        super().__init__(station, station.tr("Add engine"))
        Adw, Gtk, self.template = station.Adw, station.Gtk, None
        page = Adw.PreferencesPage()
        group = Adw.PreferencesGroup(description=station.tr(
            "An engine that is already on this station: Verso will start and stop it. Nothing is downloaded here."))
        page.add(group)
        self.choices = []
        for t in station.data["engine_templates"]:
            row = Adw.ActionRow(title=self.text(t.get("title")), subtitle=self.text(t.get("detail")),
                                use_markup=False, activatable=True)
            row.add_suffix(Gtk.Image(icon_name="go-next-symbolic"))
            row.connect("activated", lambda _r, t=t: self.open_form(t))
            group.add(row)
            self.choices.append(row)
        self.nav.push(self.framed(page, station.tr("Add engine")))
        self.nav.connect("popped", lambda *_: self.dialog.set_content_height(-1))
        self.dialog.present(station.win)

    def open_form(self, template):
        self.template = template
        self.fill(self.text(template.get("title")), template.get("fields") or [], "Add")

    def send(self):
        station = self.station
        if station.busy:
            self.refuse(station.tr("Another action is still running."))
            return
        before = {e.get("engine_id") for e in (station.data.get("station") or {}).get("engines") or []}
        self.wrong.set_revealed(False)
        self.wait(True)

        def done(code, answer):
            self.wait(False)
            if not 200 <= code < 300:
                self.refuse(reason(station, code, answer))
                return
            self.dialog.close()
            new = next((e for e in answer.get("engines") or [] if e.get("engine_id") not in before), None)
            if new is not None:
                station.toast(station.tr("{engine} is added", engine=name_of(new)), "Start",
                              lambda: station.start_engine(new))
        request(station, "POST", "/admin/engines", {"template_id": self.template["template_id"],
                                                    "values": {k: get() for k, (_r, get, _f) in self.rows.items()}}, done)


def presets_index(presets, preset_id):
    return next((i for i, p in enumerate(presets) if p.get("preset_id") == preset_id), 0)


def show(label, text):
    label.set_text(str(text or ""))
    label.set_visible(bool(text))


def update_lines(station, u):
    """The installed version, a newer one when it was found, and why the last check failed."""
    lines = [station.tr("Version {v}", v=u["current"])] if u.get("current") else []
    if u.get("available"):
        lines.append(station.tr("Update available: {v}", v=u["available"]))
    elif u.get("checked_at"):
        lines.append(station.tr("Up to date, checked {when}", when=station.h["when"](u["checked_at"], time.time())))
    else:
        lines.append(station.tr("Not checked for updates yet"))
    if u.get("detail") and not u.get("available"):
        lines.append(str(u["detail"]))
    return lines
