#!/usr/bin/python3
"""The numbers of this window the user sets on the Settings page: how big a file may be to get a
preview, and from which value a reading on Monitoring is high or critical. Kept in one small JSON
beside the theme; 0 turns a limit off — no previews of that kind, no mark on that reading."""
import json
import os

FILE = "station-limits"
# the hotspot runs hotter than the card itself, so it has a pair of its own
DEFAULTS = {"preview_image": 64, "preview_video": 512,              # MiB
            "gpu_temp_warn": 80, "gpu_temp_bad": 90, "gpu_hot_warn": 95, "gpu_hot_bad": 105,
            "cpu_temp_warn": 80, "cpu_temp_bad": 90,                # °C
            "vram_warn": 95, "vram_bad": 98}                        # % of the card's memory
PREVIEWS = (("Images", "preview_image", 256), ("Video", "preview_video", 4096))
READINGS = (("GPU temperature", "gpu_temp", "°C", 120), ("GPU hotspot", "gpu_hot", "°C", 120),
            ("CPU temperature", "cpu_temp", "°C", 120), ("VRAM", "vram", "%", 100))


def clean(saved):
    """The defaults with every saved number that is one; anything else in the file is ignored."""
    out = dict(DEFAULTS)
    for key, value in (saved if isinstance(saved, dict) else {}).items():
        if key in out and type(value) is int and 0 <= value <= 4096:
            out[key] = value
    return out


def load(folder):
    try:
        with open(os.path.join(folder, FILE), encoding="utf-8") as f:
            return clean(json.load(f))
    except (OSError, ValueError):
        return dict(DEFAULTS)


def save(folder, limits):
    """Written beside the file and moved into place, so no reader ever sees half of it."""
    tmp = os.path.join(folder, FILE + ".tmp")
    try:
        os.makedirs(folder, exist_ok=True)
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(limits, f)
        os.replace(tmp, os.path.join(folder, FILE))
    except OSError:
        pass


def marks(limits, key, total=None):
    """`(high, critical)` of a reading in its own unit, None for one that is off or not known: the
    limits of the memory are percents of `total`."""
    out = []
    for name in ("_warn", "_bad"):
        value = limits.get(key + name)
        if value and key == "vram":
            value = value / 100 * total if total else None
        out.append(value or None)
    return tuple(out)


def level(value, pair):
    """"bad", "warn" or None for a reading against its marks."""
    if value is None:
        return None
    warn, bad = pair
    return "bad" if bad is not None and value >= bad else "warn" if warn is not None and value >= warn else None


def number(station, key, top, step=1):
    """The field of one number; a change is kept at once."""
    Gtk = station.Gtk
    spin = Gtk.SpinButton(adjustment=Gtk.Adjustment(lower=0, upper=top, step_increment=step),
                          valign=Gtk.Align.CENTER, numeric=True, width_chars=4)
    spin.set_value(station.limits[key])
    spin.connect("value-changed", lambda s: station.set_limit(key, s.get_value_as_int()))
    return spin


def group_of(station, page, title, description, fields):
    """A group of numbers, with the way back to the defaults while one of `fields` differs. `fields`
    is filled by the caller afterwards: key -> its field."""
    group = station.Adw.PreferencesGroup(title=station.tr(title), description=station.tr(description))
    back = station.button("Reset", lambda: [f.set_value(DEFAULTS[k]) for k, f in list(fields.items())], "flat")
    back.set_tooltip_text(station.tr("Back to the default numbers"))
    back.set_valign(station.Gtk.Align.CENTER)
    group.set_header_suffix(back)
    page.append(group)

    def sync(*_):
        back.set_visible(any(f.get_value_as_int() != DEFAULTS[k] for k, f in fields.items()))
    return group, sync


def preview_settings(station, page):
    fields = {}
    group, sync = group_of(station, page, "File previews",
                           "The biggest file that gets a preview in Files; 0 means none. "
                           "An opened file is shown whatever its size", fields)
    for title, key, top in PREVIEWS:
        row = station.Adw.ActionRow(title=station.tr("{kind}, MiB", kind=station.tr(title)))
        fields[key] = number(station, key, top, 16)
        fields[key].connect("value-changed", sync)
        row.add_suffix(fields[key])
        group.add(row)
    sync()


def threshold_settings(station, page):
    """Two columns of numbers under their names, each reading with what it is at this moment."""
    Adw, Gtk = station.Adw, station.Gtk
    fields, readings = {}, []
    group, sync = group_of(station, page, "Thresholds",
                           "A reading over its threshold is marked on the Monitoring page; 0 turns one off",
                           fields)
    ends = (("_warn", "High", "station-warn"), ("_bad", "Critical", "station-bad"))
    columns = {end: Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL) for end, _, _ in ends}
    head = Adw.ActionRow(title=station.tr("From"), activatable=False)
    for end, name, css in ends:
        lab = station.label(name)
        lab.set_wrap(False)
        lab.set_xalign(0.5)
        lab.add_css_class(css)
        columns[end].add_widget(lab)
        head.add_suffix(lab)
    group.add(head)
    for title, key, unit, top in READINGS:
        row = Adw.ActionRow(title=f"{station.tr(title)}, {unit}")
        for end, name, _css in ends:
            spin = fields[key + end] = number(station, key + end, top)
            spin.set_tooltip_text(station.tr(name))
            columns[end].add_widget(spin)
            row.add_suffix(spin)
        warn, bad = fields[key + "_warn"], fields[key + "_bad"]
        # critical is never below high: the one that is moved takes the other along
        warn.connect("value-changed", lambda s, o=bad: o.get_value() and s.get_value() > o.get_value()
                     and o.set_value(s.get_value()))
        bad.connect("value-changed", lambda s, o=warn: s.get_value() and s.get_value() < o.get_value()
                    and o.set_value(s.get_value()))
        warn.connect("value-changed", sync)
        bad.connect("value-changed", sync)
        readings.append((row, key, unit))
        group.add(row)
    sync()

    def refresh():
        cur = station.data.get("stats") or {}
        for row, key, unit in readings:
            value = cur.get(key)
            if key == "vram" and value is not None:
                value = value / cur["vram_total"] * 100 if cur.get("vram_total") else None
            row.set_subtitle("" if value is None else station.tr("Now {value}", value=f"{value:.0f} {unit}"))
    refresh()
    station.on_live(refresh)
