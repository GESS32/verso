#!/usr/bin/python3
"""Devices — who may use this station: a row for each paired device with its access level, the
permissions of one in plain words, and pairing a new one with a QR code, all inside the window."""
import calendar
import json
import os
import shutil
import subprocess
import threading
import time
import urllib.error

import link
import page as frame

RUN = "tools.run:"
ANY = RUN + "*"
DENY = "tools.deny:"     # forbidden, and it wins over any tools.run
ALL, EXCEPT, ONLY = 0, 1, 2       # the three things the Tools combo offers
BUILT_IN = {   # the tools the station offers its own models; the names are those of the server (llm.rs)
    "station/read_file": "Read files of tasks",
    "station/station_status": "Station status",
    "station/station_load": "Station load",
    "station/my_runs": "Recent tasks",
    "station/run_status": "Status of one task",
    "station/list_tools": "Tools for pipelines",
    "station/draft_pipeline": "Pipeline drafts",
}
SOME_SAYS = {   # the tools one by one, said the way the mode in hand gives them
    EXCEPT: "It runs every tool except the ones switched off here. Tools installed later are allowed.",
    ONLY: "It does not see the rest. Tools installed later are marked here too.",
}
USE = (ANY, "runs.all", "chat", "stats")      # the "client" role of the server
MANAGE = ("tools.manage", "devices.manage", "station.control")   # and what "admin" adds to it
TRUST = "tools.trust"      # in neither role: only given by hand
GRANTS = {   # a permission: what it is called and what it lets a device do
    "tools.run:*": ("Run any tool", "Pictures, speech, video, 3D: every tool of the station"),
    "runs.all": ("Tasks of every device", "Tasks and files of the others too, whatever tool made them; off: only its own"),
    "chat": ("Chat", "Talk to the models of the station"),
    "stats": ("Statistics", "Load, temperatures and the journals"),
    "tools.manage": ("Add and change tools", "Installs tools; they run isolated from the system"),
    "devices.manage": ("Manage devices", "Connects and removes other devices, up to its own access"),
    "station.control": ("Control the station", "Starts and stops engines, restarts and powers off the computer"),
    TRUST: ("Trust tools without isolation", "Such a tool can do anything your user can on this computer"),
}
LEVELS = {"usual": USE, "full": USE + MANAGE}
LEVEL_TEXT = {   # the level: its name, the same in a row, and what it means
    "usual": ("Usual", "Usual access", "Runs tools, chats, sees all tasks and the load. Does not control the station."),
    "full": ("Full", "Full access", "Everything in Usual, and also engines, tools, devices and power."),
    "custom": ("Custom", "Custom access", "Exactly the permissions that are on below."),
}
NOW = 180      # the server writes the last use down once a minute: up to this many seconds it is "now"
ICONS = (("ipad", "tablet-symbolic"), ("tablet", "tablet-symbolic"), ("iphone", "phone-symbolic"),
         ("phone", "phone-symbolic"), ("pixel", "phone-symbolic"), ("galaxy", "phone-symbolic"),
         ("android", "phone-symbolic"))


# ----- what a device is, without a widget -----
def level_of(grants):
    return next((name for name, want in LEVELS.items() if set(grants) == set(want)), "custom")


def icon_of(name):
    """The server does not know what a device is, so its name is all there is to go by."""
    return next((icon for word, icon in ICONS if word in str(name).lower()), "computer-symbolic")


def seconds(stamp):
    """An API timestamp, UTC, as seconds; None for anything that is not one."""
    try:
        return calendar.timegm(time.strptime(str(stamp)[:19], "%Y-%m-%dT%H:%M:%S"))
    except ValueError:
        return None


def seen(tr, stamp, now):
    """When a device was last here: how long ago for a week, then the date."""
    at = seconds(stamp)
    if at is None:
        return tr("Never used")
    ago = max(0, now - at)
    if ago < NOW:
        return tr("Active now")
    if ago < 3600:
        return tr("Active {n} min ago", n=int(ago // 60))
    if ago < 86400:
        return tr("Active {n} h ago", n=int(ago // 3600))
    if ago < 7 * 86400:
        return tr("Active {n} d ago", n=int(ago // 86400))
    return tr("Last active {date}", date=link.day(time.localtime(at), True))


def name_of(d):
    return str(d.get("name") or d.get("device_id") or "?")


def added_by(devices, d):
    """The devices this one added, and those they added in turn: the station removes them with it."""
    out, ids = [], {d.get("device_id")}
    while more := [x for x in devices if x.get("added_by") in ids and x not in out]:
        out += more
        ids = {x.get("device_id") for x in more}
    return out


def rows(station):
    """What the page says about each device. The page is drawn again when this changes, and not on
    every use of a device, so an open menu is left alone."""
    out, devices = [], (station.data.get("devices") or {}).get("devices") or []
    names = [str(d.get("name") or "") for d in devices]
    for d in devices:
        did, name = str(d.get("device_id") or ""), str(d.get("name") or "")
        level = level_of(d.get("permissions") or [])
        line = [station.tr(LEVEL_TEXT[level][1]), seen(station.tr, d.get("last_used_at"), time.time())]
        made = seconds(d.get("created_at"))
        if made is not None:
            line.append(station.tr("connected {date}", date=link.day(time.localtime(made), True)))
        by = next((x for x in devices if d.get("added_by") and x.get("device_id") == d["added_by"]), None)
        if by is not None:
            line.append(station.tr("added by {name}", name="{name}").replace("{name}", name_of(by)))
        grants = [str(g) for g in d.get("permissions") or []]
        if ANY not in grants and not any(g.endswith("/*") for g in grants):
            line.insert(1, station.tr("tools: {n}", n=sum(g.startswith(RUN) for g in grants)))
        if any(g.startswith(DENY) for g in grants):
            line.insert(1, station.tr("forbidden: {n}", n=sum(g.startswith(DENY) for g in grants)))
        if did and names.count(name) > 1:      # two of one name are told apart
            line.append(station.tr("ID {short}", short=did[-8:]))
        out.append((d, name or did or "?", " · ".join(line)))
    return out


def signature(station):
    return [(d.get("device_id"), d.get("permissions"), *rest) for d, *rest in rows(station)], \
        station.data.get("devices") is None, station.data.get("devices_error")


# ----- the page -----
def build(station, page):
    Gtk, Adw = station.Gtk, station.Adw
    known = rows(station) if station.data.get("devices") is not None else []
    connect = station.button("Connect a device\u2026", station.pair, "suggested-action")
    frame.start(station, page, "Devices", *([connect] if known and station.data.get("up") else []))
    if not frame.ready(station, page):
        return
    if station.data.get("devices") is None:
        error = station.data.get("devices_error")
        page.append(station.muted("The station did not accept the administrator token of this computer."
                                  if error == "denied" else "The administrator token was not found on this computer."
                                  if error == "token" else "Verso Station is not answering"))
        return
    if not known:
        frame.empty(station, page, "phone-symbolic", "No device is paired",
                    "Connect a phone or another computer to run tools and chat with the models of this station.",
                    connect)
        return
    group = Adw.PreferencesGroup()
    for d, name, line in known:
        row = Adw.ActionRow(use_markup=False, title=name, subtitle=line, activatable=True,
                            tooltip_text=station.tr("Permissions"))
        row.add_prefix(Gtk.Image(icon_name=icon_of(name)))
        row.add_suffix(menu(station, d))
        row.connect("activated", lambda _r, d=d: permissions(station, d))
        group.add(row)
    page.append(group)


def menu(station, d):
    Gtk = station.Gtk
    inside = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
    pop = Gtk.Popover(child=inside, has_arrow=False)
    for text, cb in (("Permissions", lambda: permissions(station, d)),
                     ("Rename", lambda: station.rename_prompt(d)),
                     ("Copy identifier", lambda: station.copy_text(str(d.get("device_id") or ""))),
                     ("Remove device", lambda: revoke(station, d))):
        b = station.button(text, lambda cb=cb: (pop.popdown(), cb()), "flat")
        b.get_child().set_xalign(0)
        if text == "Remove device":
            b.get_child().add_css_class("error")
        inside.append(b)
    button = Gtk.MenuButton(icon_name="view-more-symbolic", popover=pop, valign=Gtk.Align.CENTER,
                            tooltip_text=station.tr("More actions"))
    button.add_css_class("flat")
    return button


def revoke(station, d):
    """Asked for first, and the question says what is lost and what stays."""
    name = name_of(d)
    text = station.tr("Remove {name} from this station? Its access ends at once and it must "
                      "be paired again before it can connect.", name="{name}").replace("{name}", name)
    text += "\n\n" + station.tr("Its tasks and files stay on the station. Paired again, it is a new device: "
                                "it sees the old ones only with the permission “Tasks of every device”.")
    also = added_by((station.data.get("devices") or {}).get("devices") or [], d)
    if also:
        text += "\n\n" + station.tr("Devices it added are removed with it: {names}.", names="{names}").replace(
            "{names}", ", ".join(map(name_of, also)))
    station.confirm(text, lambda: station.admin_call(f"/admin/devices/{station.quote_id(d.get('device_id'))}",
                                                     "DELETE", done=station.tr("Device removed")),
                    True, heading="Remove device", agree="Remove device")


# ----- the dialogs -----
def dialog(station, title, width=440):
    """A dialog of the window with one scrolled column; returns both."""
    Adw, Gtk = station.Adw, station.Gtk
    column = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14, margin_top=6, margin_bottom=20,
                     margin_start=20, margin_end=20)
    view = Adw.ToolbarView(content=Gtk.ScrolledWindow(child=column, hscrollbar_policy=Gtk.PolicyType.NEVER,
                                                      propagate_natural_height=True))
    head = Adw.HeaderBar()
    view.add_top_bar(head)
    foot = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    view.add_bottom_bar(foot)
    d = Adw.Dialog(title=title, child=view, content_width=width)
    d.head, d.foot = head, foot

    def closed(_d):
        if station.dialog is d:
            station.dialog = None
    d.connect("closed", closed)
    station.dialog = d                # kept while it is open, and only while it is open
    return d, column


def title_of(station, grant):
    """A tool by its title; what is not known here is shown by its id."""
    if grant in GRANTS:
        return station.tr(GRANTS[grant][0])
    for head, words in ((DENY, BUILT_IN), (RUN, {})):
        if not grant.startswith(head):
            continue
        tool = grant[len(head):]
        if head == DENY:
            return station.tr("Not allowed: {tool}", tool="{tool}").replace(
                "{tool}", station.tr(words[tool]) if tool in words else
                next((str(t.get("title") or tool) for t in installed(station) if t.get("tool_id") == tool), tool))
        if tool.endswith("/*"):
            return station.tr("Every tool of {group}", group="{group}").replace("{group}", tool[:-2])
        return next((str(t.get("title") or tool) for t in installed(station) if t.get("tool_id") == tool), tool)
    return grant


def installed(station):
    return [t for t in (station.data.get("tools") or {}).get("tools") or [] if t.get("tool_id")]


def editor(station, column, have, changed, level=None, fold=False):
    """The access of a device: a level, and its permissions as switches, `have` of them on. A scoped or
    unknown one is kept as it is and never widened into a broader one. `fold` keeps the switches out
    of sight until the level is Custom. Returns what reads the choice; `changed` hears of each one."""
    Adw, Gtk = station.Adw, station.Gtk
    switches, built, setting = {}, {}, [False]
    about = station.muted("")
    inside = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14)
    denies = [g for g in have if g.startswith(DENY)]
    # every tool and nothing forbidden, or every tool with something forbidden, or a list on its own
    mode = ONLY if ANY not in have else (EXCEPT if denies else ALL)

    def chosen():
        """The permissions as the dialog shows them: every tool, or the ones marked one by one."""
        plain = [g for g, s in switches.items()
                 if not g.startswith((RUN, DENY)) and s.get_active()]
        off = [g for g, s in switches.items() if g.startswith(DENY) and s.get_active()]
        off += [DENY + tool for tool, s in built.items() if not s.get_active()]
        if which.get_selected() == ONLY:
            return [g for g, s in switches.items() if g.startswith(RUN) and s.get_active()] + off + plain
        if which.get_selected() == ALL:
            return [ANY, *plain]
        # every tool, and only the installed ones switched off here forbidden; a scoped grant is not one
        return [ANY, *(DENY + g[len(RUN):] for g, s in switches.items()
                       if g in about_tool and not s.get_active()), *off, *plain]

    def show(name):
        about.set_text(station.tr(LEVEL_TEXT[name][2]))
        inside.set_visible(not fold or name == "custom")
        changed()

    def pick(name):
        """A level sets its switches; Custom leaves them where they are."""
        if setting[0]:
            return
        setting[0] = True
        for g, s in switches.items():
            if name in LEVELS and not g.startswith((RUN, DENY)):
                s.set_active(g in LEVELS[name])
        if name in LEVELS:
            which.set_selected(ALL)
            some.set_visible(False)
            asks.set_visible(False)
        setting[0] = False
        show(name)

    def flipped(*_):
        if setting[0]:
            return
        if not fold:             # folded away under a finger is worse than a level not named
            setting[0] = True
            levels.set_active_name(level_of(chosen()))
            setting[0] = False
        show(levels.get_active_name())

    level = level or level_of(have)
    levels = station.segments([(n, t[0]) for n, t in LEVEL_TEXT.items()], level, "Access", pick, across=True)
    column.append(levels)
    column.append(about)
    column.append(inside)

    def row_of(g, subtitle, on=None, title=None, tip=None, bag=None):
        row = Adw.SwitchRow(use_markup=False, title=title or title_of(station, g),
                            active=(g in have) if on is None else on,
                            subtitle=subtitle, tooltip_text=tip or g)
        row.connect("notify::active", flipped)
        (switches if bag is None else bag)[g] = row
        return row

    def narrowed(*_):
        """Between All and a list of the tools: while none of them is marked, all are, so that what is
        not wanted is let go; between the two lists the switches stay as they are."""
        if setting[0]:
            return
        mode = which.get_selected()
        setting[0] = True
        tools = [s for g, s in switches.items() if g.startswith(RUN)]
        some.set_visible(mode != ALL)
        asks.set_visible(mode != ALL)
        if mode != ALL:
            some.set_description(station.tr(SOME_SAYS[mode]))
            if not any(s.get_active() for s in tools):
                for g, s in switches.items():
                    if g.startswith(RUN) and not g.endswith("/*"):
                        s.set_active(True)
        setting[0] = False
        flipped()

    def all_or_none():
        tools = [s for g, s in switches.items() if g.startswith(RUN)]
        on = not any(s.get_active() for s in tools)
        setting[0] = True
        for g, s in switches.items():
            if g.startswith(RUN) and not (on and g.endswith("/*")):
                s.set_active(on)
        setting[0] = False
        flipped()

    def allowed(tool):
        """Where `have` leaves the switch of an installed tool, for the mode in hand."""
        return (RUN + tool in have) if mode == ONLY else (DENY + tool not in have)

    use = Adw.PreferencesGroup(title=station.tr("Use the station"))
    which = Adw.ComboRow(title=station.tr("Tools"), subtitle=station.tr("What it can see and run"),
                         model=Gtk.StringList.new([station.tr("All"), station.tr("All except"),
                                                   station.tr("Only chosen")]),
                         selected=mode)
    use.add(which)
    for g in (*USE[1:], *sorted(g for g in have if g not in GRANTS and not g.startswith((RUN, DENY)))):
        use.add(row_of(g, station.tr(GRANTS[g][1]) if g in GRANTS else ""))
    some = Adw.PreferencesGroup(title=station.tr("Chosen tools"), visible=mode != ALL,
                                description=station.tr(SOME_SAYS[mode] if mode != ALL else SOME_SAYS[ONLY]))
    some.set_header_suffix(station.button("All or none", all_or_none, "flat"))
    about_tool = {RUN + t["tool_id"]: str(t.get("summary") or "") for t in installed(station)}
    # what it holds but the station has not installed stays in the list, to be kept or let go; so does
    # a forbidden pattern, and a forbidden tool of a list on its own: they have no switch to go with.
    # A tool of the station itself always has its switch, and is never kept beside it
    kept = [g for g in denies if g[len(DENY):] not in BUILT_IN
            and (mode == ONLY or RUN + g[len(DENY):] not in about_tool)]
    for g in [*about_tool, *sorted(g for g in have if g.startswith(RUN) and g != ANY and g not in about_tool)]:
        row = row_of(g, about_tool.get(g) or g[len(RUN):], on=allowed(g[len(RUN):]))
        row.set_subtitle_lines(2)
        some.add(row)
    for g in kept:
        some.add(row_of(g, g[len(DENY):], on=True))
    # the tools of the station itself are never asked for by a permission: a switch off forbids it
    asks = Adw.PreferencesGroup(title=station.tr("What models may ask"), visible=mode != ALL)
    for tool, words in BUILT_IN.items():
        asks.add(row_of(tool, "", on=DENY + tool not in have, title=station.tr(words), tip=tool, bag=built))
    manage = Adw.PreferencesGroup(title=station.tr("Manage the station"))
    for g in (*MANAGE, TRUST):
        manage.add(row_of(g, station.tr(GRANTS[g][1])))
    for group in (use, some, asks, manage):
        inside.append(group)
    which.connect("notify::selected", narrowed)
    about.set_text(station.tr(LEVEL_TEXT[level][2]))
    inside.set_visible(not fold or level == "custom")
    return chosen, levels.get_active_name


def permissions(station, device):
    """The permissions of one device, filled with exactly what the server reports."""
    have = [str(p) for p in (device.get("permissions") or []) if isinstance(p, str)]
    name = str(device.get("name") or device.get("device_id") or "?")
    d, column = dialog(station, station.tr("Permissions of {name}", name="{name}").replace("{name}", name), 520)
    chosen, _ = editor(station, column, have, lambda: save.set_sensitive(set(chosen()) != held))
    held = set(chosen())

    def done():
        grants = chosen()
        d.close()
        save_permissions(station, device, name, have, grants)

    save = station.button("Save", done, "suggested-action")
    save.set_sensitive(False)
    d.head.set_show_end_title_buttons(False)
    d.head.pack_start(station.button("Cancel", d.close))
    d.head.pack_end(save)
    d.present(station.win)


def save_permissions(station, device, name, have, grants):
    """What was left on is sent as it is. New power over the station is asked for first, with what
    changes; anything else goes at once."""
    send = lambda: station.admin_call(f"/admin/devices/{station.quote_id(device.get('device_id'))}", "PATCH",
                                      body={"permissions": grants}, done=station.tr("Permissions saved"))
    added = [g for g in grants if g not in have]
    if not set(added) & {*MANAGE, TRUST}:
        return send()
    text = station.tr("{name} gets more power over this station.", name="{name}").replace("{name}", name)
    for head, items in (("Added:", added), ("Removed:", [g for g in have if g not in grants])):
        if items:
            text += "\n\n" + "\n".join([station.tr(head), *("• " + title_of(station, g) for g in items)])
    station.confirm(text, send, True, heading="Change permissions?", agree="Allow")


# ----- pairing -----
def qr_matrix(text):
    """The QR code the CLI draws for a terminal, two modules in a character, as rows of booleans
    (True is dark), its quiet zone with it; [] when there is none in the text."""
    half = {" ": (0, 0), "\u2580": (1, 0), "\u2584": (0, 1), "\u2588": (1, 1)}
    lines = [line for line in text.split("\n") if len(line) > 20 and set(line) <= set(half)]
    if not lines or len({len(line) for line in lines}) != 1:
        return []
    light = half[lines[0][0]][0]       # the corner is always the quiet zone
    out = []
    for line in lines:
        for part in (0, 1):
            out.append([half[c][part] != light for c in line])
    size = len(lines[0])
    return out[:size] if len(out) >= size else []


def qr_picture(station, matrix, size=300):
    """Dark on white in both themes, a whole number of pixels to a module: a camera reads it."""
    from gi.repository import Gdk, GLib
    k = max(3, size // len(matrix))
    data = b"".join(b"".join((b"\x00" if dark else b"\xff") * 3 * k for dark in row) * k for row in matrix)
    side = k * len(matrix)
    texture = Gdk.MemoryTexture.new(side, side, Gdk.MemoryFormat.R8G8B8, GLib.Bytes.new(data), side * 3)
    picture = station.Gtk.Image(paintable=texture, pixel_size=side, halign=station.Gtk.Align.CENTER)
    picture.update_property([station.Gtk.AccessibleProperty.LABEL], [station.tr("QR code")])
    picture.set_overflow(station.Gtk.Overflow.HIDDEN)
    picture.add_css_class("station-qr")
    return picture


def request_code(station, name, level, grants):
    """In a thread: the devices there are now, then a one-time code from the `verso` CLI, which also
    draws the QR code. {"error": …} when it did not work."""
    try:
        with station.h["verso_open"]("/admin/devices", admin=True, timeout=5) as r:
            before = {d.get("device_id") for d in json.load(r).get("devices") or []}
        access = ["--role", "admin" if level == "full" else "client"] if level in LEVELS else \
            [x for g in grants for x in ("--allow", g)]
        # with no saved profile the CLI takes the server of this machine, the one this window shows
        env = {k: v for k, v in os.environ.items() if k != "VERSO_PROFILE"}
        env["VERSO_CONFIG"] = "/nonexistent"
        done = subprocess.run([shutil.which("verso") or "/usr/bin/verso", "--json", "devices", "pair", *access, "--", name],
                              capture_output=True, text=True, timeout=20, env=env)
        if done.returncode:
            return {"error": (done.stderr or done.stdout).strip()[-300:] or str(done.returncode)}
        answer = json.loads(done.stdout)
    except (OSError, ValueError, subprocess.SubprocessError, urllib.error.URLError) as e:
        return {"error": str(e)[:300]}
    link = next((w for w in done.stderr.split() if w.startswith("verso://pair?")), "")
    return {**answer, "before": before, "link": link, "qr": qr_matrix(done.stderr)}


def pair(station):
    """Name and access, then the code with its time left, then the device that used it."""
    Adw, Gtk, GLib, tr = station.Adw, station.Gtk, station.GLib, station.tr
    if station.dialog is not None:
        return                      # one dialog at a time: the shortcut works under an open one too
    d, column = dialog(station, tr("Connect a device"))
    column.set_size_request(380, -1)
    d.set_follows_content_size(True)       # the steps are of very different heights
    state = {"name": "", "level": "usual", "grants": list(USE), "open": True}
    d.connect("closed", lambda _d: state.update(open=False))

    def clear():
        for box in (column, d.foot):
            while (child := box.get_first_child()):
                box.remove(child)

    def form(error=""):
        clear()
        state["code"] = None
        entry = Adw.EntryRow(title=tr("Device name"), text=state["name"], max_length=200)
        group = Adw.PreferencesGroup(description=tr("How you will know it in the list, for example “Kitchen iPad”."))
        group.add(entry)
        column.append(group)

        def changed():
            state.update(level=level(), grants=chosen())
            ready()

        def ready(*_):         # a device that may do nothing at all has nothing to connect for
            go.set_sensitive(bool(entry.get_text().strip() and state["grants"]))
        chosen, level = editor(station, column, state["grants"], changed, state["level"], fold=True)
        if error:
            column.append(station.plain_label(tr("Failed: {error}", error="{error}").replace("{error}", error), "error"))
        go = station.button("Create code", lambda: ask(entry, go), "suggested-action")
        for side in ("top", "bottom", "start", "end"):
            getattr(go, f"set_margin_{side}")(12 if side in ("top", "bottom") else 20)
        entry.connect("changed", ready)
        entry.connect("entry-activated", lambda _e: ask(entry, go))
        d.foot.append(go)
        ready()
        entry.grab_focus()

    def ask(entry, go):
        name = entry.get_text().strip()
        if not name or not go.get_sensitive():
            return
        state["name"] = name
        column.set_sensitive(False)
        go.set_sensitive(False)
        go.set_child(Adw.Spinner())

        def work():
            answer = request_code(station, name, state["level"], state["grants"])
            GLib.idle_add(lambda: show(answer) and False)
        threading.Thread(target=work, daemon=True).start()

    def show(answer):
        if not state["open"]:
            return
        column.set_sensitive(True)
        if answer.get("error"):
            form(answer["error"])
            return
        clear()
        state["code"] = answer
        code = str(answer.get("code") or "")
        if answer["qr"]:
            column.append(qr_picture(station, answer["qr"]))
            hint = "Scan it in Verso on the phone, or copy the link and paste it in Verso on a computer."
        elif answer.get("https"):
            hint = "The station does not know its own address: enter the address, the key and the code by hand."
        else:
            hint = "Network access is off on this station: turn a network on in Settings, or set VERSO_LISTEN_HTTPS."
        text = station.muted(hint)
        text.set_justify(Gtk.Justification.CENTER)
        text.set_xalign(0.5)
        column.append(text)
        big = Gtk.Label(label=code, selectable=True, can_focus=False)
        big.add_css_class("station-code")
        column.append(big)
        left = Gtk.Label()
        left.add_css_class("station-muted")
        column.append(left)
        if answer["link"]:
            copy = station.button("Copy link", lambda: (station.copy_text(answer["link"]),
                                                        copy.set_label(tr("Copied"))), "suggested-action")
            column.append(copy)
        https = answer.get("https") or {}
        if https:
            by_hand = Adw.ExpanderRow(title=tr("Enter by hand"))
            for title, value in [*(("Address", u) for u in https.get("urls") or []),
                                 ("Station key", https.get("fingerprint")), ("Code", code)]:
                row = Adw.ActionRow(use_markup=False, title=tr(title), subtitle=str(value or ""),
                                    subtitle_selectable=True)
                row.add_css_class("property")
                by_hand.add_row(row)
            group = Adw.PreferencesGroup()
            group.add(by_hand)
            column.append(group)

        def tick():
            """Every second while this code is on screen: the time left, and whether it was used."""
            if not state["open"] or state["code"] is not answer:
                return False
            new = next((x for x in (station.data.get("devices") or {}).get("devices") or []
                        if x.get("device_id") not in answer["before"] and x.get("name") == answer.get("name")), None)
            if new is not None:
                paired(new)
                return False
            rest = int((seconds(answer.get("expires_at")) or 0) - time.time())
            if rest <= 0:
                expired()
                return False
            left.set_text(tr("Waiting for the device · works once, {time} left", time=f"{rest // 60}:{rest % 60:02d}"))
            return True
        if tick():
            GLib.timeout_add(1000, tick)

    def outcome(icon, title, text, *buttons):
        clear()
        state["code"] = None
        column.append(Gtk.Image(icon_name=icon, pixel_size=72, margin_top=12))
        for line, style in ((title, "title-3"), (text, "muted")):
            label = station.plain_label(line, style)
            label.set_justify(Gtk.Justification.CENTER)
            label.set_xalign(0.5)
            column.append(label)
        for b in buttons:
            column.append(b)

    def expired():
        outcome("document-open-recent-symbolic", tr("The code has expired"),
                tr("Nobody used it in time. Make a new one for the same device."),
                station.button("New code", form, "suggested-action"))

    def paired(new):
        name = str(new.get("name") or "?")
        outcome(icon_of(name), tr("{name} is connected", name="{name}").replace("{name}", name),
                tr(LEVEL_TEXT[level_of(new.get("permissions") or [])][1]),
                station.button("Done", d.close, "suggested-action"))

    form()
    d.present(station.win)
