#!/usr/bin/env python3
"""Run a short Python program in the station sandbox (verso/run-python).

Reads a request JSON on stdin ({"input": {"code": ...}, "files": {"files": [{"path", "name"}]}}),
runs the program in a temporary work directory and prints a result JSON on stdout.
A program that fails is a result too: a model reads its exit code and stderr. In a pipeline ("pipeline_id" in the
request) nobody reads them before the next step, so there the run itself fails.
The program source never goes through the command line.
"""
import hashlib
import json
import os
import resource
import shutil
import signal
import subprocess
import sys
import tempfile

# Resource limits for the program; overridable by environment so the dev scenario can stay fast.
def _limit(name, default):
    try:
        value = int(os.environ.get(name, ""))
    except ValueError:
        return default
    return value

# RLIMIT_AS counts reserved addresses, not used memory: x264 on a processor of 24 threads needs more than 2 GiB of them.
MEMORY_LIMIT = _limit("VERSO_RUN_PYTHON_MEMORY", 4 * 1024 * 1024 * 1024)
CPU_LIMIT = _limit("VERSO_RUN_PYTHON_CPU", 45)                             # RLIMIT_CPU seconds
FILE_LIMIT = _limit("VERSO_RUN_PYTHON_FSIZE", 100 * 1024 * 1024)           # RLIMIT_FSIZE
WALL_TIME = _limit("VERSO_RUN_PYTHON_WALL", 50)                            # seconds before the group is killed
STDOUT_CHARS = 3000
STDERR_CHARS = 1500
MAX_FILES = 20
MAX_BYTES = 200 * 1024 * 1024


def sandbox_ok():
    """True only when /proc/net/dev lists just the loopback interface."""
    try:
        with open("/proc/net/dev") as handle:
            for line in handle:
                if ":" not in line:
                    continue
                name = line.split(":", 1)[0].strip()
                if name and name != "lo":
                    return False
    except OSError:
        return False
    return True


def limits():
    resource.setrlimit(resource.RLIMIT_AS, (MEMORY_LIMIT, MEMORY_LIMIT))
    resource.setrlimit(resource.RLIMIT_CPU, (CPU_LIMIT, CPU_LIMIT))
    resource.setrlimit(resource.RLIMIT_FSIZE, (FILE_LIMIT, FILE_LIMIT))
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


def _cut(data, chars, tail):
    """At most `chars` characters from one end of `data`, plus the number of bytes it leaves out."""
    text = data.decode("utf-8", errors="replace")
    if len(text) > chars:
        text = text[-chars:] if tail else text[:chars]
        return text, len(data) - len(text.encode("utf-8", errors="replace"))
    return text, 0


def read_chars(path, limit, tail=False):
    """Read only bounded windows of bytes (at most 4 per character): the tail, or the head and the tail."""
    try:
        size = os.path.getsize(path)
        window = limit * 4
        if tail:
            spans = [(size - window, window)] if size > window else [(0, window)]
        elif size > window:
            half = window // 2  # the two windows never overlap
            spans = [(0, half), (size - half, half)]
        else:
            spans = [(0, window)]
        chunks = []
        with open(path, "rb") as handle:
            for start, count in spans:
                handle.seek(start)
                chunks.append(handle.read(count))
    except OSError:
        return ""
    if tail:
        text, cut = _cut(chunks[0], limit, True)
        omitted = size - len(chunks[0]) + cut
        if omitted > 0:
            text = "\n... %d bytes left out ...\n" % omitted + text
        return text
    if len(chunks) == 1:
        whole = chunks[0].decode("utf-8", errors="replace")
        if len(whole) <= limit:
            return whole
        head, tail_text = whole[:limit // 2], whole[-(limit - limit // 2):]
        omitted = len(chunks[0]) - len(head.encode("utf-8", errors="replace")) - len(tail_text.encode("utf-8", errors="replace"))
    else:
        head, head_cut = _cut(chunks[0], limit // 2, False)
        tail_text, tail_cut = _cut(chunks[1], limit - limit // 2, True)
        omitted = size - len(chunks[0]) - len(chunks[1]) + head_cut + tail_cut
    if omitted > 0:
        return head + "\n... %d bytes left out ...\n" % omitted + tail_text
    return head + tail_text


def place_inputs(entries, work):
    """Copy the input files into the work directory under their own names; returns {name: sha256}."""
    hashes = {}
    for entry in entries:
        base = os.path.basename(entry.get("name") or entry["path"])
        if base in ("", ".", ".."):
            base = "input"
        stem, ext = os.path.splitext(base)
        name, number = base, 1
        while name in hashes:
            number += 1
            name = "%s-%d%s" % (stem, number, ext)
        target = os.path.join(work, name)
        shutil.copyfile(entry["path"], target)
        hashes[name] = file_hash(target)
    return hashes


def file_hash(path):
    with open(path, "rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def missing_file_note(names):
    """For a model that expects the files of its earlier calls to be there still."""
    there = "had only: %s" % ", ".join(names) if names else "was empty"
    return "The directory %s. Give every file the program reads in `files`, at every call." % there


def failure(value):
    """What went wrong, for the error of the run. The server keeps the end of the text, so the verdict comes last."""
    code = value["exit_code"]
    if value.get("timed_out"):
        verdict = "The program was stopped after %d seconds" % WALL_TIME
    elif code < 0:
        try:
            name = signal.Signals(-code).name
        except ValueError:
            name = "signal %d" % -code
        verdict = "The program was killed by %s" % name
    else:
        verdict = "The program ended with exit code %d" % code
    said = (value.get("stderr") or value.get("stdout") or "").strip()
    return "%s\n%s" % (said, verdict) if said else verdict


def main():
    try:
        request = json.load(sys.stdin)
    except Exception:
        request = {}
    code = request.get("input", {}).get("code", "")
    if not isinstance(code, str) or not code.strip():
        print("run_python needs code", file=sys.stderr)
        sys.exit(1)
    if not sandbox_ok():
        print("run_python works only in the sandbox of the station", file=sys.stderr)
        sys.exit(1)

    work = tempfile.mkdtemp(prefix="run-python-")
    prog_fd, prog_path = tempfile.mkstemp(prefix="run-python-program-", suffix=".py")
    out_fd, out_path = tempfile.mkstemp(prefix="run-python-out-")
    err_fd, err_path = tempfile.mkstemp(prefix="run-python-err-")
    os.close(prog_fd)
    os.close(out_fd)
    os.close(err_fd)
    with open(prog_path, "w", encoding="utf-8") as handle:
        handle.write(code)

    try:
        inputs = place_inputs(request.get("files", {}).get("files") or [], work)
    except OSError:
        print("an input file could not be read", file=sys.stderr)
        sys.exit(1)

    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": work,
        "TMPDIR": work,
        "LANG": "C.UTF-8",
        # Each thread of a program reserves an arena of addresses, which RLIMIT_AS counts.
        "MALLOC_ARENA_MAX": "2",
        "MPLBACKEND": "Agg",
        "MPLCONFIGDIR": os.path.join(work, "mpl"),
    }

    with open(out_path, "wb") as out_file, open(err_path, "wb") as err_file:
        proc = subprocess.Popen(
            [sys.executable, "-I", "-u", prog_path],
            cwd=work,
            stdin=subprocess.DEVNULL,
            stdout=out_file,
            stderr=err_file,
            env=env,
            start_new_session=True,
            preexec_fn=limits,
        )

    timed_out = False
    try:
        proc.wait(timeout=WALL_TIME)
    except subprocess.TimeoutExpired:
        timed_out = True
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except OSError:
        pass
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass
    exit_code = proc.returncode
    if exit_code is None:  # the kill did not take effect in time either
        exit_code = -int(signal.SIGKILL)

    value = {"exit_code": exit_code}
    stdout_text = read_chars(out_path, STDOUT_CHARS)
    if stdout_text:
        value["stdout"] = stdout_text
    stderr_text = read_chars(err_path, STDERR_CHARS, tail=True)
    if stderr_text:
        value["stderr"] = stderr_text.replace(work, ".").replace(prog_path, "program.py")
    if timed_out:
        value["timed_out"] = True
    notes = []
    if exit_code != 0 and "FileNotFoundError" in stderr_text:
        notes.append(missing_file_note(sorted(inputs)))

    output_dir = sys.argv[1] if len(sys.argv) > 1 else "."
    try:
        os.makedirs(output_dir, exist_ok=True)
    except OSError:
        pass
    candidates, empty = [], []
    try:
        for name in sorted(os.listdir(work)):
            path = os.path.join(work, name)
            if os.path.islink(path) or not os.path.isfile(path):
                continue
            try:
                # An empty file is what a failed encoder leaves behind, and nothing to give to the user.
                if os.path.getsize(path) == 0:
                    empty.append(name)
                    continue
                if name in inputs and file_hash(path) == inputs[name]:
                    continue
            except OSError:
                pass
            candidates.append(path)
    except OSError:
        pass
    moved = 0
    total = 0
    for path in candidates[:MAX_FILES]:
        size = os.path.getsize(path)
        if total + size > MAX_BYTES:
            continue
        try:
            shutil.move(path, os.path.join(output_dir, os.path.basename(path)))
        except OSError:
            continue
        total += size
        moved += 1
    left = len(candidates) - moved
    if left > 0:
        notes.append("%d file(s) left out of the result" % left)
    if empty:
        notes.append("Empty files are left out of the result: %s" % ", ".join(empty[:MAX_FILES]))
    if notes:
        value["note"] = " ".join(notes)

    for path in (prog_path, out_path, err_path):
        try:
            os.unlink(path)
        except OSError:
            pass
    shutil.rmtree(work, ignore_errors=True)

    if request.get("pipeline_id") and (exit_code != 0 or timed_out):
        sys.exit(failure(value))
    print(json.dumps({"verso": "result", "value": value}))


if __name__ == "__main__":
    main()
