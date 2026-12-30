#!/usr/bin/env python3
"""One video or its sound from a public page, downloaded with yt-dlp (verso/fetch-media).

The sandbox reaches both the internet and the home network, so every byte goes through a small local
proxy that refuses any address which is not a public IPv4 one. yt-dlp is told to use that proxy for
HLS and DASH and to run our own ffmpeg/ffprobe wrappers, so nothing it starts on its own can go
around it. Standard library only: one JSON line on stdout, one short English line on stderr."""
import argparse
import ipaddress
import json
import os
import re
import select
import shutil
import signal
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

WALL_TIME = 280            # the whole run, after which the process group is killed
CONNECT_TIMEOUT = 15
IDLE_TIMEOUT = 90
HELP_TIMEOUT = 15
START = time.monotonic()  # the wall limit counts from the first line of the script
SAFE_PORTS = (80, 443)     # the only ports allowed when private addresses are not allowed
CHUNK = 65536
OPTIONAL_FLAGS = ("--no-cache-dir", "--no-progress", "--no-warnings", "--no-plugin-dirs")
PRINT_TEMPLATE = "after_move:%(title).200B\x1f%(duration)s\x1f%(webpage_url)s\x1f%(extractor)s"
OUTPUT_TEMPLATE = "%(title).120B.%(ext)s"
WRAPPER = """#!/bin/sh
# Nothing here may open a URL: the proxy of this run refuses every private address.
for argument in "$@"; do
  case "$argument" in
    *"://"*) exit 1 ;;
  esac
done
exec "{binary}" "$@"
"""

SECRETS = []  # paths of the sandbox, taken out of any message before it reaches the user


def fail(message):
    """One short English line on stderr, without paths of the sandbox, and exit 1."""
    text = str(message)
    for secret in SECRETS:
        if secret:
            text = text.replace(secret, ".")
    text = " ".join(text.split())
    print((text[:300] or "the download failed"), file=sys.stderr)
    sys.exit(1)


def is_public(address):
    """True only for a global unicast IPv4 address."""
    try:
        ip = ipaddress.ip_address(address)
    except ValueError:
        return False
    return ip.version == 4 and not ip.is_multicast and ip.is_global


class ProxyRefused(Exception):
    """The proxy will not connect; its text is the reason shown to the user."""


class ProxyHandler(socketserver.StreamRequestHandler):
    """Answers CONNECT and absolute-form requests, and only ever talks to an address it has checked."""

    rbufsize = 0  # pump() reads the raw socket, so no byte may rest in a read buffer

    def handle(self):
        try:
            line = self.rfile.readline(8192)
            if not line:
                return
            parts = line.decode("latin-1").split()
            if len(parts) < 2:
                return
            method, target = parts[0].upper(), parts[1]
            headers = self.read_headers()  # for every method, so nothing is left for the tunnel
            if method == "CONNECT":
                self.tunnel(target)
            elif method in ("GET", "HEAD", "POST", "OPTIONS"):
                self.forward(method, target, headers)
        except ProxyRefused as refused:
            self.refuse(refused)
        except (OSError, ValueError):
            pass

    def read_headers(self):
        """The request headers, without Proxy-*, without Connection and without the client's Host."""
        headers = []
        while True:
            raw = self.rfile.readline(8192)
            if not raw or raw in (b"\r\n", b"\n"):
                return headers
            text = raw.decode("latin-1").rstrip("\r\n")
            if ":" not in text:
                continue
            name, value = text.split(":", 1)
            name = name.strip()
            if name.lower() in ("connection", "host") or name.lower().startswith("proxy-"):
                continue
            headers.append((name, value.strip()))

    def check_port(self, port):
        if port <= 0 or port > 65535:
            raise ProxyRefused("the port is not allowed")
        if not self.server.allow_private and port not in SAFE_PORTS:
            raise ProxyRefused("only the ports 80 and 443 are allowed")

    def pick(self, host, port):
        """One IPv4 address of host; the connection later uses it, so no second resolution happens."""
        try:
            infos = socket.getaddrinfo(host, port, socket.AF_INET, socket.SOCK_STREAM)
        except (OSError, UnicodeError):
            raise ProxyRefused("the address cannot be resolved")
        addresses = [info[4][0] for info in infos]
        if not addresses:
            raise ProxyRefused("the address cannot be resolved")
        if not self.server.allow_private:
            for address in addresses:
                if not is_public(address):
                    raise ProxyRefused("the address is not public")
        return addresses[0]

    def refuse(self, refused):
        with self.server.lock:  # the last reason, so a refusal of a later host is not lost
            self.server.refused = str(refused)
        try:
            self.wfile.write(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            self.wfile.flush()
        except OSError:
            pass

    def tunnel(self, target):
        host, _, port_text = target.rpartition(":")
        if not host:
            return
        try:
            port = int(port_text)
        except ValueError:
            return
        address = self.pick(host, port)  # the address first: a private one is the reason to name
        self.check_port(port)
        upstream = socket.create_connection((address, port), CONNECT_TIMEOUT)
        upstream.settimeout(IDLE_TIMEOUT)
        try:
            self.wfile.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
            self.wfile.flush()
        except OSError:
            upstream.close()
            return
        self.pump(upstream)

    def forward(self, method, target, headers):
        """A plain http request in absolute form, sent on in origin form."""
        parts = urllib.parse.urlsplit(target)
        host = parts.hostname
        if parts.scheme not in ("http", "https") or not host:
            return
        port = parts.port or (443 if parts.scheme == "https" else 80)
        address = self.pick(host, port)  # the address first: a private one is the reason to name
        self.check_port(port)
        upstream = socket.create_connection((address, port), CONNECT_TIMEOUT)
        upstream.settimeout(IDLE_TIMEOUT)
        path = parts.path or "/"
        if parts.query:
            path += "?" + parts.query
        host_header = host if port in SAFE_PORTS else "%s:%d" % (host, port)
        lines = ["%s %s HTTP/1.1" % (method, path), "Host: %s" % host_header, "Connection: close"]
        lines += ["%s: %s" % item for item in headers]
        try:
            upstream.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1", "replace"))
        except OSError:
            upstream.close()
            return
        self.pump(upstream)

    def pump(self, upstream):
        """One loop over both sockets, so the idle limit runs from the last byte either way."""
        client = self.request
        other = {upstream: client, client: upstream}
        live = {upstream, client}
        for sock in live:
            sock.settimeout(IDLE_TIMEOUT)
        try:
            while live:
                ready = select.select(list(live), [], [], IDLE_TIMEOUT)[0]
                if not ready:  # nothing moved for the whole idle time
                    return
                for sock in ready:
                    data = sock.recv(CHUNK)
                    if not data:  # this side is done: stop writing to it, go on with the other
                        live.discard(sock)
                        other[sock].shutdown(socket.SHUT_WR)
                    else:
                        other[sock].sendall(data)
        except OSError:
            pass
        finally:
            upstream.close()


class GuardedProxy(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, allow_private):
        self.allow_private = allow_private
        self.refused = ""  # the reason of the last refusal, empty while none happened
        self.lock = threading.Lock()
        super().__init__(("127.0.0.1", 0), ProxyHandler)


def check_url(raw):
    """Only a plain http or https address with a host and no user name or password."""
    try:
        parts = urllib.parse.urlsplit(raw)
        host = parts.hostname
    except ValueError:
        fail("the address is not valid")
    if parts.scheme not in ("http", "https"):
        fail("only http and https addresses are allowed")
    if not host:
        fail("the address has no host")
    if "@" in (parts.netloc or ""):
        fail("the address must not carry a user name or a password")
    return parts


def known_flags(binary):
    """The optional option names this yt-dlp version knows, read from its help once."""
    try:
        done = subprocess.run([binary, "--help"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              timeout=HELP_TIMEOUT)
    except (OSError, subprocess.TimeoutExpired):
        return set()
    text = done.stdout.decode("utf-8", "replace")
    return set(flag for flag in OPTIONAL_FLAGS if flag in text)


def write_wrapper(path, binary):
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(WRAPPER.format(binary=binary))
    os.chmod(path, 0o700)


def run_ytdlp(command, env, home):
    """Run yt-dlp in its own process group and kill the group after the wall limit."""
    out_fd, out_path = tempfile.mkstemp(prefix="fetch-media-out-", dir=home)
    err_fd, err_path = tempfile.mkstemp(prefix="fetch-media-err-", dir=home)
    os.close(out_fd)
    os.close(err_fd)
    timed_out = False
    with open(out_path, "wb") as out_file, open(err_path, "wb") as err_file:
        proc = subprocess.Popen(command, cwd=home, stdin=subprocess.DEVNULL,
                                stdout=out_file, stderr=err_file, env=env, start_new_session=True)
    deadline = START + WALL_TIME  # the --help probe already counts against it
    while proc.poll() is None and time.monotonic() < deadline:
        time.sleep(0.2)
    if proc.poll() is None:
        timed_out = True
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            pass
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass
    return proc.returncode, timed_out, out_path, err_path


def read_tail(path, limit=8192):
    try:
        with open(path, "rb") as handle:
            handle.seek(max(0, os.path.getsize(path) - limit))
            data = handle.read(limit)
    except OSError:
        return ""
    return data.decode("utf-8", "replace")


def last_error(text):
    """The last ERROR: line of yt-dlp, without the prefix and without the extractor tag."""
    found = ""
    for line in text.splitlines():
        line = line.strip()
        if "ERROR:" in line:
            found = line.split("ERROR:", 1)[1].strip()
    found = found.split("; please report this issue on", 1)[0].strip()
    found = re.sub(r"^None:\s*", "", found)
    return re.sub(r"^\[[^\]]*\]\s*", "", found)[:300]


def read_info(path):
    """The title, duration, page and extractor from the machine line on stdout."""
    info = {}
    try:
        with open(path, "rb") as handle:
            text = handle.read(65536).decode("utf-8", "replace")
    except OSError:
        return info
    for line in text.splitlines():
        if "\x1f" not in line:
            continue
        fields = line.split("\x1f")
        if len(fields) >= 4:
            info = {"title": fields[0].strip(), "duration": fields[1].strip(),
                    "webpage_url": fields[2].strip(), "extractor": fields[3].strip()}
    return info


def main():
    parser = argparse.ArgumentParser(description="One video or its sound from a public page")
    parser.add_argument("--url", required=True, help="the page or the direct link")
    parser.add_argument("--kind", choices=("video", "audio"), default="video")
    parser.add_argument("--max-height", type=int, default=1080)
    parser.add_argument("--output", required=True, help="the directory the file goes to")
    parser.add_argument("--allow-private-addresses", action="store_true",
                        help="test copy only: private addresses and any port are allowed")
    args = parser.parse_args()

    parts = check_url(args.url)
    if not 144 <= args.max_height <= 2160:
        fail("max_height must be between 144 and 2160")
    ytdlp = shutil.which("yt-dlp")
    if not ytdlp:
        fail("yt-dlp is not installed")
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        fail("ffmpeg is not installed")

    home = os.getcwd()  # the private home of the sandbox, where the wrappers and the download live
    SECRETS.append(home)
    bin_dir = os.path.join(home, "fetch-media-bin")
    try:
        os.makedirs(bin_dir, exist_ok=True)
        os.chmod(bin_dir, 0o700)
        write_wrapper(os.path.join(bin_dir, "ffmpeg"), ffmpeg)
        write_wrapper(os.path.join(bin_dir, "ffprobe"), shutil.which("ffprobe") or ffmpeg)
    except OSError:
        fail("the working directory cannot be written")
    work = tempfile.mkdtemp(prefix="fetch-media-", dir=home)
    SECRETS.append(work)

    proxy = GuardedProxy(args.allow_private_addresses)
    threading.Thread(target=proxy.serve_forever, daemon=True).start()
    proxy_url = "http://127.0.0.1:%d" % proxy.server_address[1]

    known = known_flags(ytdlp)
    command = [ytdlp, "--ignore-config"]
    command += [flag for flag in OPTIONAL_FLAGS if flag in known]
    command += ["--no-playlist", "--playlist-items", "1", "--no-simulate", "--downloader", "native",
                "--socket-timeout", "15", "--retries", "2", "--max-filesize", "2G",
                "--proxy", proxy_url, "--ffmpeg-location", bin_dir,
                "--print", PRINT_TEMPLATE, "-o", os.path.join(work, OUTPUT_TEMPLATE)]
    if args.kind == "audio":
        command += ["-x", "--audio-format", "m4a", "-f", "bestaudio/best"]
    else:
        height = args.max_height
        command += ["-f", "/".join([
            "bestvideo[height<=?%d][ext=mp4]+bestaudio[ext=m4a]" % height,
            "bestvideo[height<=?%d]+bestaudio" % height,
            "best[height<=?%d][ext=mp4]" % height,
            "best[height<=?%d]" % height,
        ]), "--merge-output-format", "mp4"]
    command += ["--", args.url]

    env = {  # a fresh environment, so no *_proxy variable of the outside can reach yt-dlp
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": home,
        "TMPDIR": work,
        "LANG": "C.UTF-8",
    }

    exit_code, timed_out, out_path, err_path = run_ytdlp(command, env, home)
    try:
        proxy.shutdown()
    except OSError:
        pass
    stderr_text = read_tail(err_path)
    with proxy.lock:
        refusal = proxy.refused

    if timed_out:
        fail("the download took too long")
    if exit_code != 0:
        error = last_error(stderr_text)
        # only on a 403 of yt-dlp: an early refusal of a tracker must not hide a later 404
        if refusal and "403" in error:
            fail(refusal)
        fail(error or "the download failed")

    produced = []
    try:
        for name in os.listdir(work):
            path = os.path.join(work, name)
            if os.path.islink(path) or not os.path.isfile(path):
                continue
            if name.endswith((".part", ".ytmp", ".temp", ".frag")):
                continue
            produced.append((os.path.getsize(path), path))
    except OSError:
        produced = []
    if not produced:
        # yt-dlp names the reason only on its quiet screen, and the size limit is the usual one
        fail("nothing was downloaded: the file may be larger than 2 GB")
    produced.sort()
    source = produced[-1][1]
    try:
        os.makedirs(args.output, exist_ok=True)
        target = os.path.join(args.output, os.path.basename(source))  # the name yt-dlp gave it
        shutil.move(source, target)
    except (OSError, shutil.Error):
        fail("the file cannot be saved")

    info = read_info(out_path)
    duration = None
    try:
        duration = int(float(info.get("duration", "")))
    except ValueError:
        pass
    value = {
        "title": info.get("title") or os.path.splitext(os.path.basename(target))[0],
        "duration": duration,
        "site": info.get("extractor") or parts.hostname,
        "kind": args.kind,
    }

    shutil.rmtree(work, ignore_errors=True)  # the two capture files sit in home and go with it
    print(json.dumps({"verso": "result", "value": value}))


if __name__ == "__main__":
    main()
