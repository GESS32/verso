"""Example of a Verso tool: an ordinary program with arguments. Needs only the standard library."""
import argparse
import collections
import csv
import json
import os
import re


def send(kind, **fields):
    """Report progress or the result to the server as a JSON line on stdout."""
    print(json.dumps({"verso": kind, **fields}), flush=True)


p = argparse.ArgumentParser()
p.add_argument("source")
p.add_argument("target")
p.add_argument("--top", type=int, default=20)
p.add_argument("--ignore-case", action="store_true")
a = p.parse_args()

words, done, total = collections.Counter(), 0, os.path.getsize(a.source)
with open(a.source, encoding="utf-8", errors="replace") as f:
    for line in f:
        done += len(line.encode())
        words.update(re.findall(r"\w+", line.lower() if a.ignore_case else line))
        send("progress", value=done / total, message="counting")

with open(a.target, "w", newline="", encoding="utf-8") as f:
    csv.writer(f).writerows([("word", "count"), *words.most_common(a.top)])
send("result", value={"words": sum(words.values()), "unique": len(words)})
