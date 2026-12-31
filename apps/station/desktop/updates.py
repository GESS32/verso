#!/usr/bin/python3
"""Check for updates — the button over the version in the sidebar.

The window asks the station: it looks for a new version once a day and, where the administrator has allowed it,
installs it by itself; elsewhere the window gives the command for a terminal."""
import glob
import os
import threading
import time

import link

ROOT = os.path.dirname(os.path.dirname(os.path.realpath(__file__)))
STARTED = time.time()                     # this window runs the code of that moment
COMMAND = "sudo apt update && sudo apt install --only-upgrade verso-station verso-desktop"


def window_is_old():
    """Whether the files of this window changed since it was opened. A package keeps the dates of its files, so what
    counts is when they were put here."""
    files = glob.glob(os.path.join(ROOT, "desktop", "*.py")) + [
        path for folder in link.TEXTS for path in glob.glob(os.path.join(folder, "*.json"))]
    return any(max(os.stat(f).st_mtime, os.stat(f).st_ctime) > STARTED for f in files if "test_" not in f)


# ----- the button -----
def button(station):
    Gtk = station.Gtk
    label = Gtk.Label(wrap=True, justify=Gtk.Justification.CENTER, max_width_chars=16)
    b = Gtk.Button(child=label, valign=Gtk.Align.END, vexpand=True)
    b.add_css_class("station-update")
    b.connect("clicked", lambda _b: press(station))
    station.update_button, station.update_found, station.update_busy, station.update_from = b, None, False, None
    show(station)
    return b


def show(station):
    """The button says what a press does now."""
    b, found = station.update_button, station.update_found
    b.get_child().set_text(station.tr("Checking\u2026" if station.update_busy else
                                      "Update Verso Station" if found else "Check for updates"))
    b.set_sensitive(not station.update_busy)
    (b.add_css_class if found and not station.update_busy else b.remove_css_class)("suggested-action")


def version(station):
    return (station.data.get("status") or {}).get("server_version")


def in_thread(station, work, done):
    """`work` off the GTK thread, then `done` with its answer; a failure is said in a toast."""
    station.update_busy = True
    show(station)

    def back(answer, error):
        station.update_busy = False
        if error is None:
            done(answer)
        else:
            station.toast(station.tr("Failed: {error}", error="{error}").replace("{error}", error[:200]))
        show(station)
        return False

    def run():
        try:
            answer, error = work(), None
        except (OSError, ValueError) as e:
            answer, error = None, str(e)
        station.GLib.idle_add(back, answer, error)
    threading.Thread(target=run, daemon=True).start()


def soon(station, tries=20):
    """press(), once a window that has just been opened has read the version of the server."""
    if version(station) or not tries:
        press(station)
    else:
        station.GLib.timeout_add(250, lambda: soon(station, tries - 1))
    return False


def press(station):
    if station.update_busy:
        return
    now = version(station)
    if not now:
        station.toast("Verso Station is not answering")
        return
    new = station.data["status"].get("update_available")
    if new:
        offer(station, new)
    else:
        station.toast("This window is older than its files: close it and open it again" if window_is_old() else
                      "No new version. The station looks for one once a day")


def follow(station):
    """After every read of the station: a new version is on the button at once, and one being installed is followed
    to its end. The station forgets how it went when it restarts, but then its version is another one."""
    status = station.data.get("status")
    if not status or not hasattr(station, "update_button"):     # no answer: it may be the restart; or no window
        return
    station.update_found = status.get("update_available")
    if station.update_from:
        state = status.get("update") or {}
        if state.get("running"):
            return
        before, station.update_from, station.update_busy = station.update_from, None, False
        if state.get("error"):
            station.toast(station.tr("Failed: {error}", error="{error}").replace("{error}", state["error"][:200]))
        elif state or status.get("server_version") != before:
            station.toast("Updated. Close this window and open it again")
        else:
            station.toast("The station restarted, and its version is the same: see its journal")
    show(station)


def offer(station, new):
    """What is new and how to get it: in one step where that is allowed, else the command to run in a terminal."""
    text = station.tr("Version {version} is out.", version=new["version"]) + "\n\n"
    if new.get("one_step"):
        def install():
            station.update_from = version(station)
            in_thread(station, lambda: station.h["verso_post"]("/station/update", {}), asked)

        def asked(answer):
            code, said = answer
            if code in (200, 202):
                station.update_busy = True      # until follow() sees how it ended
            else:
                station.update_from = None
                station.toast(station.tr("Failed: {error}", error="{error}").replace("{error}", str(said.get("detail") or code)[:200]))
        station.confirm(text + station.tr("The station installs it and restarts when no run is in progress."), install,
                        heading="Update available", agree="Update")
    elif new.get("package_manager") == "apt":
        def copy():
            station.Gdk.Display.get_default().get_clipboard().set(COMMAND)
            station.toast("The command is copied")
        station.confirm(text + station.tr("To install it, run this in a terminal:") + "\n\n" + COMMAND, copy,
                        heading="Update available", agree="Copy the command")
    else:
        station.confirm(text, lambda: station.Gio.AppInfo.launch_default_for_uri(new["url"], None),
                        heading="Update available", agree="Open its page")
