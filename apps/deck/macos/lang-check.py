#!/usr/bin/env python3
"""Code, comments and program output in apps/deck/macos/ and shared/ are English (see the language section of the root AGENTS.md).

Other languages live only in *.lproj and docs (*.md, docs/); a line of such data carries the marker "cyrillic-ok".
Run by `build-app.sh --check`.
"""
import pathlib
import re
import sys

DECK = pathlib.Path(__file__).resolve().parent
REPO = next(p for p in DECK.parents if (p / "shared/api").is_dir())
CODE = {".swift", ".py", ".sh", ".json", ".plist", ".js", ".css", ".html", ""}
SKIP_DIRS = {"docs"}
# the panel states are ru/en fixtures
SKIP_FILES = {DECK / "dev/panel-states.json"}

# Cyrillic, kana and Chinese characters
FOREIGN = re.compile("[\u0400-\u04ff\u3040-\u30ff\u4e00-\u9fff]")

bad = []
for path in sorted([*DECK.rglob("*"), *(REPO / "shared").rglob("*")]):
    rel = path.relative_to(REPO)
    if (not path.is_file() or path.suffix not in CODE or path in SKIP_FILES or SKIP_DIRS & set(rel.parts)
            or any(p.endswith(".lproj") for p in rel.parts)):
        continue
    for number, line in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
        if FOREIGN.search(line) and "cyrillic-ok" not in line:
            bad.append(f"{rel}:{number}: {line.strip()[:100]}")

if bad:
    print("Not English in apps/deck/macos/ or shared/ code (translate it, move UI text to Resources/i18n/*.lproj or mark data 'cyrillic-ok: why'):")
    print("\n".join(bad))
    sys.exit(1)
print("ok")
