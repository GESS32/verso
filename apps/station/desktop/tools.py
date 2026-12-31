#!/usr/bin/python3
"""Tools — what the station does for its clients and models: which are turned on, whether the models may
call them, which engine and version they use, and the settings of this station. Everything comes from
`/admin/tools`, what an active tool lacks also from the catalogue."""
import json
import os
import shutil
import subprocess
import threading

import engines
import forms
import launch
import page as frame

PACKAGES = "/usr/share/verso/tools"     # the official ones come with the server, not installed
BACK = "edit-undo-symbolic"


def number(version):
    """How versions are ordered: by their numbers, a pre-release before its release."""
    core, _, pre = str(version).split("+")[0].partition("-")
    parts = [(int(p), "") if p.isdigit() else (0, p) for p in core.split(".")]
    return parts, not pre, [(0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split(".")]


def read(station, fresh=False):
    """The list and the ready pipelines of the open page, on their own: a poll waits for the station's driver,
    and this list does not need it. `fresh`: something changed, so an answer already under way is not enough."""
    if station.selected != "tools" or not getattr(station, "GLib", None):
        return
    if station.tools_reading:
        station.tools_again = station.tools_again or fresh
        return
    station.tools_reading, station.tools_again, h = True, False, station.h

    def work():
        got = {}
        try:
            with h["verso_open"]("/admin/tools", admin=True, timeout=4) as r:
                listed = json.load(r)["tools"]
            got.update(installed=listed, llm=[t["llm"] for t in listed if t.get("llm")])
        except Exception:
            got.clear()
        try:
            got["ready"] = h["verso"]("/pipeline-templates")["templates"]
        except Exception:
            pass                        # no answer: the last ones are kept
        station.GLib.idle_add(done, got)

    def done(got):
        station.tools_reading = False
        if station.tools_again:         # asked before the change: not to be shown
            read(station)
            return False
        station.data.update(got, installed_error="installed" not in got)
        station.render()
        station.refresh_live()
        return False
    threading.Thread(target=work, daemon=True).start()


def rows(data):
    """The installed tools as this page shows them, by name; an entry without an id is dropped."""
    catalogue = {t.get("tool_id"): t for t in (data.get("tools") or {}).get("tools") or [] if isinstance(t, dict)}
    models = {v.get("tool_id"): v for v in data.get("llm") or [] if isinstance(v, dict) and v.get("name")}
    out = []
    for t in data.get("installed") or []:
        tool_id = str((t or {}).get("tool_id") or "") if isinstance(t, dict) else ""
        if not all(tool_id.partition("/")):
            continue
        active, known = t.get("active_version"), catalogue.get(tool_id) or {}
        # the catalogue is read on every poll and the list is not: it knows better what an active tool lacks
        source = known if active and known else t
        out.append({"tool_id": tool_id, "title": str(t.get("title") or known.get("title") or tool_id),
                    "summary": str(t.get("summary") or known.get("summary") or ""), "active": active,
                    "versions": sorted(map(str, t.get("versions") or []), key=number, reverse=True),
                    "engine": t.get("engine") or known.get("engine"), "reason": source.get("unavailable_reason"),
                    "settings": bool(t.get("has_settings")),
                    "removable": "has_settings" in t,      # a server that does not tell it cannot remove either
                    "llm": models.get(tool_id)})
    names = [r["title"] for r in out]
    for r in out:
        r["twin"] = names.count(r["title"]) > 1     # two packages of one name are told apart by their ids
    return sorted(out, key=lambda r: (r["title"].lower(), r["tool_id"]))


def shape(data):
    """What decides which widgets the page has; the reasons and the engines are refreshed in place."""
    return ["status" in data, data.get("up"), "installed" in data, "installed" not in data and data.get("installed_error"),
            [{k: v for k, v in r.items() if k != "reason"} for r in rows(data) + pipelines(data)]]


def pipelines(data):
    """The ready pipelines the station declares, by name; one without a form cannot be started here."""
    found = [{"template_id": str(t["template_id"]), "title": str(t.get("title") or t["template_id"]),
              "summary": str(t.get("summary") or ""), "engines": t.get("engines") or [], "schema": t["input_schema"],
              "reason": None if t.get("available") else str(t.get("unavailable_reason") or "?")}
             for t in data.get("ready") or [] if isinstance(t, dict) and t.get("template_id")
             and isinstance(t.get("input_schema"), dict)]
    return sorted(found, key=lambda t: (t["title"].lower(), t["template_id"]))


def path_of(station, tool_id, verb=""):
    ns, _, name = tool_id.partition("/")
    return f"/admin/tools/{station.quote_id(ns)}/{station.quote_id(name)}" + (f"/{verb}" if verb else "")


def build(station, page):
    Gtk, Adw = station.Gtk, station.Adw
    put = station.named(station.button("Install tool\u2026", lambda: choose(station), "suggested-action"), "go:install")
    known = station.data.get("up") and "installed" in station.data
    frame.start(station, page, "Tools", *([put] if known and rows(station.data) else []))
    if not frame.ready(station, page):
        return
    if "installed" not in station.data:
        if not station.data.get("installed_error"):
            page.append(station.muted("Loading\u2026"))
            return

        def again():
            station.read_soon()
        page.append(station.muted("The list of tools could not be read"))
        retry = station.named(station.button("Try again", again), "go:tools-again")
        retry.set_halign(Gtk.Align.START)
        page.append(retry)
        return
    found = rows(station.data)
    if not found:
        frame.empty(station, page, "applications-utilities-symbolic", "No tool yet",
                    "A tool is a folder with the file verso.json. The official ones are already on this station.", put)
        return
    page.append(station.muted("What devices, programs and models may ask this station to do. "
                              "A tool that is turned off is not offered to them."))
    if ready := pipelines(station.data):
        group = Adw.PreferencesGroup(title=station.tr("Pipelines"), description=station.tr(
            "Several tools one after another: each step takes what the one before it made."))
        for t in ready:
            group.add(pipeline_row(station, t))
        page.append(group)
    for title, part in (("Turned on", [r for r in found if r["active"]]),
                        ("Turned off", [r for r in found if not r["active"]])):
        if part:
            group = Adw.PreferencesGroup(title=station.tr(title))
            for r in part:
                group.add(tool_row(station, r))
            page.append(group)


def pipeline_row(station, t):
    """One ready pipeline: its name, what it does and the way to start it."""
    Gtk, tr, key = station.Gtk, station.tr, t["template_id"]
    row = station.Adw.ActionRow(use_markup=False, title=t["title"])
    warn = Gtk.Image(icon_name="dialog-warning-symbolic")
    warn.add_css_class("warning")
    start = station.named(Gtk.Button(icon_name="media-playback-start-symbolic", valign=Gtk.Align.CENTER,
                                     tooltip_text=tr("New task\u2026")), f"go:pipeline/{key}:start")
    start.add_css_class("flat")
    start.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('New task\u2026')}: {t['title']}"])
    start.connect("clicked", lambda _b: launch.TaskDialog(station, t, t["schema"]))
    row.add_suffix(warn)
    row.add_suffix(start)

    def sync():
        now = next((x for x in pipelines(station.data) if x["template_id"] == key), t)
        lines = [tr("{words}", words=t["summary"])] if t["summary"] else []
        if now["reason"]:
            lines.append(tr("Not available now: {reason}", reason=now["reason"]))
        row.set_subtitle("\n".join(lines))
        warn.set_visible(bool(now["reason"]))
        start.set_sensitive(not now["reason"])
    engines.follow(station, sync)
    return row


def tool_row(station, r):
    """One tool: its name, what it does, the switch; opened, the rest of what can be changed about it."""
    Gtk, Adw, tr = station.Gtk, station.Adw, station.tr
    tool_id, words = r["tool_id"], lambda text: tr("{words}", words=text)     # texts of the station, never a format
    row = Adw.ExpanderRow(use_markup=False, title=r["title"])
    warn = Gtk.Image(icon_name="dialog-warning-symbolic")
    warn.add_css_class("warning")
    switch = Gtk.Switch(valign=Gtk.Align.CENTER, active=bool(r["active"]))
    switch.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('Turned on')}: {r['title']}"])
    station.named(switch, f"go:tool/{tool_id}:on")

    def on_switch(*_):
        if switch.get_active():
            activate(station, r, r["versions"][0] if r["versions"] else "")
        else:
            station.admin_call(path_of(station, tool_id, "deactivate"), "POST",
                               done=tr("{tool} is turned off", tool=r["title"]))
    switch.connect("notify::active", on_switch)
    row.add_suffix(switch)
    start = station.named(Gtk.Button(icon_name="media-playback-start-symbolic", valign=Gtk.Align.CENTER,
                                     tooltip_text=tr("New task\u2026")), f"go:tool/{tool_id}:start")
    start.add_css_class("flat")
    start.connect("clicked", lambda _b: launch.open_form(station, r))
    start.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('New task\u2026')}: {r['title']}"])
    if r["active"]:
        row.add_suffix(start)
    row.add_suffix(warn)         # the last one added stands first

    inside = {}         # what the opened row shows: hundreds of widgets for all tools, so made when it is opened

    def fill():
        if inside:
            return
        if r["llm"] and r["active"]:
            row.add_row(models_row(station, r))
        if r["engine"]:
            inside["engine"] = engine_row(station, r)
            row.add_row(inside["engine"])
        if r["settings"]:
            more = link_row(station, "Settings", lambda: open_settings(station, r))
            more.set_subtitle(tr("Model files and other values of this station"))
            row.add_row(station.named(more, f"go:tool/{tool_id}:settings"))
        inside["version"] = version_row(station, r)
        row.add_row(inside["version"])
        if r["removable"]:
            gone = link_row(station, "Remove from the station", lambda: ask_remove(station, r), engines.REMOVE)
            row.add_row(station.named(gone, f"go:tool/{tool_id}:remove"))

    def sync():
        now = next((x for x in rows(station.data) if x["tool_id"] == tool_id), r)
        about = [tool_id] * r["twin"] + [words(r["summary"])] * bool(r["summary"])
        lines = [" \u00b7 ".join(about)] if about else []
        if now["reason"]:
            lines.append(tr("Not available now: {reason}", reason=str(now["reason"])))
        row.set_subtitle("\n".join(lines))
        warn.set_visible(bool(now["reason"]))
        # a tool just turned on is in the catalogue, and its form with it, from the next poll
        start.set_sensitive(not now["reason"] and launch.schema_of(station.data, tool_id) is not None)
        # closed, a long description is cut; what is wrong is always told whole
        row.set_subtitle_lines(0 if row.get_expanded() or now["reason"] else 2)
        if "engine" in inside:
            tell_engine(station, inside["engine"], r["engine"])

    def on_open(*_):
        (station.tools_open.add if row.get_expanded() else station.tools_open.discard)(tool_id)
        fill()
        sync()
    if tool_id in station.tools_open:
        fill()
        row.set_expanded(True)
    row.connect("notify::expanded", on_open)
    engines.follow(station, sync)
    return row


def choose(station):
    """The folder of a package, from the ones that came with the server; what is chosen is installed."""
    def chosen(dialog, result):
        try:
            folder = dialog.select_folder_finish(result)
        except station.GLib.Error:       # closed without a choice
            return
        if folder is not None and folder.get_path():
            install(station, folder.get_path())
    dialog = station.Gtk.FileDialog(title=station.tr("The folder of the tool"), modal=True,
                                    accept_label=station.tr("Install"))
    if os.path.isdir(PACKAGES):
        dialog.set_initial_folder(station.Gio.File.new_for_path(PACKAGES))
    dialog.select_folder(station.win, None, chosen)


def refusal(said):
    """Why the CLI did not do it: the message of its error, without the warnings before it."""
    last = (said.strip().splitlines() or [""])[-1]
    try:
        return str(json.loads(last)["error"]["message"])[:600]
    except (ValueError, KeyError, TypeError):
        return last[:600]


def install(station, folder):
    """The `verso` CLI packs and sends it: its archive is the one a signature is checked against. The
    tool is not turned on by this, the toast offers it."""
    if station.busy:
        station.alarm("Another action is still running.")
        return
    station.busy = True
    station.note("Installing\u2026")

    def work():
        answer = {}
        try:
            # with no saved profile the CLI takes the server of this machine, the one this window shows
            env = {**{k: v for k, v in os.environ.items() if k != "VERSO_PROFILE"}, "VERSO_CONFIG": "/nonexistent"}
            done = subprocess.run([shutil.which("verso") or "/usr/bin/verso", "--json", "tools", "install", "--", folder],
                                  capture_output=True, text=True, timeout=120, env=env)
            if done.returncode:
                answer = {"error": refusal(done.stderr) or str(done.returncode)}
            else:
                answer = json.loads(done.stdout)
        except (OSError, ValueError, subprocess.SubprocessError) as e:
            answer = {"error": str(e)[:600]}
        station.GLib.idle_add(finish, answer)

    def finish(answer):
        station.busy = None
        station.note("")
        if "error" in answer:
            d = station.Adw.AlertDialog(heading=station.tr("The tool is not installed"), body=str(answer["error"]))
            d.add_response("close", station.tr("Close"))
            d.present(station.win)
            return False
        tool_id, version = str(answer.get("tool_id")), str(answer.get("version"))
        now = next((r for r in rows(station.data) if r["tool_id"] == tool_id), {"tool_id": tool_id, "title": tool_id})
        station.tools_open.add(tool_id)
        words = station.tr("{tool} {v} is installed", tool=now["title"], v=version)
        if now.get("active") == version:       # the same package once more
            station.toast(words)
        else:
            station.toast(words, "Turn on", lambda: activate(station, now, version))
        station.read_soon()
        return False
    threading.Thread(target=work, daemon=True).start()


def ask_remove(station, r):
    tr = station.tr
    station.confirm(tr("All its versions and settings are deleted from this station. Finished tasks and their files stay. "
                       "It can be installed again from its folder."),
                    lambda: station.admin_call(path_of(station, r["tool_id"]), "DELETE",
                                               done=tr("{tool} is removed from the station", tool=r["title"])),
                    True, heading=tr("Remove {tool}?", tool=r["title"]), agree="Remove")


def link_row(station, title, cb, icon="go-next-symbolic"):
    row = station.Adw.ActionRow(title=station.tr(title), use_markup=False, activatable=True)
    row.add_suffix(station.Gtk.Image(icon_name=icon))
    row.connect("activated", lambda _r: cb())
    return row


def activate(station, r, version):
    station.admin_call(path_of(station, r["tool_id"], "activate"), "POST", body={"version": version},
                       done=station.tr("{tool} {v} is turned on", tool=r["title"], v=version))


def models_row(station, r):
    """Whether the models may call it; a choice that differs from the tool's own offers the way back."""
    Gtk, tr, view, path = station.Gtk, station.tr, r["llm"], path_of(station, r["tool_id"], "llm")
    row = station.Adw.SwitchRow(title=tr("Available to models"), use_markup=False, active=bool(view.get("visible")))
    # identifiers are never translated: tr() is given marks no key ever is
    row.set_subtitle(tr("In the chat and over MCP: {name} \u00b7 group {group}", name="\x00N", group="\x00G")
                     .replace("\x00N", str(view["name"])).replace("\x00G", str(view.get("group") or "")))
    station.named(row, f"go:tool/{r['tool_id']}:llm")
    row.connect("notify::active", lambda *_: station.admin_call(
        path, "PATCH", body={"visible": row.get_active()},
        done=tr("Shown to models" if row.get_active() else "Hidden from models")))
    if bool(view.get("visible")) != bool(view.get("default")):
        back = Gtk.Button(icon_name=BACK, valign=Gtk.Align.CENTER, tooltip_text=tr("Back to the tool's default"))
        back.add_css_class("flat")
        back.update_property([Gtk.AccessibleProperty.LABEL], [f"{tr('Reset')}: {r['title']}"])
        back.connect("clicked", lambda _b: station.admin_call(path, "PATCH", body={"visible": None},
                                                              done=tr("Visibility reset")))
        row.add_suffix(back)
    return row


def engine_row(station, r):
    return station.named(link_row(station, "Engine", lambda: station.select("engines")), f"go:tool/{r['tool_id']}:engine")


def tell_engine(station, row, wanted):
    tr, e = station.tr, engines.needed(station.data, wanted)
    row.set_subtitle(f"{engines.name_of(e)} \u00b7 {tr(engines.STATES.get(e.get('state'), 'State unknown'))}" if e
                     else tr("This station has no such engine: {name}", name=str(wanted)))


def version_row(station, r):
    """The version in use, and another one to go to when the station holds several."""
    Gtk, Adw, tr, versions = station.Gtk, station.Adw, station.tr, r["versions"]
    if not r["active"] or len(versions) < 2 or r["active"] not in versions:
        row = Adw.ActionRow(title=tr("Version"), subtitle=r["tool_id"], use_markup=False)
        number_of = station.plain_label(r["active"] or (versions or [""])[0], "muted")
        number_of.set_wrap(False)
        row.add_suffix(number_of)
        return row
    row = Adw.ComboRow(title=tr("Version"), subtitle=r["tool_id"], use_markup=False,
                       model=Gtk.StringList.new(versions), selected=versions.index(r["active"]))
    if r["active"] != versions[0]:
        row.set_subtitle(f"{r['tool_id']} \u00b7 {tr('a newer version is installed: {v}', v=versions[0])}")
    row.connect("notify::selected", lambda *_: activate(station, r, versions[row.get_selected()]))
    return station.named(row, f"go:tool/{r['tool_id']}:version")


def open_settings(station, r):
    if station.busy:
        station.alarm("Another action is still running.")
        return

    def done(code, answer):
        if 200 <= code < 300 and isinstance(answer.get("schema"), dict):
            SettingsDialog(station, r, answer)
        else:
            station.alarm(station.tr("Failed: {error}", error=engines.reason(station, code, answer)))
    engines.request(station, "GET", path_of(station, r["tool_id"], "settings"), None, done)


class SettingsDialog(forms.SchemaForm):
    """The values of this station for one tool, in the form its schema describes. Only what was changed
    is sent; an empty field, or the default typed in, goes back to the default."""

    def __init__(self, station, r, answer):
        super().__init__(station, r["title"])
        self.tool, self.values = r, answer.get("values") or {}
        fields = self.describe(answer["schema"], self.values, True)
        self.fill(r["title"], fields, "Save")
        if answer.get("error"):
            self.refuse(str(answer["error"]))
        self.dialog.present(station.win)

    def send(self):
        station, changed = self.station, {}
        if station.busy:
            self.refuse(station.tr("Another action is still running."))
            return
        for name, (_row, get, _f) in self.rows.items():
            try:
                value = self.read(name, get())
            except ValueError as e:
                self.refuse(f"{name}: {e}")
                return
            if value != self.values.get(name):
                changed[name] = value
        if not changed:
            self.dialog.close()
            return
        self.wait(True)

        def done(code, answer):
            self.wait(False)
            if not 200 <= code < 300:
                self.refuse(engines.reason(station, code, answer))
                return
            self.values = answer.get("values") or {}
            station.read_soon()             # what the tool lacks may have changed
            if answer.get("error"):         # saved, and the tool still cannot run: said here, where it is mended
                self.refuse(str(answer["error"]))
                return
            self.dialog.close()
            station.toast(station.tr("Settings saved"))
        engines.request(station, "PATCH", path_of(station, self.tool["tool_id"], "settings"), {"values": changed}, done)
