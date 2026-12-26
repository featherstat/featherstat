#!/usr/bin/env python3
"""Break a `featherstat bench --out file.json` run down by question.

    tools/bench-report.py data/bench.json [min_ms]
"""
import json, sys
from collections import defaultdict

rows = json.load(open(sys.argv[1]))
cut = float(sys.argv[2]) if len(sys.argv) > 2 else 10.0
by = defaultdict(list)
for r in rows:
    if r.get("error") or r["server_ms"] is None:
        continue
    by[(r["class"], r["name"])].append(r)
out = []
for (cls, name), rs in by.items():
    slow = [r for r in rs if r["server_ms"] >= cut]
    ms = sorted(r["server_ms"] for r in rs)
    out.append((len(slow), cls, name, ms[len(ms) // 2], ms[-1], slow))
out.sort(key=lambda x: -x[0])
total = sum(len(v) for v in by.values())
nslow = sum(o[0] for o in out)
print(f"{total} answers, {nslow} at or over {cut} ms ({100 - 100 * nslow / total:.1f}% under)")
for n, cls, name, p50, mx, slow in out:
    if not n:
        continue
    where = defaultdict(list)
    for r in slow:
        where[r["range"]].append(f'{"c" if r["pass"].endswith("cold") else "l"}{r["server_ms"]:.0f}')
    detail = "  ".join(f"{k}[{','.join(v)}]" for k, v in where.items())
    src = sorted({r["source"] for r in slow})
    print(f"{n:3d} slow  {cls:9s} {name:42s} p50 {p50:6.2f} max {mx:8.2f}  {detail}  {src}")
