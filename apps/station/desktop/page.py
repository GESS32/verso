"""The frame every page shares: the heading in one place whatever the page and the width of the window,
the cards under it in as many columns as fit, the rows of a list in one, and the words for what is not
there. A page keeps to its left edge, so nothing jumps when another one is opened."""
HEAD = 34           # the height of a button: a heading with one beside it stands where it does without
GAP = 12
NARROW = 400        # a column of cards or settings is never narrower: at the usual window there is one
_columns = None


def number(station, value, digits=0):
    """A number as the language of the window writes it: 1 234,5 in Russian, 1,234.5 in English. Every
    page tells its numbers with this one."""
    if value is None:
        return "\u2014"
    text = f"{value:,.{digits}f}"
    return text.replace(",", "\u202f").replace(".", ",") if station.language == "ru" else text


def count(width, cards, most, even=False):
    """How many columns the width holds: no more than there are cards, so no column stays empty; in
    even rows four cards are two and two, not three and one."""
    n = max(1, min(most, cards, (width + GAP) // (NARROW + GAP)))
    return n - 1 if even and n > 2 and cards % n == 1 and cards % (n - 1) == 0 else n


def columns_class():
    """Cards dealt to the columns in turn, so a card that grows never moves another to a new column.
    `even`: the cards of one row are of one height; else each column is packed on its own."""
    global _columns
    if _columns is None:
        from gi.repository import Gdk, Gtk

        class ColumnsLayout(Gtk.LayoutManager):
            __gtype_name__ = "StationColumns"
            most, even = 3, False

            def plan(self, widget, width):
                """[(the card, its place)] and the height of it all."""
                kids, child = [], widget.get_first_child()
                while child is not None:
                    if child.should_layout():
                        kids.append(child)
                    child = child.get_next_sibling()
                n = count(width, len(kids), self.most, self.even)
                cell = (width - (n - 1) * GAP) // n
                tall = [k.measure(Gtk.Orientation.VERTICAL, cell)[1] for k in kids]
                down, out = [0] * n, []
                for i, (kid, h) in enumerate(zip(kids, tall)):
                    if self.even:
                        h = max(tall[i - i % n:i - i % n + n])
                    out.append((kid, i % n * (cell + GAP), down[i % n], cell, h))
                    down[i % n] += h + GAP
                return out, max(0, max(down) - GAP)

            def do_get_request_mode(self, _widget):
                return Gtk.SizeRequestMode.HEIGHT_FOR_WIDTH

            def do_measure(self, widget, orientation, for_size):
                if orientation == Gtk.Orientation.VERTICAL:
                    high = self.plan(widget, for_size if for_size > 0 else NARROW)[1]
                    return high, high, -1, -1
                least, child = 0, widget.get_first_child()
                while child is not None:
                    if child.should_layout():
                        least = max(least, child.measure(orientation, -1)[0])
                    child = child.get_next_sibling()
                return least, max(least, NARROW), -1, -1

            def do_allocate(self, widget, width, _height, _baseline):
                for kid, x, y, w, h in self.plan(widget, width)[0]:
                    r = Gdk.Rectangle()
                    r.x, r.y, r.width, r.height = x, y, w, h
                    kid.size_allocate(r, -1)
        _columns = ColumnsLayout
    return _columns


def columns(station, box, most=3, even=False):
    """A box whose cards stand side by side where the window is wide enough: for cards of one kind."""
    layout = columns_class()()
    layout.most, layout.even = most, even
    inside = station.Gtk.Box(vexpand=False)     # said aloud: what a card stretches inside stays inside it
    inside.set_layout_manager(layout)
    box.append(inside)
    return inside


def group(station, box, title="", *end, text=""):
    """A list of rows under its heading. The heading and `text` may be the station's own words, so they are
    never markup; the controls `end` go under a heading they have no room beside."""
    Adw, plain = station.Adw, station.GLib.markup_escape_text
    rows = Adw.PreferencesGroup(title="" if end else plain(title), description=plain(text) if text else None)
    if end:
        both = station.Gtk.Box(orientation=station.Gtk.Orientation.VERTICAL, spacing=6)
        head = Adw.WrapBox(child_spacing=12, line_spacing=6, justify=Adw.JustifyMode.SPREAD, justify_last_line=True)
        for w in (station.plain_label(title, "heading"), *end):
            head.append(w)
        both.append(head)
        both.append(rows)
        box.append(both)
    else:
        box.append(rows)
    return rows


def row(station, title, text="", *end):
    """One row of a list: what it is, a word about it, and at its end the values or the controls."""
    line = station.Adw.ActionRow(use_markup=False, title=title, subtitle=text or "")
    for w in end:
        line.add_suffix(w)
    return line


def start(station, box, title, *end, sub=""):
    """The heading, with what is said beside it and the buttons at the right edge of the page."""
    Gtk, Adw = station.Gtk, station.Adw
    words = Gtk.Box(spacing=8)
    words.set_size_request(-1, HEAD)
    for text, css in ((station.tr(title), "title"), (sub, "muted")):
        if text:
            lab = station.plain_label(text, css)
            lab.set_wrap(False)
            words.append(lab)
    top = Adw.WrapBox(child_spacing=12, line_spacing=8, justify=Adw.JustifyMode.SPREAD, justify_last_line=True)
    for w in (words, *end):         # a narrow window puts the buttons under the heading
        top.append(w)
    box.append(top)


def ready(station, box):
    """True when the server answers; else the page says what is going on, the same on every page."""
    if "status" not in station.data:        # nothing was read yet: that is not a silent server
        box.append(station.muted("Loading\u2026"))
        return False
    if not station.data.get("up"):
        station.offline(box)
        return False
    return True


def empty(station, box, icon, title, text="", button=None):
    """A page with nothing on it: what will be here, and the way to it, in the middle of what is left of it."""
    if button is not None:
        button.set_halign(station.Gtk.Align.CENTER)
        button.add_css_class("pill")
    box.append(station.Adw.StatusPage(vexpand=True, icon_name=icon, title=station.tr(title),
                                      description=station.tr(text) if text else None, child=button))
