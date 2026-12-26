#!/usr/bin/env python3
"""Check the fast paths against the truth.

Asks a running Featherstat a spread of questions twice — once normally
(rollups, first/last-seen tables, caches) and once with `raw_only` (straight
from the raw rows) — and compares the answers.

    tools/verify.py [--url http://localhost:7700] [--live] [--verbose]
    tools/verify.py --url http://localhost:7700 --backdated     # writes test events (site verify-late-…)

Without --live the ranges end a few minutes ago on a quarter-hour edge, so
both answers see the same data and must agree exactly. Percentiles are the
exception: the fast path reads 5%-wide histogram bins and reports the bin of
the sample at that rank, where the raw path interpolates between samples —
they agree closely on busy buckets and can differ on sparse ones, so they are
compared on window totals only, within 8%.
With --backdated it first sends events whose timestamps lie in the past — one
to five days back (days that are closed), a few hours back today, and the last
minutes before midnight — in two waves, the second repeating visitors of the
first, and then asks about that site until the fast answers equal the raw
rows (a closed day that gets late events is recounted about half a minute
after the last of them). Some of those questions are about ranges that start
in the middle of a closed day and end a few minutes ago. Any answer that still differs after --wait seconds
is a failure. The standing questions follow, over data that now includes the
out-of-order events.
With --live the ranges end now; rows arriving between the two calls can move
counts by a hair, so a small tolerance applies.

The standing questions are then asked again limited to one project
(`?project=`) and to one source of it (`?project=&source=`): the project and
source with the most events in the last three days, or --project / --source.
Scoped answers from the rollups must equal scoped answers from the raw rows,
and the scope must select exactly the rows that `site:… origin:…` written out
in a filter selects. --no-scoped skips this.
"""
import argparse, os, json, sys, time, urllib.parse, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--url", default="http://localhost:7700")
ap.add_argument("--token", default=os.environ.get("FEATHERSTAT_TOKEN"), help="an API key (read scope is enough) when the server has accounts; default $FEATHERSTAT_TOKEN")
ap.add_argument("--live", action="store_true")
ap.add_argument("--verbose", action="store_true")
ap.add_argument("--backdated", action="store_true", help="send backdated events to the server (a site of their own) and check that rollups and raw rows agree about them")
ap.add_argument("--wait", type=int, default=240, help="with --backdated: seconds to wait for the late days to be recounted")
ap.add_argument("--project", help="the project (slug or UUID) for the scoped pass; default: the one with the most events")
ap.add_argument("--source", help="the source (slug) of that project for the project+source pass; default: the one with the most events")
ap.add_argument("--no-scoped", action="store_true", help="skip the project- and source-scoped passes")
args = ap.parse_args()
HEADERS = {"content-type": "application/json", **({"authorization": "Bearer " + args.token} if args.token else {})}

MIN, HOUR, DAY = 60_000, 3_600_000, 86_400_000


def s(dataset, agg, field=None, flt="", key="a"):
    return {"key": key, "dataset": dataset, "agg": agg, "field": field, "filter": flt}


PV = "name:pageview"
QUESTIONS = [
    ("pageviews ts", {"shape": "timeseries", "series": [s("events", "count", None, PV)]}),
    ("visitors ts", {"shape": "timeseries", "series": [s("events", "uniq", None, PV)]}),
    ("visitors ts by source", {"shape": "timeseries", "series": [s("events", "uniq", None, PV)], "group_by": ["source"], "limit": 5}),
    ("events ts by name", {"shape": "timeseries", "series": [s("events", "count")], "group_by": ["name"], "limit": 6}),
    ("visitors hourly", {"shape": "timeseries", "interval": HOUR, "series": [s("events", "uniq", None, PV)]}),
    ("visitors daily", {"shape": "timeseries", "interval": DAY, "series": [s("events", "uniq", None, PV)]}),
    ("visitors 15m by device", {"shape": "timeseries", "interval": 15 * MIN, "series": [s("events", "uniq", None, PV)], "group_by": ["device"]}),
    ("visitors", {"shape": "scalar", "series": [s("events", "uniq", None, PV)], "compare": "previous"}),
    ("all visitors", {"shape": "scalar", "series": [s("events", "uniq")]}),
    ("signed-in users", {"shape": "scalar", "series": [s("events", "uniq", "user_id", "user_id:*")], "compare": "previous"}),
    ("signed-in users ts", {"shape": "timeseries", "series": [s("events", "uniq", "user_id", "user_id:*")]}),
    ("signed-in users hourly", {"shape": "timeseries", "interval": HOUR, "series": [s("events", "uniq", "user_id", "user_id:*")]}),
    ("signed-in users daily, one site", {"shape": "timeseries", "interval": DAY, "series": [s("events", "uniq", "user_id", "user_id:* site:demo")]}),
    ("distinct pages viewed", {"shape": "scalar", "series": [s("events", "uniq", "path", PV), s("events", "uniq", "country", "", "b")]}),
    ("pageviews", {"shape": "scalar", "series": [s("events", "count", None, PV)], "compare": "previous"}),
    ("top pages", {"shape": "table", "series": [s("events", "uniq", None, PV), s("events", "count", None, PV, "b")], "group_by": ["path"], "limit": 15}),
    ("sources", {"shape": "table", "series": [s("events", "uniq", None, PV)], "group_by": ["source"]}),
    ("countries", {"shape": "table", "series": [s("events", "uniq", None, PV), s("events", "count", None, PV, "b")], "group_by": ["country"], "limit": 100}),
    ("cities", {"shape": "table", "series": [s("events", "uniq", None, PV)], "group_by": ["city"], "limit": 12}),
    ("india mobile", {"shape": "scalar", "series": [s("events", "uniq", None, "name:pageview country:IN device:mobile"), s("events", "count", None, "name:pageview country:IN device:mobile", "b")]}),
    ("india mobile ts", {"shape": "timeseries", "interval": HOUR, "series": [s("events", "uniq", None, "name:pageview country:IN device:mobile")]}),
    ("report-page wildcard", {"shape": "scalar", "series": [s("events", "count", None, "name:pageview path:/app/reports/*")]}),
    ("searches by scope", {"shape": "table", "series": [s("events", "count", None, "name:search")], "group_by": ["props.scope"], "limit": 40}),
    ("views by kind", {"shape": "table", "series": [s("events", "count", None, "name:report_viewed"), s("events", "uniq", None, "name:report_viewed", "b")], "group_by": ["props.kind"]}),
    ("funnel-report views ts", {"shape": "timeseries", "series": [s("events", "count", None, "name:report_viewed props.kind:funnel")]}),
    ("funnel-report viewers", {"shape": "scalar", "series": [s("events", "uniq", None, "name:report_viewed props.kind:funnel"), s("events", "avg", "value", "name:report_viewed props.kind:funnel", "b")]}),
    ("views by found-via ts", {"shape": "timeseries", "interval": HOUR, "series": [s("events", "uniq", None, "name:report_viewed")], "group_by": ["props.source"]}),
    ("not funnel (raw)", {"shape": "scalar", "series": [s("events", "count", None, "name:report_viewed -props.kind:funnel")]}),
    ("avg report size", {"shape": "timeseries", "series": [s("events", "avg", "value", "name:report_viewed")]}),
    ("max engage", {"shape": "scalar", "series": [s("events", "max", "duration_ms", "name:engage"), s("events", "min", "duration_ms", "name:engage", "b"), s("events", "sum", "duration_ms", "name:engage", "c")]}),
    ("bounce", {"shape": "scalar", "series": [s("sessions", "avg", "bounce"), s("sessions", "count", None, "", "b"), s("sessions", "avg", "duration_ms", "", "c")]}),
    ("sessions by channel", {"shape": "timeseries", "series": [s("sessions", "count")], "group_by": ["channel"]}),
    ("entry pages", {"shape": "table", "series": [s("sessions", "count"), s("sessions", "avg", "bounce", "", "b")], "group_by": ["entry_path"], "limit": 10}),
    ("request rate", {"shape": "timeseries", "series": [s("requests", "rate", None, "kind:http")], "group_by": ["status_class"]}),
    ("latency pcts", {"shape": "timeseries", "series": [s("requests", "p50", "duration_ms", "kind:http"), s("requests", "p95", "duration_ms", "kind:http", "b"), s("requests", "p99", "duration_ms", "kind:http", "c")]}),
    ("p95", {"shape": "scalar", "series": [s("requests", "p95", "duration_ms", "kind:http")]}),
    ("routes", {"shape": "table", "series": [s("requests", "count", None, "kind:http"), s("requests", "avg", "duration_ms", "kind:http", "b"), s("requests", "p95", "duration_ms", "kind:http", "c"), s("requests", "count", None, "kind:http status_class:5xx", "d")], "group_by": ["method", "route"], "limit": 25}),
    ("status codes", {"shape": "table", "series": [s("requests", "count", None, "status:>=400")], "group_by": ["status"]}),
    ("logs by level", {"shape": "timeseries", "series": [s("logs", "count")], "group_by": ["level"]}),
    ("cpu by host", {"shape": "timeseries", "series": [s("metrics", "avg", "value", "name:system.cpu.user")], "group_by": ["host"]}),
    ("disk max", {"shape": "scalar", "series": [s("metrics", "max", "value", "name:system.disk.used_pct"), s("metrics", "min", "value", "name:system.disk.used_pct", "b")]}),
]
RANGES = [("15m", 15 * MIN), ("1h", HOUR), ("5h", 5 * HOUR), ("24h", DAY), ("40h", 40 * HOUR), ("3d", 3 * DAY)]


def ask(q, frm, to, raw, scope=None):
    body = {"from": frm, "to": to, "tz_offset_min": int(-time.timezone / 60), "raw_only": raw, "queries": [q]}
    params = urllib.parse.urlencode({k: v for k, v in (scope or {}).items() if v is not None})
    req = urllib.request.Request(args.url + "/api/query" + ("?" + params if params else ""), json.dumps(body).encode(), HEADERS)
    return json.load(urllib.request.urlopen(req))["results"][0]


def close(a, b, pct, slack):
    if a is None or b is None:
        return a is None and b is None
    return abs(a - b) <= max(slack, pct * max(abs(a), abs(b))) + 1e-6


def compare(name, q, fast, slow):
    """Yield descriptions of every disagreement."""
    if "error" in fast or "error" in slow:
        yield f"error: fast={fast.get('error')} raw={slow.get('error')}"
        return
    aggs = {x["key"]: x["agg"] for x in q["series"]}

    def tol(key):
        agg = aggs.get(key, "")
        pct = 0.08 if agg.startswith("p") else (0.02 if args.live else 1e-9)
        return pct, (4 if args.live else 0)

    def is_pct(key):
        return aggs.get(key, "").startswith("p")

    if fast["shape"] == "scalar":
        for a, b in zip(fast["values"], slow["values"]):
            for k in ("value", "prev"):
                if not close(a.get(k), b.get(k), *tol(a["key"])):
                    yield f"{a['key']}.{k}: fast={a.get(k)} raw={b.get(k)}"
    elif fast["shape"] == "table":
        fr = {tuple(r[: len(q.get("group_by", []))]): r for r in fast["rows"]}
        sr = {tuple(r[: len(q.get("group_by", []))]): r for r in slow["rows"]}
        ng = len(q.get("group_by", []))
        cols = [c["name"] for c in fast["columns"]][ng:]
        for g in fr.keys() & sr.keys():
            for i, c in enumerate(cols):
                if not close(fr[g][ng + i], sr[g][ng + i], *tol(c)):
                    yield f"{g} {c}: fast={fr[g][ng + i]} raw={sr[g][ng + i]}"
        # the top-N membership may differ only where values tie or nearly tie
        if not args.live and set(fr) != set(sr) and len(fr) < q.get("limit", 50):
            yield f"groups differ: only fast={sorted(set(fr) - set(sr))[:5]} only raw={sorted(set(sr) - set(fr))[:5]}"
    else:
        if fast["times"] != slow["times"]:
            yield "time axes differ"
            return
        sm = {(x["key"], json.dumps(x["group"], sort_keys=True)): x for x in slow["series"]}
        for x in fast["series"]:
            y = sm.get((x["key"], json.dumps(x["group"], sort_keys=True)))
            if y is None:
                continue
            # buckets that reach past the end of the range are still filling up
            step = fast["interval"]
            bad = [(fast["times"][i], a, b) for i, (a, b) in enumerate(zip(x["values"], y["values"])) if fast["times"][i] + step <= END and not close(a, b, *tol(x["key"]))]
            if bad and not is_pct(x["key"]):
                yield f"{x['key']} {x['group']}: {len(bad)} of {len(x['values'])} buckets differ, e.g. t={bad[0][0]} fast={bad[0][1]} raw={bad[0][2]}"
            settled = fast["times"][-1] + step <= END
            if (settled or is_pct(x["key"])) and not close(x["total"], y["total"], *tol(x["key"])):
                yield f"{x['key']} {x['group']} total: fast={x['total']} raw={y['total']}"


def backdated():
    """Late events for closed days, for earlier today, and across midnight: rollups must equal raw rows."""
    import random

    rng = random.Random(7)
    now = int(time.time() * 1000)
    site = f"verify-late-{now // 1000}"
    tz = int(-time.timezone / 60)
    day0 = (now + tz * MIN) // DAY * DAY - tz * MIN  # today's local midnight
    f = f"site:{site}"
    questions = [
        ("late: visitors + events, 7 days", 7 * DAY, {"shape": "scalar", "series": [s("events", "uniq", None, f), s("events", "count", None, f, "b")], "compare": "previous"}),
        ("late: pageview visitors, 3 days", 3 * DAY, {"shape": "scalar", "series": [s("events", "uniq", None, f"name:pageview {f}")]}),
        ("late: visitors, 30 hours", 30 * HOUR, {"shape": "scalar", "series": [s("events", "uniq", None, f"name:pageview {f}")]}),
        ("late: visitors per day", 7 * DAY, {"shape": "timeseries", "interval": DAY, "series": [s("events", "uniq", None, f), s("events", "count", None, f, "b")]}),
        ("late: visitors per hour", 3 * DAY, {"shape": "timeseries", "interval": HOUR, "series": [s("events", "uniq", None, f"name:pageview {f}")]}),
        ("late: visitors per 15 min, today", DAY, {"shape": "timeseries", "interval": 15 * MIN, "series": [s("events", "uniq", None, f"name:pageview {f}")]}),
        ("late: pages", 7 * DAY, {"shape": "table", "series": [s("events", "uniq", None, f"name:pageview {f}"), s("events", "count", None, f"name:pageview {f}", "b")], "group_by": ["path"], "limit": 40}),
        ("late: by plan (property)", 7 * DAY, {"shape": "table", "series": [s("events", "uniq", None, f"name:signup {f}"), s("events", "count", None, f"name:signup {f}", "b")], "group_by": ["props.plan"]}),
        ("late: signed-in users", 7 * DAY, {"shape": "scalar", "series": [s("events", "uniq", "user_id", f"user_id:* {f}")]}),
        ("late: sessions", 7 * DAY, {"shape": "scalar", "series": [s("sessions", "count", None, f)]}),
    ]
    # Ranges that start in the middle of a closed day and end a few minutes ago, inside a
    # day that has now taken events out of order: whole days in the middle, a ragged edge at
    # either end. (Each `pair` visitor below signs up in the morning and again in the evening
    # of one closed day, so the tail of that day has visitors who were first seen before it.
    # A property question over such a range once came out short by exactly those.)
    past_questions = [
        ("late: by plan (property), noon three days ago to a few minutes ago", day0 - 3 * DAY + 12 * HOUR, {"shape": "table", "series": [s("events", "uniq", None, f"name:signup {f}"), s("events", "count", None, f"name:signup {f}", "b")], "group_by": ["props.plan"]}),
        ("late: pro-plan signups, 21:00 four days ago to a few minutes ago", day0 - 4 * DAY + 21 * HOUR, {"shape": "scalar", "series": [s("events", "uniq", None, f"name:signup props.plan:pro {f}")]}),
        ("late: visitors, noon three days ago to a few minutes ago", day0 - 3 * DAY + 12 * HOUR, {"shape": "scalar", "series": [s("events", "uniq", None, f"name:signup {f}"), s("events", "uniq", None, f, "b")]}),
    ]

    def event(ts, visitor):
        name = "pageview" if rng.random() < 0.7 else "signup"
        e = {"ts": ts, "site": site, "name": name, "visitor": visitor, "path": f"/p{rng.randrange(12)}", "country": rng.choice(["DE", "IN", "US"]), "device": rng.choice(["desktop", "mobile"])}
        if name == "signup":
            e["props"] = {"plan": rng.choice(["free", "pro", "team"])}
        if rng.random() < 0.3:
            e["user_id"] = f"u{rng.randrange(200)}"
        return e

    def wave(k):
        out = []
        # closed days: visitors of this wave, and (second wave) some of the first wave's again
        for i in range(3000):
            d = rng.randint(1, 5)
            who = f"w{k}-{i % 1500}" if k == 0 or rng.random() < 0.5 else f"w0-{rng.randrange(1500)}"
            out.append(event(day0 - d * DAY + rng.randrange(DAY), f"{who}-d{d}"))
        # earlier today (as far back as today goes, at most six hours)
        back = max(MIN, min(6 * HOUR, now - day0 - MIN))
        for i in range(600):
            who = f"t{k}-{i % 300}" if k == 0 or rng.random() < 0.5 else f"t0-{rng.randrange(300)}"
            out.append(event(now - MIN - rng.randrange(back), who))
        # the last ten minutes of yesterday, arriving today
        for i in range(300):
            who = f"m{k}-{i % 150}" if k == 0 or rng.random() < 0.5 else f"m0-{rng.randrange(150)}"
            out.append(event(day0 - 1 - rng.randrange(10 * MIN), who))
        # closed days: the same visitor with the same property in the morning and in the evening
        for d in range(1, 6):
            for i in range(40):
                for hour in (rng.randrange(1, 11), rng.randrange(13, 23)):
                    out.append({"ts": day0 - d * DAY + hour * HOUR + rng.randrange(HOUR), "site": site, "name": "signup", "visitor": f"pair{k}-{i}-d{d}", "path": "/pair", "props": {"plan": "pro"}})
        rng.shuffle(out)
        return out

    def send(events):
        for i in range(0, len(events), 500):
            req = urllib.request.Request(args.url + "/api/ingest/events", json.dumps(events[i : i + 500]).encode(), HEADERS)
            r = json.load(urllib.request.urlopen(req))
            if r.get("accepted") != len(events[i : i + 500]):
                sys.exit(f"the server did not accept the backdated events: {r}")

    global END
    failed = sent = 0
    for k in range(2):
        events = wave(k)
        send(events)
        sent += len(events)
        t0 = time.time()
        while True:
            time.sleep(3)
            end = int(time.time() * 1000)
            END = end
            # first the rows have to be in the database at all (the writer may be busy with them)
            stored = ask(questions[0][2], end - 7 * DAY, end, True)["values"][1]["value"]
            if stored != sent:
                if time.time() - t0 > args.wait:
                    sys.exit(f"only {stored} of {sent} backdated events are in the database after {args.wait}s")
                continue
            bad = []
            for name, span, q in questions:
                fast, slow = ask(q, end - span, end, False), ask(q, end - span, end, True)
                problems = list(compare(name, q, fast, slow))
                if problems:
                    bad.append((name, fast.get("meta", {}).get("source", "?"), problems))
            past_end = (end - 3 * MIN) // (15 * MIN) * (15 * MIN)
            for name, frm, q in past_questions:
                fast, slow = ask(q, frm, past_end, False), ask(q, frm, past_end, True)
                problems = list(compare(name, q, fast, slow))
                if problems:
                    bad.append((name, fast.get("meta", {}).get("source", "?"), problems))
            if not bad or time.time() - t0 > args.wait:
                break
        total = ask(questions[0][2], end - 7 * DAY, end, True)["values"]
        print(f"wave {k + 1}: {len(events)} backdated events sent for site {site}; raw rows say {total[1]['value']} events from {total[0]['value']} visitors in 7 days; {len(questions) + len(past_questions) - len(bad)} of {len(questions) + len(past_questions)} answers equal the raw rows after {time.time() - t0:.0f}s")
        for name, src, problems in bad:
            failed += 1
            print(f"MISMATCH {name}  (answered from {src})")
            for p in problems[:4]:
                print("   ", p)
    print(f"backdated ingest: {failed} answers disagree with the raw rows; now the standing questions, which see those events too (ranges that end inside today, a few minutes ago)\n")
    return failed


late_failed = backdated() if args.backdated else 0

now = int(time.time() * 1000)
end = now if args.live else (now - 3 * MIN) // (15 * MIN) * (15 * MIN)
END = end
checked = failed = 0


def standing(scope, ranges, label):
    """Ask every question over every range, fast and raw; print what disagrees."""
    global checked, failed
    sources = {}
    for rname, span in ranges:
        for name, q in QUESTIONS:
            fast = ask(q, end - span, end, False, scope)
            slow = ask(q, end - span, end, True, scope)
            problems = list(compare(name, q, fast, slow))
            checked += 1
            src = fast.get("meta", {}).get("source", "?")
            sources[src.split("/")[0]] = sources.get(src.split("/")[0], 0) + 1
            if problems:
                failed += 1
                print(f"MISMATCH {label}[{rname}] {name}  (answered from {src})")
                for p in problems[:4]:
                    print("   ", p)
            elif args.verbose:
                print(f"ok       {label}[{rname}] {name}  ({src}, {fast['meta']['ms']} ms vs raw {slow['meta']['ms']} ms)")
    return sources


def quoted(v):
    return '"' + v.replace("\\", "\\\\").replace('"', '\\"') + '"'


def pick_scope():
    """(project, source): what was asked for, else where most of the last three days' events are."""
    t = ask({"shape": "table", "series": [s("events", "count")], "group_by": ["site", "origin"], "limit": 200}, end - 3 * DAY, end, True)
    rows = [r for r in t.get("rows", []) if r[0]]
    project = args.project or (max(rows, key=lambda r: r[2])[0] if rows else None)
    if project is None:
        return None, None
    mine = [r for r in rows if r[0] == project and r[1]]
    return project, args.source or (max(mine, key=lambda r: r[2])[1] if mine else None)


sources = standing(None, RANGES, "")
print(f"\nall projects: {checked} questions checked, {failed} disagree with the raw rows. answered from: {sources}")
if not args.no_scoped:
    project, source = pick_scope()
    if project is None:
        print("no project has events in the last three days: the scoped passes are skipped")
    for scope in ([{"project": project}] + ([{"project": project, "source": source}] if source else [])) if project else []:
        label = "/".join(scope.values())
        before = (checked, failed)
        # the scope is the same rows as the filter written out
        flt = f"site:{quoted(project)}" + (f" origin:{quoted(scope['source'])}" if "source" in scope else "")
        for ds in ["events", "sessions", "requests", "logs", "metrics"]:
            a = ask({"shape": "scalar", "series": [s(ds, "count")]}, end - 3 * DAY, end, True, scope)["values"][0]["value"]
            b = ask({"shape": "scalar", "series": [s(ds, "count", None, flt)]}, end - 3 * DAY, end, True)["values"][0]["value"]
            checked += 1
            if a != b:
                failed += 1
                print(f"MISMATCH {label}: the scope selects {a} {ds} rows, the filter {flt} selects {b}")
        sources = standing(scope, [r for r in RANGES if r[0] in ("1h", "24h", "3d")], f"({label}) ")
        print(f"scoped to {label}: {checked - before[0]} questions checked, {failed - before[1]} disagree with the raw rows. answered from: {sources}")
print(f"\n{checked} questions checked in all, {failed} disagree with the raw rows.")
sys.exit(1 if failed or late_failed else 0)
