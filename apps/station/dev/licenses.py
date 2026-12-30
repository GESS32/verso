#!/usr/bin/env python3
"""License texts of the crates built into the binaries: `cargo tree --prefix none --format '{p}'` in, the texts out.

The same text is written once, under the names of all its crates. Part of dev/deb.sh, runs in the development container.
"""
import collections
import os
import pathlib
import re
import sys

SOURCES = pathlib.Path(os.environ.get("CARGO_HOME", "/usr/local/cargo"), "registry/src")
NAMES = re.compile(r"(licen[cs]e|copying|notice|copyright)", re.I)

texts, without = collections.OrderedDict(), []
for line in sorted({line.strip() for line in sys.stdin} - {""}):   # blank lines divide the packages
    name, version, *rest = line.split()
    if any(part.startswith("(/") for part in rest):   # a crate of this workspace
        continue
    crate = f"{name}-{version.removeprefix('v')}"
    folders = list(SOURCES.glob(f"*/{crate}"))
    if not folders:
        sys.exit(f"licenses.py: the source of {crate} is not in {SOURCES}")
    files = [f for f in sorted(folders[0].iterdir()) if f.is_file() and NAMES.match(f.name)]
    if not files and crate not in without:
        without.append(crate)
    for f in files:
        crates = texts.setdefault(f.read_text(encoding="utf-8", errors="replace").strip(), [])
        if crate not in crates:
            crates.append(crate)

print("License texts of the Rust crates built into Verso Station, Verso CLI, the station driver and the page reader.")
if without:
    print("\nCrates published without a license file; their licenses are named in the copyright file: " + ", ".join(without))
for text, crates in texts.items():
    print(f"\n{'=' * 80}\n{', '.join(crates)}\n{'=' * 80}\n\n{text}")
