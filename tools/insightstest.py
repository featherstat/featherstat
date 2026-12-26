#!/usr/bin/env python3
"""Insights against the truth (in the spirit of tools/verify.py).

  tools/insightstest.py --url http://127.0.0.1:7771            # compare with raw rows
  tools/insightstest.py --url http://127.0.0.1:7771 --plant    # also plant known signals and look for them

Without --plant nothing is written: every number `/api/insights/explain` gives for a
value of a dimension (current, previous, contribution) is compared with a hand-written
GROUP BY on the raw table over the same windows, and the group sizes and rates of
`/api/insights/impact` with hand-written joins.

--plant WRITES EVENTS (under the site "planted" and the event name "planted_order"), so
point it at a throwaway server, never at one whose numbers matter:
  1. pageviews for two 2-hour windows where one source × device segment disappears in
     the second → Explain must rank that segment first;
  2. sessions where those that hit a JavaScript error sign up at 2% and the others at
     10% → Impact must report the groups exactly and an interval around −8 points;
  3. an event that arrives steadily for ten days and collapses in the last complete
     hour → a scan of the feed must raise it.
"""
import argparse
import json
import random
import sys
import time
import urllib.error
import urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--url", required=True)
ap.add_argument("--plant", action="store_true")
ap.add_argument("--key", default=None, help="API key (admin scope) if the server has accounts")
args = ap.parse_args()
B = args.url.rstrip("/")
H, D = 3_600_000, 86_400_000
fails = []


def call(path, body=None, method=None):
    headers = {"Content-Type": "application/json", "X-Featherstat-CSRF": "1"}
    if args.key:
        headers["Authorization"] = f"Bearer {args.key}"
    req = urllib.request.Request(B + path, data=None if body is None else json.dumps(body).encode(), method=method or ("POST" if body is not None else "GET"), headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            return json.load(r)
    except urllib.error.HTTPError as e:
        sys.exit(f"{path}: HTTP {e.code} {e.read().decode()[:400]}")


def sql(q):
    o = call("/api/sql", {"sql": q, "limit": 50000})
    return o["rows"]


def check(ok, what):
    print(("  ok    " if ok else "  FAIL  ") + what)
    if not ok:
        fails.append(what)


def close(a, b, tol=1e-6):
    if a is None or b is None:
        return a is None and b is None or (a or 0) == (b or 0)
    return abs(a - b) <= tol * max(1.0, abs(a), abs(b))


now = int(time.time() * 1000)

# ------------------------------------------------------------------ explain vs raw
# (name, request, raw table, raw WHERE, {dimension: raw expression}, value SQL, weight SQL or None)
CASES = [
    ("pageviews, 7 days", {"series": {"dataset": "events", "agg": "count", "filter": "name:pageview"}, "from": now - 7 * D, "to": now},
     "events", "name = 'pageview'", {"country": "country", "device": "device", "source": "source", "path": "path", "browser": "browser"}, "count(*)", None),
    ("visitors, 7 days", {"series": {"dataset": "events", "agg": "uniq"}, "from": now - 7 * D, "to": now},
     "events", "TRUE", {"country": "country", "device": "device", "channel": "channel"}, "count(DISTINCT visitor_id)", None),
    ("sign-ups by property, 3 days against the same days a week earlier", {"series": {"dataset": "events", "agg": "count", "filter": "name:signup"}, "from": now - 3 * D, "to": now, "compare": "week"},
     "events", "name = 'signup'", {"props.method": "json_extract_string(props, '$.\"method\"')", "channel": "channel"}, "count(*)", None),
    ("bounce rate, 7 days", {"series": {"dataset": "sessions", "agg": "avg", "field": "bounce"}, "from": now - 7 * D, "to": now},
     "sessions", "TRUE", {"entry_path": "entry_path", "device": "device", "source": "source"}, "avg(bounce)", "count(*)"),
    ("5xx responses, 24 hours", {"series": {"dataset": "requests", "agg": "count", "filter": "status_class:5xx"}, "from": now - D, "to": now},
     "requests", "status_class = '5xx'", {"service": "service", "route": "route", "host": "host"}, "count(*)", None),
    ("error rate, 24 hours", {"series": {"dataset": "requests", "agg": "count", "filter": "status_class:5xx"}, "denominator": {"dataset": "requests", "agg": "count"}, "from": now - D, "to": now},
     "requests", "TRUE", {"service": "service", "route": "route"}, "count(*) FILTER (WHERE status_class = '5xx') / count(*)", "count(*)"),
    ("error logs, 6 hours", {"series": {"dataset": "logs", "agg": "count", "filter": "level:error"}, "from": now - 6 * H, "to": now},
     "logs", "level = 'error'", {"service": "service", "host": "host"}, "count(*)", None),
]

print("Explain a change: every per-value number against a GROUP BY on raw rows")
for name, req, table, where, dims, value_sql, weight_sql in CASES:
    req = {**req, "dimensions": list(dims), "values": 400, "depth": 1}
    t0 = time.time()
    o = call("/api/insights/explain", req)
    took = (time.time() - t0) * 1000
    cur, prev = o["current"], o["previous"]
    mix = o["metric"]["mode"] == "mix"
    n_vals = n_bad = 0
    worst = ""
    for w, key in ((prev, "previous"), (cur, "current")):
        rng = f"ts >= {w['from']} AND ts < {w['to']} AND {where}"
        tot = sql(f"SELECT {value_sql} FROM {table} WHERE {rng}")[0][0]
        if not close(tot, w["value"]):
            n_bad += 1
            worst = f"total {key}: api {w['value']} raw {tot}"
        for d in o["dimensions"]:
            expr = dims[d["dim"]]
            extra = f" AND {expr} IS NOT NULL" if d["dim"].startswith("props.") else ""
            raw = {r[0]: (r[1], r[2]) for r in sql(f"SELECT coalesce(CAST({expr} AS VARCHAR), '') AS k, {value_sql}, {weight_sql or 'NULL'} FROM {table} WHERE {rng}{extra} GROUP BY 1")}
            for v in d["values"]:
                n_vals += 1
                rv, rw = raw.get(v["value"], (0 if not mix else None, 0))
                if not close(v[key], rv) or (mix and not close(v["weight_" + key], rw)):
                    n_bad += 1
                    worst = f"{d['dim']}={v['value']!r} {key}: api {v[key]} (weight {v.get('weight_' + key)}) raw {rv} (weight {rw})"
    # the contributions: additive ones are current − previous; a ratio's must add up to the change
    for d in o["dimensions"]:
        if not mix:
            for v in d["values"]:
                if not close(v["contribution"], v["current"] - v["previous"]):
                    n_bad += 1
                    worst = f"{d['dim']}={v['value']!r}: contribution {v['contribution']} is not current − previous"
        elif not d["truncated"] and len(d["values"]) < 400 and abs((d["coverage"] or 1) - 1) < 1e-9:
            total = sum(v["contribution"] for v in d["values"])
            if not close(total, o["change"]["abs"], 1e-6):
                n_bad += 1
                worst = f"{d['dim']}: contributions add up to {total}, the change is {o['change']['abs']}"
    if n_bad and req["series"]["agg"] == "uniq":
        worst += "  (if /api/query disagrees with its own raw_only answer for this series, the rollups are off, not Explain: unique-visitor rollups undercount events that were ingested with timestamps on earlier days)"
    src = o["meta"]["sources"]
    check(n_bad == 0, f"{name}: {n_vals} values × 2 windows match raw rows  [{o['meta']['ms']:.1f} ms server, {took:.0f} ms round trip, rollup {src['rollup']} / raw {src['raw']}]" + (f"  e.g. {worst}" if worst else ""))

# ------------------------------------------------------------------- impact vs raw
print("Impact: group sizes and rates against hand-written SQL")
f, t = now - 7 * D, now
o = call("/api/insights/impact", {"from": f, "to": t, "exposure": {"filter": "name:js_error", "label": "hit a JavaScript error"}, "outcome": {"filter": "name:signup", "label": "signed up"}})
raw = sql(f"""WITH s AS (SELECT session_id FROM sessions WHERE ts >= {f} AND ts < {t}),
 x AS (SELECT DISTINCT session_id FROM events WHERE ts >= {f} AND ts < {t + 6 * H} AND name = 'js_error'),
 y AS (SELECT DISTINCT session_id FROM events WHERE ts >= {f} AND ts < {t + 6 * H} AND name = 'signup')
 SELECT (x.session_id IS NOT NULL) AS ex, count(*), count(y.session_id) FROM s LEFT JOIN x USING (session_id) LEFT JOIN y USING (session_id) GROUP BY 1""")
want = {bool(r[0]): (r[1], r[2]) for r in raw}
got = {True: (o["exposed"]["n"], o["exposed"]["outcome"]), False: (o["control"]["n"], o["control"]["outcome"])}
check(all(got[k] == want.get(k, (0, 0)) for k in (True, False)), f"js_error → signup by session: exposed {got[True]}, others {got[False]}; raw {want.get(True)}, {want.get(False)}  [{o['ms']:.0f} ms]")
o = call("/api/insights/impact", {"from": f, "to": t, "exposure": {"dataset": "sessions", "filter": "device:mobile", "label": "are on a phone"}, "outcome": {"measure": "bounce"}, "breakdown": "country"})
raw = {bool(r[0]): (r[1], r[2]) for r in sql(f"SELECT coalesce(device = 'mobile', FALSE), count(*), sum(bounce) FROM sessions WHERE ts >= {f} AND ts < {t} GROUP BY 1")}
got = {True: (o["exposed"]["n"], o["exposed"]["outcome"]), False: (o["control"]["n"], o["control"]["outcome"])}
check(all(got[k][0] == raw[k][0] and close(got[k][1], raw[k][1]) for k in (True, False)), f"mobile → bounce: exposed {got[True]}, others {got[False]}; raw {raw[True]}, {raw[False]}  [{o['ms']:.0f} ms]")
us = next((g for g in o["breakdown"]["groups"] if g["value"] == "US"), None)
if us:
    r = {bool(x[0]): (x[1], x[2]) for x in sql(f"SELECT coalesce(device = 'mobile', FALSE), count(*), sum(bounce) FROM sessions WHERE ts >= {f} AND ts < {t} AND country = 'US' GROUP BY 1")}
    check(us["exposed"]["n"] == r[True][0] and us["control"]["n"] == r[False][0] and close(us["exposed"]["outcome"], r[True][1]), f"  …and inside country US: {us['exposed']['n']} / {us['control']['n']} sessions; raw {r[True][0]} / {r[False][0]}")
o = call("/api/insights/impact", {"from": f, "to": t, "actor": "visitor", "exposure": {"filter": "name:web_vital props.metric:LCP value:>4000", "label": "had a slow page"}, "outcome": {"filter": "name:signup", "label": "signed up"}})
raw = sql(f"""SELECT x, count(*), sum(y) FROM (SELECT visitor_id, bool_or(name = 'web_vital' AND json_extract_string(props, '$.\"metric\"') = 'LCP' AND value > 4000) AS x,
 max(CASE WHEN name = 'signup' THEN 1 ELSE 0 END) AS y FROM events WHERE ts >= {f} AND ts < {t} GROUP BY 1) GROUP BY 1""")
want = {bool(r[0]): (r[1], r[2]) for r in raw}
got = {True: (o["exposed"]["n"], o["exposed"]["outcome"]), False: (o["control"]["n"], o["control"]["outcome"])}
check(all(got[k] == want.get(k, (0, 0)) for k in (True, False)), f"slow LCP → signup by visitor: exposed {got[True]}, others {got[False]}; raw {want.get(True)}, {want.get(False)}  [{o['ms']:.0f} ms]")

# ------------------------------------------------------------------ planted signals
if args.plant:
    if any(p in B for p in (":7700", ":7702")):
        sys.exit("refusing to plant data on port 7700 / 7702")
    rnd = random.Random(7)
    tag = f"{now // 1000}"

    def send(events):
        for i in range(0, len(events), 2000):
            r = call("/api/ingest/events", {"events": events[i:i + 2000]})
            if r.get("rejected"):
                sys.exit(f"ingest rejected rows: {r}")

    q15 = 15 * 60_000
    T = now - now % q15  # Explain snaps a 2-hour window to quarter hours
    print("Planted 1: a source × device segment disappears")
    sources = [("Google", "organic", 35), ("Direct", "direct", 30), ("X", "social", 20), ("Bing", "organic", 15)]
    devices = [("desktop", 60), ("mobile", 30), ("tablet", 10)]
    countries = ["US", "DE", "IN", "GB", "FR"]
    ev = []
    planted = {"prev": 0, "cur": 0}
    for w, (a, b) in (("prev", (T - 4 * H, T - 2 * H)), ("cur", (T - 2 * H, T - 60_000))):
        for (src, ch, sw) in sources:
            for (dev, dw) in devices:
                n = sw * dw // 3
                if (src, dev) == ("Google", "mobile"):
                    planted[w] = n if w == "prev" else 12
                    n = planted[w]
                for i in range(n):
                    ev.append({"ts": rnd.randrange(a, b), "site": "planted", "name": "pageview", "visitor": f"v-{tag}-{w}-{src}-{dev}-{i}", "path": rnd.choice(["/", "/pricing", "/docs"]),
                               "source": src, "channel": ch, "device": dev, "country": rnd.choice(countries), "browser": "Chrome", "os": "Other"})
    send(ev)
    time.sleep(2.5)
    o = call("/api/insights/explain", {"series": {"dataset": "events", "agg": "count", "filter": "name:pageview"}, "filter": "site:planted", "from": T - 2 * H, "to": T})
    print("   ", o["headline"])
    for fd in o["findings"][:4]:
        print(f"    #{fd['rank']} score {fd['score']:.2f} share {fd['share']:.2f}  {fd['sentence']}  [{fd['explore_filter']}]")
        for a in fd["also"]:
            print(f"         also: {a['note']}")
    top = o["findings"][0]
    check({(x["dim"], x["value"]) for x in top["terms"]} == {("source", "Google"), ("device", "mobile")}, f"the planted segment is ranked first ({top['filter']}: {top['previous']} → {top['current']}; planted {planted['prev']} → {planted['cur']})  [{o['meta']['ms']:.1f} ms, rollup-backed: {o['meta']['rollup_backed']}]")
    check(top["previous"] == planted["prev"] and top["current"] == planted["cur"], "…with exactly the planted numbers")
    raw = sql(f"SELECT count(*) FILTER (WHERE ts < {T - 2 * H}), count(*) FILTER (WHERE ts >= {T - 2 * H}) FROM events WHERE site = 'planted' AND name = 'pageview' AND source = 'Google' AND device = 'mobile' AND ts >= {T - 4 * H} AND ts < {T}")[0]
    check([top["previous"], top["current"]] == raw, f"…which are what the raw rows hold: {raw}")

    print("Planted 2: sessions that hit a JavaScript error sign up less (2% against 10%)")
    ev = []
    base = T - 3 * H
    for i in range(2000):
        t0 = base + rnd.randrange(0, 2 * H)
        exposed = i < 400
        who = {"site": "planted2", "visitor": f"s-{tag}-{i}", "session": f"s-{tag}-{i}", "device": "mobile" if (i % 10 < (7 if exposed else 3)) else "desktop", "country": "US", "source": "Direct", "browser": "Chrome"}
        ev.append({**who, "ts": t0, "name": "pageview", "path": "/"})
        if exposed:
            ev.append({**who, "ts": t0 + 5000, "name": "js_error", "path": "/", "props": {"message": "planted"}})
        if (exposed and i < 8) or (not exposed and i < 400 + 160):
            ev.append({**who, "ts": t0 + 20000, "name": "signup", "path": "/signup"})
    send(ev)
    time.sleep(2.5)
    o = call("/api/insights/impact", {"from": base - H, "to": now, "filter": "site:planted2", "exposure": {"filter": "name:js_error", "label": "hit a JavaScript error"}, "outcome": {"filter": "name:signup", "label": "signed up"}, "breakdown": "device"})
    print("   ", o["sentence"])
    print("   ", o["detail"])
    print("   ", o["caveat"])
    for c in o["confounders"][:2]:
        print("    ·", c["summary"], c["note"])
    d = o["difference"]
    check((o["exposed"]["n"], o["exposed"]["outcome"], o["control"]["n"], o["control"]["outcome"]) == (400, 8, 1600, 160), f"groups are exactly as planted: {o['exposed']['n']} sessions with {o['exposed']['outcome']} sign-ups against {o['control']['n']} with {o['control']['outcome']}")
    check(close(d["abs"], -0.08) and d["lo"] < -0.08 < d["hi"] and d["hi"] < 0 and o["verdict"] == "different", f"difference {d['abs'] * 100:.1f} points, 95% interval {d['lo'] * 100:.1f} to {d['hi'] * 100:.1f}, p {d['p']:.2g}, verdict {o['verdict']}  [{o['ms']:.0f} ms]")
    check("cause" not in json.dumps(o).lower(), "the answer never says \"cause\"")
    tiny = call("/api/insights/impact", {"from": base - H, "to": now, "filter": "site:planted2 country:US browser:Chrome device:mobile", "exposure": {"filter": "name:js_error path:/nowhere"}, "outcome": {"filter": "name:signup"}})
    check(tiny["verdict"] == "not_enough_data", f"an exposure nobody had says so: {tiny['sentence']}")

    print("Planted 3: an event that arrives steadily for ten days collapses in the last complete hour")
    off = call("/api/health")["tz_offset_min"] * 60_000
    end = ((now - 120_000 + off) // H) * H - off  # the end of the last complete hour, as the feed sees it
    ev = []
    for h in range(1, 10 * 24 + 1):
        a = end - h * H
        n = 60 if h > 1 else 9
        for i in range(n):
            mobile = i % 2 == 0 and h > 1  # in the last hour only desktop is left
            ev.append({"ts": a + rnd.randrange(0, H), "site": "planted3", "name": "planted_order", "visitor": f"o-{tag}-{h}-{i}", "device": "mobile" if mobile else "desktop", "country": "US", "source": "Direct", "browser": "Chrome", "path": "/checkout"})
    send(ev)
    time.sleep(3)
    dry = call("/api/insights/scan", {"dry_run": True})
    s = call("/api/insights/scan", {})
    print(f"    scan: {s['watched']} series, {s['queries']} queries, {s['ms']:.0f} ms; changes: {len(s['changes'])}")
    fs = call("/api/insights/findings?status=open&limit=200")["findings"]
    mine = [x for x in fs if x["series_key"] == "event:planted_order@planted3"]
    check(len(mine) == 1, f"the feed raised it: {mine[0]['sentence'] if mine else [x['sentence'] for x in fs][:5]}")
    check(bool(mine) and mine[0].get("project") == "planted3" and "site:planted3" in (mine[0]["series"].get("filter") or ""), "…for its project (series are watched per project)")
    scoped = call("/api/insights/findings?status=open&limit=200&project=planted3")["findings"]
    check(bool(scoped) and all(x.get("project") == "planted3" for x in scoped) and len(scoped) < len(fs), f"?project= lists that project's findings only ({len(scoped)} of {len(fs)})")
    if mine:
        m = mine[0]
        print(f"    severity {m['severity']}, value {m['value']}, expected {m['expected']}, basis {m['basis']}")
        check(m["value"] == 9 and m["expected"]["low"] <= 60 <= m["expected"]["high"] and m["direction"] == "below", "…with the planted value and a band around the planted normal")
        ex = m.get("explain") or {}
        for x in ex.get("findings", []):
            print("    why:", x["sentence"])
        check(any(any(t["dim"] == "device" and t["value"] == "mobile" for t in x["terms"]) for x in ex.get("findings", [])), "…and says where: the mobile half that went missing")
        # a finding that opened in a scan too busy to explain everything is explained when it is opened
        bare = [x for x in fs if x["kind"] in ("anomaly", "stopped") and not x.get("explain")]
        if bare:
            d = call(f"/api/insights/findings/{bare[0]['id']}")
            check(bool(d.get("explain")), f"a finding the scan did not explain is explained on demand ({bare[0]['label']})")
        check(any(x["series_key"] == "event:planted_order@planted3" for x in dry["out_of_range"]), "a dry run reports the same without storing")
        again = call("/api/insights/scan", {})
        fs2 = [x for x in call("/api/insights/findings?status=all&limit=500")["findings"] if x["series_key"] == "event:planted_order@planted3"]
        check(len(fs2) == 1, f"a second scan of the same hour does not add a second finding ({len(fs2)})")
        before = len(call("/api/alerts")["alerts"])
        rule = call(f"/api/insights/findings/{m['id']}/alert")
        print("    as an alert:", json.dumps(rule["rule"]["query"]), rule["rule"]["condition"])
        check(rule["rule"]["condition"]["op"] == "below" and len(call("/api/alerts")["alerts"]) == before, "the alert rule body is returned and nothing is created")

print()
if fails:
    print(f"{len(fails)} check(s) FAILED")
    sys.exit(1)
print("all checks passed")
