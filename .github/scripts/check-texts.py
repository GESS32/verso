#!/usr/bin/env python3
"""English is the source of every text; other languages live only in the files of translations (CONTRIBUTING.md).

Fails on Cyrillic, kana and Chinese characters elsewhere; a line of test data carries the mark cyrillic-ok. Warns about
translated documents that are older than their source, when run in a git checkout.
Fails on the name of the product in lower case as well: Verso, Verso CLI; `verso` is the command, in code font.
And on "we" for the makers of Verso: one person makes it and says "I", or the text speaks of Verso and of you.
"""
import fnmatch
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SKIPPED = {".git", "target", "deb", "__pycache__"}
FOREIGN = re.compile("[\u0400-\u04ff\u3040-\u30ff\u4e00-\u9fff]")
TRANSLATIONS = ["*.lproj/*", "apps/station/i18n/*", "apps/station/desktop/i18n/*", "docs/lang/*", "apps/deck/macos/dev/panel-states.json"]
# titles and the like of a tool's manifest hold every language side by side
TRANSLATED_MAPS = re.compile(r'"(?:titles|summaries|group_titles|confirms|descriptions)": \{[^{}]*\}|\{ "en": [^{}]*\}')
LAUNCHER = re.compile(r"^\w+\[(?:ru|zh)\]=.*")   # Name[ru]=… of a .desktop file
LANGUAGE_NAMES = re.compile(r">(?:Русский|简体中文)<")   # cyrillic-ok: the README's links to its translations


def foreign():
    for path in sorted(ROOT.rglob("*")):
        name = path.relative_to(ROOT)
        if not path.is_file() or SKIPPED & set(name.parts) or any(fnmatch.fnmatchcase(name.as_posix(), p) for p in TRANSLATIONS):
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        for number, line in enumerate(text.splitlines(), 1):
            if "cyrillic-ok" not in line and FOREIGN.search(LAUNCHER.sub("", TRANSLATED_MAPS.sub("", LANGUAGE_NAMES.sub("", line)))):
                yield f"{name}:{number}: not English: {line.strip()[:120]}"


# what is not prose: comments, code, addresses, tags (their alt texts stay)
CODE = re.compile(r"<code>.*?</code>|<!--.*?-->|^ *```.*?^ *```|`[^`\n]*`|\]\([^)]*\)|https?://\S+", re.S | re.M)
TAG = re.compile(r"<[^>]*>", re.S)
ALT = re.compile(r'alt="([^"]*)"')
LOWER = re.compile(r"(?<![\w./@:-])verso(?![\w./@:-])")


# "мы" and "наш" with their endings, and the Chinese "we"   # cyrillic-ok
WE = re.compile(r"\b(?:we|us|our|ours|maintainers?)\b|\b(?:мы|нас|нам|нами|наш\w{0,3})\b|我们|咱们", re.I)   # cyrillic-ok


def prose():
    for path in sorted([*ROOT.rglob("*.md"), *ROOT.rglob("llms.txt")]):
        name = path.relative_to(ROOT)
        if SKIPPED & set(name.parts):
            continue
        text = CODE.sub(lambda m: "\n" * m[0].count("\n"), path.read_text(encoding="utf-8"))
        if name.name == "SKILL.md":   # `name: verso` is an identifier
            text = re.sub(r"^name: .*$", "", text, flags=re.M)
        text = TAG.sub(lambda m: " ".join(ALT.findall(m[0])) + "\n" * m[0].count("\n"), text)
        for number, line in enumerate(text.splitlines(), 1):
            if LOWER.search(line):
                yield f"{name}:{number}: the product is Verso, the command is `verso`: {line.strip()[:120]}"
            if WE.search(line):
                yield f"{name}:{number}: one person makes Verso, not \"we\": {line.strip()[:120]}"


def git(*args):
    return subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True).stdout.strip()


def stale():
    if not (ROOT / ".git").exists():
        return
    for path in sorted((ROOT / "docs/lang").rglob("*.md")):   # README.<language>.md, <language>/<guide>.md
        source = "README.md" if path.name.startswith("README.") else f"docs/{path.name}"
        last = git("log", "-1", "--format=%H", "--", str(path))
        if last and (missed := git("log", "--format=%h", f"{last}..HEAD", "--", source).split()):
            yield f"::warning file={path.relative_to(ROOT)}::{source} has changed since this translation: {', '.join(missed)}"


errors = [*foreign(), *prose()]
print("\n".join([*stale(), *errors]))
sys.exit(1 if errors else 0)
