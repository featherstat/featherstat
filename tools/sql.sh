#!/bin/sh
# Run read-only SQL against a running Featherstat and time it.
#   tools/sql.sh "select count(*) from events"        (REPEAT=5 runs it 5 times)
URL="${FEATHERSTAT_URL:-http://localhost:7700}"
python3 - "$URL" "$1" "${REPEAT:-1}" <<'EOF'
import json, sys, urllib.request
url, sql, n = sys.argv[1], sys.argv[2], int(sys.argv[3])
times = []
for i in range(n):
    req = urllib.request.Request(url + "/api/sql", json.dumps({"sql": sql}).encode(), {"content-type": "application/json"})
    try:
        r = json.load(urllib.request.urlopen(req))
    except urllib.error.HTTPError as e:
        print("ERROR", e.read().decode()); sys.exit(1)
    times.append(r["ms"])
print("ms:", " ".join("%.2f" % t for t in times))
print([c["name"] for c in r["columns"]])
for row in r["rows"][:40]:
    print(row if len(row) > 1 else row[0])
EOF
