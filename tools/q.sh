#!/bin/sh
# Ask a running Featherstat one query and print a compact summary.
#   tools/q.sh 24h '{"shape":"scalar","series":[{"key":"a","dataset":"events","agg":"count"}]}'
# DEBUG=1 also prints each SQL statement the answer needed and how long it took.
URL="${FEATHERSTAT_URL:-http://localhost:7700}"
python3 - "$URL" "$1" "$2" "${DEBUG:-}" <<'EOF'
import json, sys, time, urllib.request
url, rng, q, debug = sys.argv[1], sys.argv[2], json.loads(sys.argv[3]), bool(sys.argv[4])
unit = {"m": 60_000, "h": 3_600_000, "d": 86_400_000}[rng[-1]]
to = int(time.time() * 1000)
body = {"from": to - int(rng[:-1]) * unit, "to": to, "tz_offset_min": int(-time.timezone / 60), "debug": debug, "queries": [q]}
req = urllib.request.Request(url + "/api/query", json.dumps(body).encode(), {"content-type": "application/json"})
r = json.load(urllib.request.urlopen(req))
for res in r.get("results", [r]):
    if "error" in res:
        print("ERROR", res["error"]); continue
    meta = dict(res.get("meta", {}))
    stmts = meta.pop("statements", [])
    print("meta", meta)
    for s in stmts:
        print("  %7.2f ms  %-28s rows=%-5d %s" % (s["ms"], s["source"], s["rows"], s["sql"][:1500]))
    if res.get("shape") == "timeseries":
        print("points", len(res["times"]), "interval", res["interval"])
        for s in res["series"][:8]:
            v = s["values"]
            print(" ", s["key"], s["label"], s["group"], "total", s["total"], "tail", v[-4:])
        if "compare" in res:
            print("  compare:", [s["total"] for s in res["compare"]["series"][:4]])
    elif res.get("shape") == "scalar":
        print(" ", res["values"])
    else:
        print(" ", [c["name"] for c in res["columns"]])
        for row in res["rows"][:8]:
            print(" ", row)
EOF
