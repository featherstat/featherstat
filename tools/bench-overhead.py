#!/usr/bin/env python3
"""What do access control, the audit queue and alert evaluation cost per query?

    tools/bench-overhead.py

Starts its own server (port 7763, data/t-scale-ovh.duckdb, removed afterwards),
then asks the same cached query 4,000 times on one connection, three times
over, in each of these states: no accounts; accounts with an API key; accounts
with a session cookie; the same with 30 alert rules evaluated every 5 seconds;
rules deleted; rules back. Prints the best round's round-trip p50/p95 and the
idle CPU of the server with the rules. Standard library only."""
import json, os, shutil, signal, subprocess, sys, time, urllib.request
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from loadtest import Conn, pct, cpu_s
os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
PORT, DB = 7763, "data/t-scale-ovh.duckdb"
URL = f"http://127.0.0.1:{PORT}"
def wipe():
    for p in (DB, DB + ".wal", DB + ".salt", DB + ".log"):
        if os.path.exists(p): os.remove(p)
    shutil.rmtree(DB + ".journal", ignore_errors=True)
wipe()
env = dict(os.environ)
for k in ("FEATHERSTAT_PASSWORD", "FEATHERSTAT_INGEST_TOKEN", "FEATHERSTAT_TOKEN"): env.pop(k, None)
proc = subprocess.Popen(["target/release/featherstat", "--db", DB, "serve", "--demo", "--port", str(PORT)], stdout=open(DB + ".log", "a"), stderr=subprocess.STDOUT, env=env)
def call(method, path, body=None, headers=None):
    req = urllib.request.Request(URL + path, json.dumps(body).encode() if body is not None else None, {"content-type": "application/json", "x-featherstat-csrf": "1", **(headers or {})}, method=method)
    try:
        r = urllib.request.urlopen(req, timeout=30)
        return r.status, json.loads(r.read() or b"null"), r.headers
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null"), e.headers
try:
    for _ in range(200):
        try: urllib.request.urlopen(URL + "/api/health", timeout=1).read(); break
        except Exception: time.sleep(0.05)
    now = int(time.time() * 1000)
    evs = [{"name": "pageview", "visitor": f"v{i % 300}", "path": f"/p{i % 20}", "site": "demo", "ts": now - (i % 3000) * 1000} for i in range(20000)]
    call("POST", "/api/ingest/events", evs)
    time.sleep(1.5)
    def measure(label, headers):
        body = json.dumps({"from": now - 3600000, "to": now - 60000, "tz_offset_min": 0, "queries": [{"shape": "scalar", "series": [{"key": "a", "dataset": "events", "agg": "count", "filter": "name:pageview"}]}]}).encode()
        extra = "".join(f"{k}: {v}\r\n" for k, v in headers.items()).encode()
        data = b"POST /api/query HTTP/1.1\r\nHost: 127.0.0.1:7763\r\nContent-Type: application/json\r\nX-Featherstat-CSRF: 1\r\n" + extra + b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body
        c = Conn(("127.0.0.1", PORT))
        out = []
        for rep in range(3):
            trips, server = [], []
            c0 = cpu_s(proc.pid)
            for i in range(4000):
                t = time.perf_counter()
                st, resp = c.request(data)
                trips.append((time.perf_counter() - t) * 1000)
                assert st == 200, (st, resp[:200])
                if i % 50 == 0: server.append(json.loads(resp)["results"][0]["meta"]["ms"])
            out.append((pct(trips, 0.5), pct(trips, 0.95), pct(server, 0.5)))
        best = min(out)
        load = subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip().split("load averages:")[-1].strip()
        print(f"{label:<58} round trip p50 {best[0]*1000:6.0f} µs  p95 {best[1]*1000:6.0f} µs   (server-side answer {best[2]*1000:.0f} µs; best of 3 × 4000; load {load})")
    measure("no accounts (this machine only)", {})
    st, j, h = call("POST", "/api/setup", {"email": "admin@example.com", "password": "correct horse battery staple 1"})
    cookie = (h.get("Set-Cookie") or "").split(";")[0]
    assert st == 200 and cookie, (st, j)
    st, j, _ = call("POST", "/api/keys", {"name": "reader", "scope": "read"}, {"cookie": cookie})
    key = j["token"]
    measure("accounts: API key (read scope)", {"Authorization": "Bearer " + key})
    measure("accounts: signed-in session cookie", {"Cookie": cookie})
    n = 0
    for i in range(30):
        st, j, _ = call("POST", "/api/alerts", {"name": f"rule {i}", "query": {"shape": "scalar", "series": [{"key": "a", "dataset": "events", "agg": "count", "filter": f"name:pageview path:/p{i % 20}"}]}, "condition": {"op": "above", "threshold": 1e12}, "window_s": 300, "interval_s": 5}, {"cookie": cookie})
        n += st == 200
    time.sleep(8)
    measure(f"… plus {n} alert rules evaluated every 5 s", {"Cookie": cookie})
    ids = [r["id"] for r in call("GET", "/api/alerts", None, {"cookie": cookie})[1].get("alerts", [])]
    measure(f"… the same again", {"Cookie": cookie})
    for i in ids: call("DELETE", "/api/alerts/" + i, None, {"cookie": cookie})
    time.sleep(2)
    measure(f"… rules deleted again ({len(ids)})", {"Cookie": cookie})
    for i in range(30):
        call("POST", "/api/alerts", {"name": f"rule {i}", "query": {"shape": "scalar", "series": [{"key": "a", "dataset": "events", "agg": "count", "filter": f"name:pageview path:/p{i % 20}"}]}, "condition": {"op": "above", "threshold": 1e12}, "window_s": 300, "interval_s": 5}, {"cookie": cookie})
    time.sleep(6)
    measure(f"… 30 rules once more", {"Cookie": cookie})
    c0, t0 = cpu_s(proc.pid), time.time()
    time.sleep(20)
    print(f"idle server with {n} alert rules at 5 s: {(cpu_s(proc.pid) - c0) / (time.time() - t0) * 100:.1f}% of one core (ps time has 10 ms resolution)")
    st, j, _ = call("GET", "/api/audit?limit=5", None, {"cookie": cookie})
    print("audit entries visible:", st, (len(j.get("entries", j)) if isinstance(j, (dict, list)) else j))
finally:
    proc.send_signal(signal.SIGINT)
    proc.wait(timeout=30)
    wipe()
