#!/usr/bin/python3
"""The private networks of the station in Settings — Tailscale and the like, through which devices reach it
away from home. Nothing here knows the name or the id of any one network: what the server lists is all."""


def rows(station):
    """What the station reported, in its order; [] before any answer came."""
    got = station.data.get("networks")
    return [n for n in got.get("networks") or [] if isinstance(n, dict) and n.get("network_id")] \
        if isinstance(got, dict) else []


def shown(station):
    """The ones that get a switch: an installed one, on or off. A missing one has no addresses to show, and
    what it says of itself goes under the group instead."""
    return [n for n in rows(station) if n.get("state") != "missing" or n.get("enabled")]


def subtitle(station, net):
    """What is so now. `detail` comes from a program on the station, so it is shown exactly as it came."""
    detail = str(net.get("detail") or "")
    if detail:
        return detail
    if not net.get("enabled"):
        return station.tr("Off")
    return station.tr("Connected" if net.get("urls") else "The address is not open yet; the station keeps trying")


def note(station, answer, on):
    """The word after the switch: the addresses it answers with, or what the network says of them."""
    net = answer if isinstance(answer, dict) else {}
    name = str(net.get("title") or "")
    if not on:
        return station.tr("Turned off")
    urls = ", ".join(str(u) for u in net.get("urls") or [])
    if urls:
        return station.tr("{name} is on: {urls}", name=name, urls=urls)
    return station.tr("{name} is on: {detail}", name=name, detail=subtitle(station, net))


def _change(station, net, row):
    """A change of the hand, one PATCH. While it goes and when it is refused the open page is drawn again
    from what the server holds, so the switch comes back — as every control of this window does."""
    want = bool(row.get_active())
    if want == bool(net.get("enabled")):
        return            # only a real change: a redraw sets the value from the answer, before any hand
    station.admin_call(f"/admin/networks/{station.quote_id(net['network_id'])}", "PATCH",
                       body={"enabled": want}, done=lambda answer: note(station, answer, want))


def _why(station):
    """Why there is no switch at all: what the missing ones say to install, or what is wrong here."""
    if station.data.get("networks") is None:
        if station.data.get("networks_error"):
            return station.tr("Network settings are not available on this station")
        return station.tr("Loading\u2026")
    words = " ".join(w for w in (str(n.get("detail") or "") for n in rows(station)) if w)
    return station.tr(words) if words else station.tr("This station knows no private networks")


def settings(station, page):
    """The switch of each private network and the addresses its devices are given."""
    Adw = station.Adw
    group = Adw.PreferencesGroup(title=station.tr("Outside your home"))   # the section's own button says "Network"
    group.set_description(station.tr("Devices reach this station through a private network of yours. "
                                     "Off by default; pairing and the key stay the same"))
    page.append(group)
    for net in shown(station):
        row = Adw.SwitchRow(use_markup=False, title=str(net.get("title") or ""), active=bool(net.get("enabled")),
                            subtitle=subtitle(station, net))
        row.connect("notify::active", lambda r, _p, net=net: _change(station, net, r))   # a handler is called with the row first
        group.add(row)
        for url in [str(u) for u in net.get("urls") or []]:
            line = Adw.ActionRow(use_markup=False, title=url, subtitle_selectable=True)
            line.add_suffix(station.button("Copy", lambda url=url: station.copy_text(url), "flat"))
            group.add(line)
        by = [str(u) for u in net.get("by_settings") or []]
        if by:      # said for an off network too: "off" must not promise more than is true
            line = station.muted(station.tr("These addresses are set in server.env (VERSO_LISTEN_HTTPS) and stay open "
                                           "whatever the switch says: {urls}", urls=", ".join(by)))
            line.set_margin_start(12)
            group.add(line)
    if not shown(station):
        page.append(station.muted(_why(station)))
