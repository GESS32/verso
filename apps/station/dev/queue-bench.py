#!/usr/bin/env python3
"""What the queue saves on one GPU: the same mixed jobs one at a time and through the queue.

    apps/station/dev/queue-bench.py                        # says what it will do and what it would stop; runs nothing
    apps/station/dev/queue-bench.py --yes --out queue.json # measures; the station must be free for the whole time

One at a time: a job is sent when the result of the one before it is ready, so the engines change as the jobs come.
Queue: the same jobs in the same order are sent at once, as a batch. Both start with every engine stopped, and so with
empty caches of the engines. The first pass, through the queue, is not counted: it brings the files of the models into
the memory of the system. The rounds that follow run both ways, in turns which goes first.

Times are the station's own: from the first job sent to the last result. The engines that ran before are started again at
the end. Needs Python 3.9 and `verso` with a profile that may control the station; works from another computer too.

Jobs of your own: --jobs FILE, a JSON list of {"tool_id": "...", "input": {...}} without files, in the order they come.
Exit codes are those of `verso`: 1 a job failed, 2 wrong arguments, 3 the user must decide or the station is busy.
"""

import argparse
import datetime
import json
import pathlib
import signal
import statistics
import subprocess
import sys
import threading
import time

IMAGES = ["a lighthouse on a cliff in a storm, oil painting", "a red bicycle by a brick wall, morning light",
          "a glass teapot on a wooden table, studio photo"]
QUESTIONS = ["Explain in about 150 words why the sky is blue.", "Explain in about 150 words how a heat pump works.",
             "Explain in about 150 words what a hash table is."]
JOBS = [job for i, (image, question) in enumerate(zip(IMAGES, QUESTIONS)) for job in (
    {"tool_id": "verso/image", "input": {"prompt": image, "width": 704, "height": 704, "seed": i + 1}},
    {"tool_id": "verso/ask", "input": {"prompt": question}})]
GOING = ("queued", "running")
MODES = {"one_by_one": "One at a time", "queue": "In the queue"}


class Stop(Exception):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


def verso(*args, data=None):
    source = {"stdin": subprocess.DEVNULL} if data is None else {"input": json.dumps(data)}
    try:
        done = subprocess.run(["verso", *args, "--json"], capture_output=True, text=True, **source)
    except FileNotFoundError:
        raise Stop(2, "`verso` is not installed or not in PATH") from None
    if done.returncode:
        raise Stop(done.returncode, f"verso {' '.join(args)}: {done.stderr.strip()}")
    return json.loads(done.stdout) if done.stdout.strip() else None


def when(stamp):
    """RFC 3339 in UTC with any number of digits after the point, which Python before 3.11 does not read."""
    whole, _, part = stamp.rstrip("Z").partition(".")
    return datetime.datetime.fromisoformat(whole + "+00:00").timestamp() + float(f"0.{part or 0}")


class Watch(threading.Thread):
    """The sensors and the running engines while a pass goes on."""

    def __init__(self, engines):
        super().__init__(daemon=True)
        self.engines, self.samples, self.over = engines, [], threading.Event()

    def run(self):
        while not self.over.is_set():
            try:
                self.samples.append((time.monotonic(), verso("stats")))
                if len(self.samples) % 3 == 1:
                    for engine in running(verso("station", "status")):
                        self.engines[engine["engine_id"]] = {
                            "title": engine["title"], "kind": engine["kind"], "preset": engine.get("preset"),
                            "version": (engine.get("update") or {}).get("current")}
            except Stop:
                pass   # a reading less; the jobs tell whether the station is gone
            self.over.wait(2)

    def summary(self):
        def known(name):
            return [(at, s[name]) for at, s in self.samples if s.get(name) is not None]

        def energy(name):
            values = known(name)
            if len(values) < 2:
                return None
            joules = sum((b[0] - a[0]) * (a[1] + b[1]) / 2 for a, b in zip(values, values[1:]))
            return round(joules / 3600, 2)

        busy, vram = known("gpu_busy"), known("vram")
        return {"gpu_busy_percent": round(statistics.mean(v for _, v in busy)) if busy else None,
                "vram_peak_bytes": max(v for _, v in vram) if vram else None,
                "gpu_wh": energy("gpu_w"), "cpu_and_gpu_wh": energy("watts")}


def free():
    """Refuse while the station has work: the measurement would stop it, and it would spoil the measurement."""
    runs, station = verso("status")["runs"], verso("station", "status")
    if not station["controllable"]:
        raise Stop(1, "the station has no driver, so nothing can start and stop its engines: see docs/engines.md")
    if runs["queued"] or runs["running"] or station.get("busy"):
        why = f"; {station['busy']}" if station.get("busy") else ""
        raise Stop(3, f"the station is busy: {runs['running']} running, {runs['queued']} queued{why}. "
                      "Try again when it is free")
    return station


def running(station):
    return [e for e in station["engines"] if e["state"] in ("running", "starting")]


def stop_engines(station):
    for engine in running(station):
        verso("station", "stop", engine["engine_id"], "--yes")
    for _ in range(60):
        if not running(verso("station", "status")):
            return
        time.sleep(1)
    raise Stop(1, "an engine does not stop")


def follow(run_id):
    while True:
        run = verso("runs", "view", run_id)
        if run["status"] not in GOING:
            return run
        time.sleep(0.5)


def one_pass(mode, jobs, engines):
    stop_engines(free())
    mine, runs, batch = [], [], None
    watch = Watch(engines)
    watch.start()
    try:
        if mode == "queue":
            batch = verso("batches", "create", "--name", "queue-bench")["batch_id"]
            for job in jobs:
                verso("batches", "add", batch, job["tool_id"], "--input", "-", data=job["input"])
            verso("batches", "start", batch, "--allow-engine-switch")
            mine = [item["run"]["run_id"] for item in verso("batches", "view", batch)["items"]]
            runs = [follow(run_id) for run_id in mine]
        else:
            for job in jobs:
                mine.append(verso("runs", "create", job["tool_id"], "--input", "-", "--allow-engine-switch",
                                  data=job["input"])["run_id"])
                runs.append(follow(mine[-1]))
                if runs[-1]["status"] != "succeeded":
                    break
    except BaseException:
        # Leave nothing in the queue. Those that have ended refuse, which is fine.
        for cancel in [["batches", "cancel", batch]] if batch else [["runs", "cancel", run_id] for run_id in mine]:
            subprocess.run(["verso", *cancel], stdin=subprocess.DEVNULL, capture_output=True)
        raise
    finally:
        watch.over.set()
        watch.join()
    for run in runs:
        if run["status"] != "succeeded":
            raise Stop(1, f"{run['tool_id']} {run['run_id']}: {run['status']}: {json.dumps(run.get('error'))}")
    zero, end = min(when(r["created_at"]) for r in runs), max(when(r["finished_at"]) for r in runs)
    others = [r["run_id"] for r in verso("runs", "list", "--limit", "50")["runs"]
              if r["run_id"] not in mine and zero <= when(r["created_at"]) <= end]
    if others:
        raise Stop(3, f"other jobs came during the measurement: {', '.join(others)}")
    starts = [s for s in verso("switches", "--limit", "50")["switches"]
              if s["kind"] == "start" and s["outcome"] == "ok" and zero <= when(s["at"]) <= end]
    return {"mode": mode, "seconds": round(end - zero, 1), "engine_starts": len(starts),
            "engine_start_seconds": round(sum(s["duration_ms"] for s in starts) / 1000, 1),
            # Counted from the first job sent, also one at a time: that is when the user wanted all of them.
            "mean_seconds_to_result": round(statistics.mean(when(r["finished_at"]) - zero for r in runs), 1),
            **watch.summary(),
            "jobs": [{"tool_id": r["tool_id"], "tool_version": r["tool_version"],
                      "started": round(when(r["started_at"]) - zero, 1),
                      "finished": round(when(r["finished_at"]) - zero, 1)} for r in runs]}


def summary(passes):
    out = {}
    for mode in MODES:
        some = [p for p in passes if p["mode"] == mode]
        out[mode] = {"seconds_min": min(p["seconds"] for p in some), "seconds_max": max(p["seconds"] for p in some)}
        for name in ("seconds", "engine_starts", "engine_start_seconds", "mean_seconds_to_result", "gpu_busy_percent",
                     "gpu_wh", "cpu_and_gpu_wh"):
            values = [p[name] for p in some if p[name] is not None]
            out[mode][name] = round(statistics.median(values), 2) if values else None
    out["times_faster"] = round(out["one_by_one"]["seconds"] / max(out["queue"]["seconds"], 0.1), 2)
    return out


def table(result):
    def cell(value, unit=""):
        return "—" if value is None else f"{value:g}{unit}"
    lines = ["| Order | Time, median (range) | Engine starts | Time to start them | Mean time to a result | GPU energy |",
             "|---|---|---|---|---|---|"]
    for mode, title in MODES.items():
        s = result["summary"][mode]
        lines.append(f"| {title} | {s['seconds']:g} s ({s['seconds_min']:g}–{s['seconds_max']:g}) | "
                     f"{cell(s['engine_starts'])} | {cell(s['engine_start_seconds'], ' s')} | "
                     f"{cell(s['mean_seconds_to_result'], ' s')} | {cell(s['gpu_wh'], ' Wh')} |")
    return "\n".join(lines)


def restore(before):
    """The engines come back as they were, also after a failure."""
    try:
        stop_engines(verso("station", "status"))
        for engine in before:
            preset = ["--preset", engine["preset"]] if engine.get("preset") else []
            verso("station", "start", engine["engine_id"], *preset, "--yes")
    except Stop as error:
        names = ", ".join(e["title"] for e in before) or "none"
        print(f"the engines were not put back, before the measurement ran: {names}. {error}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--yes", action="store_true", help="stop the running engines and measure")
    parser.add_argument("--rounds", type=int, default=3, help="how many times each way, 3 by default")
    parser.add_argument("--jobs", type=pathlib.Path, help="a JSON file with other jobs")
    parser.add_argument("--gpu", help="the name of the GPU, for the report: the station does not tell it")
    parser.add_argument("--out", type=pathlib.Path, help="write everything measured to this JSON file")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be at least 1")
    try:
        jobs = json.loads(args.jobs.read_text()) if args.jobs else JOBS
        if not jobs or not all(isinstance(j["tool_id"], str) and isinstance(j["input"], dict) for j in jobs):
            raise ValueError("expected a list of jobs")
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(f"--jobs: {error!r}")
    if args.out and not args.out.resolve().parent.is_dir():
        parser.error(f"--out: no such folder: {args.out.parent}")

    before = running(free())
    for tool in sorted({job["tool_id"] for job in jobs}):
        verso("tools", "view", tool)   # a missing tool is noticed before anything stops
    print(f"{len(jobs)} jobs: {', '.join(j['tool_id'] for j in jobs)}\n"
          f"{2 * args.rounds + 1} passes; the GPU is taken for all of them\n"
          f"engines running now: {', '.join(e['title'] for e in before) or 'none'}", flush=True)
    if not args.yes:
        raise Stop(3, "Nothing was started. With --yes the running engines are stopped, which cuts off their work, "
                      "and started again at the end")

    signal.signal(signal.SIGTERM, signal.default_int_handler)   # stopped or closed, it still puts the engines back
    signal.signal(signal.SIGHUP, signal.default_int_handler)
    passes, engines, started = [], {}, datetime.datetime.now(datetime.timezone.utc)
    try:
        print("warming up, not counted", flush=True)
        one_pass("queue", jobs, {})
        for number in range(1, args.rounds + 1):
            for mode in list(MODES)[::1 if number % 2 else -1]:
                done = {"round": number, **one_pass(mode, jobs, engines)}
                passes.append(done)
                print(f"round {number}, {MODES[mode].lower()}: {done['seconds']:g} s, "
                      f"{done['engine_starts']} engine starts", flush=True)
    finally:
        restore(before)

    result = {"schema": 1, "measured_at": started.strftime("%Y-%m-%dT%H:%M:%SZ"),
              "verso": verso("status")["server_version"], "gpu": args.gpu,
              "vram_bytes": verso("stats").get("vram_total"), "engines": engines, "jobs": jobs, "rounds": args.rounds,
              "summary": summary(passes), "passes": passes}
    if args.out:
        args.out.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"\n{table(result)}\n\nThe queue is {result['summary']['times_faster']:g} times as fast to the last result.")


if __name__ == "__main__":
    try:
        main()
    except Stop as stop:
        print(stop, file=sys.stderr)
        sys.exit(stop.code)
    except KeyboardInterrupt:
        sys.exit(130)
