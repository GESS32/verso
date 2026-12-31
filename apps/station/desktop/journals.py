"""The journals of the station — requests, readings, engine switches — over a chosen period: Statistics
counts them, Monitoring draws them. They are read on their own, not with everything else poll() asks."""
import datetime
import json
import threading
import time
import urllib.parse

import monitoring

AGAIN = 60.0   # seconds between two reads of the journals, while their page is open
PERIODS = (("24 hours", 24 * 3600), ("7 days", 7 * 24 * 3600), ("30 days", 30 * 24 * 3600))
PAGE_ROWS = 200     # what one page of a journal answers — the most the server takes
PAGES_CAP = 250     # pages walked per journal, then the period is cut short: a month of readings, one a minute, fits
LOG = 10            # rows of the log at first, and how many more each time
CLEAR_WAIT = 200    # milliseconds between two looks at whether the setting has gone


def period_seconds(name):
    """The span the statistics page asks for, in seconds; anything unknown is the shortest."""
    return dict(PERIODS).get(name, PERIODS[0][1])


def since_of(seconds):
    """`since` of a period, RFC 3339 in UTC — the only form the journals take."""
    moment = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(seconds=seconds)
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def walk(fetch, path, key, since):
    """One journal over a whole period, pure so it is tested without GTK or network: `fetch` takes a
    path and answers a dict, the pages are walked with `next_cursor` and merged into the shape the
    page reads. The cap keeps a busy journal from going on forever, and `truncated` then says the
    period was cut short. A failing `fetch`, or an answer that is no dict, raises: the caller keeps
    what it already showed rather than draw half a period as the whole of it."""
    rows, cursor, truncated = [], None, False
    for _ in range(PAGES_CAP):
        query = f"{path}?since={since}&limit={PAGE_ROWS}"
        if cursor:
            query += "&cursor=" + urllib.parse.quote(str(cursor), safe="")
        answer = fetch(query)
        if not isinstance(answer, dict):
            raise ValueError("the journal answered nothing usable")
        page = answer.get(key)
        if isinstance(page, list):
            rows += [row for row in page if isinstance(row, dict)]
        cursor = answer.get("next_cursor")
        if not cursor:
            break                       # the window is exhausted
    else:
        truncated = bool(cursor)
    return {key: rows, "truncated": truncated}


READINGS = ("gpu_busy", "cpu", "vram", "watts")


def readings(answer):
    """The performance journal in the few numbers the page shows, `(mean, peak)` of each reading: a
    month of samples is counted once, off the GTK thread, and not kept."""
    rows = answer["samples"]
    out = {"count": len(rows), "since": rows[-1].get("at") if rows else None, "truncated": bool(answer.get("truncated"))}
    for key in READINGS:
        values = [r[key] for r in rows if isinstance(r.get(key), (int, float)) and not isinstance(r[key], bool)]
        out[key] = (sum(values) / len(values), max(values)) if values else None
    return out


# (data key the page reads, the route, the key the answer lists its rows under — /perf answers
# "samples", not "perf", and the two are not the same thing)
JOURNALS = (("requests", "/requests", "requests"), ("perf", "/perf", "samples"),
            ("switches", "/switches", "switches"))


class Journals:
    """The period of Statistics, the span of Monitoring, and one read for whichever of them is open. It
    is `station.journals`; both choices are kept for this session only."""

    def __init__(self, station):
        self.station = station
        self.period, self.span = PERIODS[0][0], "1 hour"
        self.by, self.only, self.shown = "model", "all", LOG       # Statistics: the split, the filter, the rows of the log
        self.asked = None           # (page, period) under way, see read()
        self.last, self.at = None, 0.0      # the one that was answered, and when

    def read(self, fresh=False):
        """The journals of the open page. An answer to a choice that is not the last one is dropped. A
        whole period is much to walk, so it is read again after AGAIN seconds, or `fresh`: at once."""
        view = self.station.selected
        if view not in ("statistics", "monitoring") or not getattr(self.station, "GLib", None):
            return
        want = (view, self.period if view == "statistics" else self.span)
        if want == self.asked or (want == self.last and not fresh and time.monotonic() - self.at < AGAIN):
            return
        self.asked = want
        h = self.station.h

        def work():
            got = {}
            try:
                got = self.counted(h, want[1]) if view == "statistics" else self.drawn(h, want[1])
            finally:
                self.station.GLib.idle_add(done, got)

        def done(got):
            if self.asked is want:
                self.asked, self.last, self.at = None, want, time.monotonic()
                self.station.data.update(got)       # what did not answer keeps what it showed
                self.station.render()
                self.station.refresh_live()
            return False

        threading.Thread(target=work, daemon=True).start()

    def counted(self, h, period):
        """The three journals, and what this machine records at all: the cards say it when it is off."""
        got, since = {"journals_for": period}, since_of(period_seconds(period))
        failed = []
        try:
            with h["verso_open"]("/admin/history", admin=True, timeout=4) as r:
                got["history"] = json.load(r)
        except Exception:
            pass
        for key, path, rows in JOURNALS:
            try:
                answer = walk(h["verso"], path, rows, since)
                got[key] = readings(answer) if key == "perf" else answer
            except Exception:
                failed.append(key)      # said on the page: old numbers are not passed for new ones
        got["journals_failed"] = failed
        if len(failed) < len(JOURNALS):
            got["journals_at"] = time.time()
        return got

    def drawn(self, h, span):
        since = since_of(dict(monitoring.SPANS)[span])
        try:
            return {"trend": monitoring.trend(walk(h["verso"], "/perf", "samples", since)["samples"],
                                              walk(h["verso"], "/switches", "switches", since)["switches"])}
        except Exception:
            return {}               # our own readings alone

    def set_period(self, name):
        """The page is drawn for the new period at once, without the numbers of the other one."""
        if name not in dict(PERIODS) or name == self.period:
            return
        self.period, self.shown = name, LOG
        self.forget()
        self.station.render()
        self.read()

    def choose(self, **what):
        """Another split or filter of what is already read."""
        for name, value in what.items():
            setattr(self, name, value)
        self.station.render()

    def forget(self):
        """What was read is no longer so: nothing of it is shown, and the next read is not put off."""
        self.last = None
        for key in ("journals_for", "journals_at", "journals_failed", *(j[0] for j in JOURNALS)):
            self.station.data.pop(key, None)

    def clear(self, key):
        """Delete what a journal just turned off already holds. The setting goes first, or a new row
        could follow the deletion; when the station refused it, the journal is still on and is kept."""
        st = self.station

        def cleared(answer):
            self.forget()
            return st.tr("Records deleted: {count}", count=(answer.get("deleted") or {}).get(key, 0))

        def send():
            if st.busy or "history" in st.saving:
                return True
            if (st.policy("history") or {}).get(key) is False:
                st.admin_call("/admin/history/clear", "POST", body={"journals": [key]}, done=cleared)
            return False
        st.GLib.timeout_add(CLEAR_WAIT, send)

    def set_span(self, name):
        """Redrawn in place with what is here, then the journals are read."""
        if name == self.span:
            return
        self.span = name
        self.station.refresh_live()
        self.read()
