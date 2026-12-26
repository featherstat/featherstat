#!/usr/bin/env python3
"""Ask the same questions many times at once and check every answer is the same.

Catches cache races: a dashboard sends all its widgets in one batch, several
tabs refresh at the same moment, and a chart and its compare-to-previous
window are computed in parallel.

    tools/stress.py [--url http://localhost:7700] [--threads 12] [--rounds 6]
"""
import argparse, os, json, threading, time, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--url", default="http://localhost:7700")
ap.add_argument("--token", default=os.environ.get("FEATHERSTAT_TOKEN"), help="an API key (read scope is enough) when the server has accounts; default $FEATHERSTAT_TOKEN")
ap.add_argument("--threads", type=int, default=12)
ap.add_argument("--rounds", type=int, default=6)
args = ap.parse_args()
HEADERS = {"content-type": "application/json", **({"authorization": "Bearer " + args.token} if args.token else {})}

MIN, HOUR, DAY = 60_000, 3_600_000, 86_400_000


def s(dataset, agg, field=None, flt="", key="a"):
    return {"key": key, "dataset": dataset, "agg": agg, "field": field, "filter": flt}


QUERIES = [
    {"id": "ts+compare", "shape": "timeseries", "compare": "previous", "series": [s("events", "uniq", None, "name:pageview"), s("events", "count", None, "name:pageview", "b")]},
    {"id": "ts", "shape": "timeseries", "series": [s("events", "count", None, "name:pageview")]},
    {"id": "ts hourly", "shape": "timeseries", "interval": HOUR, "series": [s("events", "count", None, "name:pageview")]},
    {"id": "requests+compare", "shape": "timeseries", "compare": "previous", "series": [s("requests", "count", None, "kind:http")]},
    {"id": "raw ts+compare", "shape": "timeseries", "compare": "previous", "series": [s("events", "count", None, "name:pageview -device:tablet country:IN")]},
    {"id": "raw scalar+compare", "shape": "scalar", "compare": "previous", "series": [s("events", "count", None, "name:pageview -device:tablet country:IN")]},
    {"id": "raw table+compare", "shape": "table", "compare": "previous", "group_by": ["city"], "series": [s("events", "count", None, "name:pageview -device:tablet")]},
    {"id": "by source", "shape": "timeseries", "group_by": ["source"], "limit": 5, "series": [s("events", "uniq", None, "name:pageview")]},
]
# every window ends on a whole hour a few minutes ago, so the right answer cannot change
# mid-test (a chart rounds its range out to whole buckets, and the largest bucket here is 1 h)
end = (int(time.time() * 1000) - 3 * MIN) // HOUR * HOUR
WINDOWS = [end - 4 * HOUR, end - DAY, end - 2 * DAY, end - 3 * DAY]


def ask(frm):
    body = {"from": frm, "to": end, "tz_offset_min": int(-time.timezone / 60), "queries": QUERIES}
    req = urllib.request.Request(args.url + "/api/query", json.dumps(body).encode(), HEADERS)
    out = {}
    for r in json.load(urllib.request.urlopen(req))["results"]:
        r.pop("meta", None)
        out[r["id"]] = json.dumps(r, sort_keys=True)
    return out


truth = {frm: ask(frm) for frm in WINDOWS}
bad = []
lock = threading.Lock()


def worker(i):
    for n in range(args.rounds):
        frm = WINDOWS[(i + n) % len(WINDOWS)]
        got = ask(frm)
        for k, v in got.items():
            if v != truth[frm][k]:
                with lock:
                    bad.append((k, (end - frm) // HOUR))


threads = [threading.Thread(target=worker, args=(i,)) for i in range(args.threads)]
[t.start() for t in threads]
[t.join() for t in threads]
total = args.threads * args.rounds * len(QUERIES)
print(f"{total} concurrent answers, {len(bad)} differ from the answer given alone")
for k, h in sorted(set(bad)):
    print(f"  differs: {k} over {h}h")
raise SystemExit(1 if bad else 0)
