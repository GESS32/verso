#!/usr/bin/python3
"""Actions — what the station can do besides its engines: one list per group of actions that exclude
each other, with the current one marked; one list of the rest, the dangerous ones last; and the last
few that ran. The names, the details and the questions are the station's own words, in
the language of the window: they are shown as plain text and never translated here."""
import insights
import page as frame

RECENT = 5          # how many finished actions the page remembers


def recent(rows):
    """The newest actions that ran, however they ended. A refusal ran nothing, so it is no entry."""
    return [r for r in rows if r.get("kind") == "action" and r.get("outcome") != "refused"][:RECENT]


def arranged(actions):
    """`(groups, single, dangerous)`: the groups in the order of their first action."""
    groups, single, dangerous = {}, [], []
    for a in actions:
        if a.get("group"):
            groups.setdefault(a["group"], []).append(a)
        else:
            (dangerous if a.get("danger") else single).append(a)
    return groups, single, dangerous


def title_of(action):
    return str(action.get("title") or action.get("action_id") or "?")


def detail_of(action):
    """What the action does; a station that gives no detail still says what it would ask."""
    return str(action.get("detail") or action.get("confirm") or "").strip()


def build(station, page):
    Gtk = station.Gtk
    st = station.data.get("station") or {}
    frame.start(station, page, "Actions")
    if not frame.ready(station, page):
        return
    if station.data.get("station") is None:
        page.append(station.muted("The station cannot tell about its engines"))
        return
    actions = [a for a in st.get("actions") or [] if a.get("action_id")]
    if not actions:
        frame.empty(station, page, "media-playback-start-symbolic", "Nothing here.")
        return
    busy = str(st.get("busy") or "")
    if busy:
        page.append(station.plain_label(station.tr("The station is busy: {reason}", reason=busy), "muted"))
    free = not busy and station.acting is None

    def button(action, text, *classes):
        """The button of one action: it carries the spinner while that action runs, and no other
        can be pressed meanwhile."""
        inside = Gtk.Box(spacing=8, halign=Gtk.Align.CENTER)
        if station.acting == action["action_id"]:
            inside.append(station.Adw.Spinner())
        lab = Gtk.Label(label=text, ellipsize=station.Pango.EllipsizeMode.END)
        inside.append(lab)
        b = Gtk.Button(child=inside, valign=Gtk.Align.CENTER, sensitive=free)
        b.set_tooltip_text(title_of(action))
        b.update_property([Gtk.AccessibleProperty.LABEL], [f"{text}: {title_of(action)}"])
        for c in classes:
            b.add_css_class(c)
        b.connect("clicked", lambda _b: station.station_action(action))
        return b

    groups, single, dangerous = arranged(actions)
    names = {g.get("group_id"): g.get("title") for g in st.get("groups") or []}
    for gid, members in groups.items():
        rows = frame.group(station, page, str(names.get(gid) or gid))
        for a in members:
            if a.get("active"):              # it is so already: a mark, not a button
                mark = Gtk.Image(icon_name="object-select-symbolic", tooltip_text=station.tr("Now"))
                mark.add_css_class("station-spark")
                rows.add(frame.row(station, title_of(a), "", mark))
            else:                            # what a press would do
                rows.add(frame.row(station, title_of(a), detail_of(a), button(a, station.tr("Switch"))))
    if single or dangerous:
        rows = frame.group(station, page, station.tr("Station") if groups else "")
        for a in single + dangerous:
            rows.add(frame.row(station, title_of(a), detail_of(a), button(
                a, station.tr("Run"), *(["destructive-action"] if a.get("danger") else []))))

    rows = recent((station.data.get("actions_log") or {}).get("switches") or [])
    if not rows:
        return
    titles = {a["action_id"]: title_of(a) for a in actions}
    done = frame.group(station, page, station.tr("Recent actions"))
    for row in rows:
        done.add(insights.record(station, False, row, titles.get(row.get("target"))))
