#!/usr/bin/env python3
"""Time whole dashboards the way a browser loads them: every widget in one request.

    tools/bench-boards.py [--url http://localhost:7701] [--rounds 5] [--ranges 1h,24h,7d,30d]
                          [--warm 2] [--debug]

For each built-in dashboard and time range: forget every cached answer
(POST /api/admin/clear-cache), send all its widgets in one /api/query batch
("cold"), then send the same batch again `--warm` times ("refresh"). Reports
per-widget server time (what each widget shows) and the round trip of the
whole dashboard, cold and on refresh, and — with --debug — how many SQL
statements a cold load runs and how many of them are the same statement asked
by more than one widget.

A quick way to compare settings (`FEATHERSTAT_QUERY_PARALLEL`,
`FEATHERSTAT_SHARE_STATEMENTS`, `--threads`) on one database:
start the server with each and run this. Standard library only.
"""
import argparse, json, os, subprocess, time, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--url", default="http://localhost:7701")
ap.add_argument("--token", default=os.environ.get("FEATHERSTAT_TOKEN"))
ap.add_argument("--rounds", type=int, default=5)
ap.add_argument("--warm", type=int, default=2)
ap.add_argument("--ranges", default="1h,24h,7d,30d")
ap.add_argument("--debug", action="store_true", help="count the SQL statements of a cold load (answers are then not cached: timings of that pass are not reported)")
ap.add_argument("--slow", type=int, default=0, help="list the N slowest cold widgets")
args = ap.parse_args()
H = {"content-type": "application/json", "x-featherstat-csrf": "1", **({"authorization": "Bearer " + args.token} if args.token else {})}
SPAN = {"15m": 900_000, "1h": 3_600_000, "4h": 4 * 3_600_000, "24h": 86_400_000, "2d": 2 * 86_400_000, "7d": 7 * 86_400_000, "30d": 30 * 86_400_000, "90d": 90 * 86_400_000}


def call(path, body=None):
    req = urllib.request.Request(args.url + path, json.dumps(body).encode() if body is not None else None, H, method="POST" if body is not None else "GET")
    return json.load(urllib.request.urlopen(req, timeout=120))


def clean(f):
    # template variables at their default ("*" = no restriction): drop those terms
    return " ".join(t for t in (f or "").split() if "$" not in t)


boards = []
for d in call("/api/dashboards")["dashboards"]:
    doc = call("/api/dashboards/" + d["id"])
    qs = []
    for w in doc.get("widgets", []):
        q = w.get("query") or {}
        if not isinstance(q.get("series"), list):
            continue
        q = json.loads(json.dumps(q))
        q["filter"] = clean(q.get("filter"))
        for sr in q["series"]:
            sr["filter"] = clean(sr.get("filter"))
        q["id"] = w["id"]
        qs.append((w.get("title", ""), q))
    if qs:
        boards.append((d["id"], qs))
tz = call("/api/health").get("tz_offset_min", 0)


def pct(v, p):
    v = sorted(v)
    return v[min(len(v) - 1, int(round((len(v) - 1) * p)))] if v else float("nan")


def line(label, ms, trips):
    under = 100 * sum(1 for x in ms if x < 10) / max(1, len(ms))
    return f"{label:<26} widgets n={len(ms):<5} <10ms {under:5.1f}%  p50 {pct(ms, 0.5):6.2f}  p95 {pct(ms, 0.95):7.2f}  max {max(ms or [0]):7.1f}   | whole dashboard round trip p50 {pct(trips, 0.5):6.1f}  p95 {pct(trips, 0.95):6.1f}  max {max(trips or [0]):6.1f} ms"


load = subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip().split("load averages:")[-1].strip()
print(f"{args.url}: {len(boards)} dashboards, {sum(len(q) for _, q in boards)} widgets; load averages {load}")
cold, warm, cold_trip, warm_trip, slow = {}, {}, {}, {}, []
for rnd in range(args.rounds):
    for rname in args.ranges.split(","):
        for bid, qs in boards:
            call("/api/admin/clear-cache", {})
            for k in range(1 + args.warm):
                now = int(time.time() * 1000)
                body = {"from": now - SPAN[rname], "to": now, "tz_offset_min": tz, "queries": [q for _, q in qs]}
                t0 = time.perf_counter()
                res = call("/api/query", body)["results"]
                trip = (time.perf_counter() - t0) * 1000
                ms = [r["meta"]["ms"] for r in res if "meta" in r]
                (cold if k == 0 else warm).setdefault(rname, []).extend(ms)
                (cold_trip if k == 0 else warm_trip).setdefault(rname, []).append(trip)
                if k == 0:
                    slow += [(r["meta"]["ms"], rname, bid, qs[i][0], r["meta"]["source"]) for i, r in enumerate(res) if "meta" in r]
                else:
                    time.sleep(0.05)
flat = lambda d: [x for v in d.values() for x in v]
print(line("cold (nothing cached)", flat(cold), flat(cold_trip)))
print(line("refresh", flat(warm), flat(warm_trip)))
for rname in args.ranges.split(","):
    print(line(f"  {rname} cold", cold.get(rname, []), cold_trip.get(rname, [])))
if args.slow:
    print("slowest cold widgets:")
    for ms, rname, bid, title, src in sorted(slow, reverse=True)[: args.slow]:
        print(f"  {ms:8.2f} ms  {rname:<4} {bid} / {title}  [{src}]")
if args.debug:
    for rname in args.ranges.split(","):
        total = dup = 0
        for bid, qs in boards:
            now = int(time.time() * 1000)
            res = call("/api/query", {"from": now - SPAN[rname], "to": now, "tz_offset_min": tz, "debug": True, "queries": [q for _, q in qs]})["results"]
            sqls = [st["sql"] for r in res for st in r.get("meta", {}).get("statements", [])]
            total += len(sqls)
            dup += len(sqls) - len(set(sqls))
        print(f"  {rname}: {total} statements for a cold load of all dashboards, {dup} of them repeats of a statement another widget also runs")
