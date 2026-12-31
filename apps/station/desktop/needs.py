"""What a person sees where the window cannot open: a page that says why, that the station itself works, and where to
go from there, and never a traceback. Plain GTK 4, because it is libadwaita that is too old here."""
import platform
import sys
import urllib.parse

from link import tr

ADW = (1, 7)        # WrapBox and ToggleGroup; Ubuntu 26.04 has 1.9, 24.04 has 1.5 (docs/window.md)
GUIDE = "https://github.com/GESS32/verso/blob/main/docs/cli.md"
ASK = "https://github.com/GESS32/verso/issues/new?"


def met():
    """Whether this system has what the window is built with."""
    try:
        import gi
        gi.require_version("Gtk", "4.0")
        gi.require_version("Adw", "1")
        from gi.repository import Adw
    except (ImportError, ValueError):
        return False
    return (Adw.get_major_version(), Adw.get_minor_version()) >= ADW


def system():
    try:
        return platform.freedesktop_os_release()["PRETTY_NAME"]
    except (OSError, KeyError):
        return "Linux"


def words(name):
    """The heading and what is said under it."""
    return tr("The Verso Station window needs Ubuntu 26.04 or newer"), [
        tr("This is {system}. It does not have libadwaita 1.7, the system library the window is built with.", system=name),
        tr("The station itself works here: use the verso command, or connect another device.")]


def request(name):
    """A new issue with its title filled in; nothing is sent until the person sends it."""
    return ASK + urllib.parse.urlencode({"title": f"Station window for {name}"})


def page(name, open_link):
    from gi.repository import Gtk
    title, texts = words(name)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, valign=Gtk.Align.CENTER, margin_top=32,
                  margin_bottom=32, margin_start=32, margin_end=32)
    box.append(Gtk.Image(icon_name="verso", pixel_size=96, margin_bottom=12))
    for text, css in ((title, "title-2"), *((t, "body") for t in texts)):
        label = Gtk.Label(label=text, wrap=True, justify=Gtk.Justification.CENTER, max_width_chars=48)
        label.add_css_class(css)
        box.append(label)
    acts = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, halign=Gtk.Align.CENTER, margin_top=12)
    for text, link, css in ((tr("How to use the verso command"), GUIDE, "suggested-action"),
                            (tr("Ask for this system to be supported"), request(name), "flat")):
        b = Gtk.Button(label=text)
        b.add_css_class(css)
        b.connect("clicked", lambda _b, link=link: open_link(link))
        acts.append(b)
    box.append(acts)
    return box


def explain(app_id, icons):
    """The page in a window of its own; in a terminal the same words, and all there is without a screen."""
    name = system()
    title, texts = words(name)
    print("\n".join([title + ".", *texts, GUIDE]), file=sys.stderr)
    try:
        import gi
        gi.require_version("Gtk", "4.0")
        from gi.repository import Gdk, Gio, Gtk
    except (ImportError, ValueError):
        return
    Gtk.init_check()
    if Gdk.Display.get_default() is None:
        return
    try:
        gi.require_version("Adw", "1")
        from gi.repository import Adw
        Adw.init()          # an old one still brings the look and the dark scheme of the system
    except (ImportError, ValueError):
        pass
    app = Gtk.Application(application_id=app_id)

    def show(_app):
        win = app.get_active_window()
        if win is None:
            Gtk.IconTheme.get_for_display(Gdk.Display.get_default()).add_search_path(icons)
            win = Gtk.ApplicationWindow(application=app, title="Verso Station", icon_name="verso", default_width=560,
                                        child=page(name, lambda link: Gio.AppInfo.launch_default_for_uri(link, None)))
        win.present()
    app.connect("activate", show)
    app.run(None)
