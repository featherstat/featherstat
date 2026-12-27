#!/usr/bin/env python3
"""Kill the server mid-ingest and check that nothing it acknowledged is lost or doubled.

Starts its own server (own port, own database), then for several rounds:
sends uniquely numbered events from several threads (server-side batches to
/api/ingest/events and browser beacons to /e), kill -9s the server at a random
moment, restarts it, and checks

  * every event that was answered 202 is in the database exactly once
    (events in flight when the server died may be there or not, never twice);
  * the rollups agree with the raw rows for the test data (events, unique
    visitors, sessions, bounce rate);
  * sessions survived: one session per visitor although the server died
    in the middle of every visit, and the session counters add up to the events.

A last round stops the server cleanly (SIGTERM) and checks the same.

    tools/crashtest.py [--rounds 6] [--threads 8] [--port 7713] [--ack durable]
                       [--bin target/release/featherstat] [--db data/t-dur-crash.duckdb] [--keep]

Exit status 0 = no loss, no duplicates, no disagreement. Standard library only.
"""
import argparse, http.client, json, os, random, shutil, signal, subprocess, sys, threading, time, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--rounds", type=int, default=6)
ap.add_argument("--threads", type=int, default=8)
ap.add_argument("--port", type=int, default=7713)
ap.add_argument("--ack", default="durable", choices=["durable", "fast"])
ap.add_argument("--bin", default="target/release/featherstat")
ap.add_argument("--db", default="data/t-dur-crash.duckdb")
ap.add_argument("--visitors", type=int, default=40)
ap.add_argument("--min-run", type=float, default=0.4, help="shortest time before the kill, seconds")
ap.add_argument("--max-run", type=float, default=3.0, help="longest time before the kill, seconds")
ap.add_argument("--seed", type=int, default=None)
ap.add_argument("--keep", action="store_true", help="leave the database and log behind")
args = ap.parse_args()

rng = random.Random(args.seed)
URL = f"http://127.0.0.1:{args.port}"
LOG = args.db + ".log"
SITE = f"crashtest-{int(time.time())}"
UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15"
T0 = int(time.time() * 1000) - 60_000

proc = None
log = None


def cleanup_files():
    for p in (args.db, args.db + ".wal", args.db + ".salt", LOG):
        if os.path.exists(p):
            os.remove(p)
    shutil.rmtree(args.db + ".journal", ignore_errors=True)


def start():
    global proc, log
    log = open(LOG, "a")
    env = dict(os.environ, FEATHERSTAT_ACK=args.ack)
    for k in ("FEATHERSTAT_PASSWORD", "FEATHERSTAT_INGEST_TOKEN", "FEATHERSTAT_BACKUP_EVERY"):
        env.pop(k, None)
    proc = subprocess.Popen([args.bin, "--db", args.db, "serve", "--demo", "--port", str(args.port)], stdout=log, stderr=subprocess.STDOUT, env=env)
    for _ in range(600):
        if proc.poll() is not None:
            sys.exit(f"server exited with {proc.returncode}; see {LOG}")
        try:
            urllib.request.urlopen(URL + "/api/health", timeout=1).read()
            return
        except Exception:
            time.sleep(0.05)
    sys.exit("server did not come up")


def stop(sig):
    global proc
    if proc and proc.poll() is None:
        proc.send_signal(sig)
        proc.wait(timeout=30)
    proc = None
    log.close()


def post(path, body):
    req = urllib.request.Request(URL + path, json.dumps(body).encode(), {"content-type": "application/json"})
    return json.load(urllib.request.urlopen(req, timeout=60))


def sql(text):
    out = post("/api/sql", {"sql": text, "limit": 50000})
    assert not out.get("truncated"), "result truncated"
    return out["rows"]


class Sender(threading.Thread):
    """Sends numbered events until the connection dies. `acked` ⊆ `sent`."""

    def __init__(self, idx, counter, lock, stop_evt):
        super().__init__(daemon=True)
        self.idx, self.counter, self.lock, self.stop_evt = idx, counter, lock, stop_evt
        self.sent, self.acked, self.refused = [], [], 0
        self.traces, self.traces_acked = [], []
        self.r = random.Random(rng.random())

    def next_ids(self, n):
        with self.lock:
            a = self.counter[0]
            self.counter[0] += n
        return list(range(a, a + n))

    def run(self):
        conn = http.client.HTTPConnection("127.0.0.1", args.port, timeout=5)
        try:
            while not self.stop_evt.is_set():
                if self.r.random() < 0.15:
                    # a trace of three spans over OTLP, answered 200
                    tid = f"{self.r.getrandbits(128):032x}"
                    t = time.time_ns()
                    spans = [{"traceId": tid, "spanId": f"{k + 1:016x}", "parentSpanId": f"{k:016x}" if k else "", "name": "step", "kind": 1, "startTimeUnixNano": str(t), "endTimeUnixNano": str(t + 10**6)} for k in range(3)]
                    self.traces.append(tid)
                    conn.request("POST", "/v1/traces", json.dumps({"resourceSpans": [{"scopeSpans": [{"spans": spans}]}]}), {"content-type": "application/json"})
                    resp = conn.getresponse()
                    resp.read()
                    if resp.status == 200:
                        self.traces_acked.append(tid)
                    else:
                        self.refused += 1
                    continue
                visitor = self.r.randrange(args.visitors)
                if self.idx % 4 == 3:
                    # a browser beacon; loopback is a trusted proxy, so X-Forwarded-For names the visitor
                    ids = self.next_ids(1)
                    body = json.dumps({"s": SITE, "n": "pageview", "u": f"https://crash.test/ct/{ids[0]}"})
                    headers = {"content-type": "text/plain", "user-agent": UA, "x-forwarded-for": f"198.51.100.{visitor}"}
                    path = "/e"
                else:
                    ids = self.next_ids(self.r.choice([1, 1, 2, 5, 20]))
                    events = [{"site": SITE, "name": self.r.choice(["pageview", "pageview", "click"]), "visitor": f"v{visitor}", "path": f"/ct/{i}"} for i in ids]
                    body = json.dumps({"events": events})
                    headers = {"content-type": "application/json"}
                    path = "/api/ingest/events"
                self.sent.extend(ids)
                conn.request("POST", path, body, headers)
                resp = conn.getresponse()
                data = resp.read()
                if resp.status == 202 and json.loads(data).get("accepted") == len(ids):
                    self.acked.extend(ids)
                else:
                    self.refused += 1
        except Exception:
            pass  # the server went away mid-request: whatever was in flight stays unacknowledged
        finally:
            conn.close()


def scalar(dataset, agg, field, raw):
    q = {"shape": "scalar", "series": [{"key": "a", "dataset": dataset, "agg": agg, "field": field, "filter": f"site:{SITE}"}]}
    body = {"from": T0, "to": int(time.time() * 1000) + 60_000, "tz_offset_min": int(-time.timezone / 60), "raw_only": raw, "queries": [q]}
    res = post("/api/query", body)["results"][0]
    if "error" in res:
        return "error: " + res["error"]
    return res["values"][0]["value"]


def check(all_sent, all_acked):
    """Compare the database with what was sent. Returns a list of problems."""
    problems = []
    present = {}
    top = max(all_sent) + 1
    for lo in range(0, top, 40_000):  # /api/sql returns at most 50 000 rows
        for i, n in sql(f"SELECT id, count(*) FROM (SELECT CAST(split_part(path, '/', 3) AS BIGINT) AS id FROM events WHERE site = '{SITE}') WHERE id >= {lo} AND id < {lo + 40_000} GROUP BY 1"):
            present[i] = n
    beyond = sql(f"SELECT count(*) FROM events WHERE site = '{SITE}' AND CAST(split_part(path, '/', 3) AS BIGINT) >= {top}")[0][0]
    if beyond:
        present[-1] = beyond  # reported below as never sent
    lost = sorted(i for i in all_acked if i not in present)
    dup = sorted(i for i, n in present.items() if n > 1)
    alien = sorted(i for i in present if i not in all_sent)
    if lost:
        problems.append(f"{len(lost)} acknowledged events are missing, e.g. {lost[:5]}")
    if dup:
        problems.append(f"{len(dup)} events are stored more than once, e.g. {dup[:5]}")
    if alien:
        problems.append(f"{len(alien)} stored events were never sent, e.g. {alien[:5]}")
    # rollups against raw rows
    for name, ds, agg, field in [("events", "events", "count", None), ("visitors", "events", "uniq", None), ("sessions", "sessions", "count", None), ("bounce", "sessions", "avg", "bounce"), ("session pageviews", "sessions", "sum", "pageviews")]:
        fast, raw = scalar(ds, agg, field, False), scalar(ds, agg, field, True)
        same = fast == raw or (isinstance(fast, (int, float)) and isinstance(raw, (int, float)) and abs(fast - raw) < 1e-9)
        if not same:
            problems.append(f"{name}: rollup says {fast}, raw rows say {raw}")
    if scalar("events", "count", None, False) != sum(present.values()):
        problems.append(f"event count from rollups {scalar('events', 'count', None, False)} != rows stored {sum(present.values())}")
    # sessions: one per visitor (all of this happens within one visit), counters add up to the events
    (n_sess, n_sess_visitors, s_events, s_pageviews), = sql(f"SELECT count(*), count(DISTINCT visitor_id), coalesce(sum(events), 0), coalesce(sum(pageviews), 0) FROM sessions WHERE site = '{SITE}'")
    (n_events, n_visitors, n_ev_sessions, n_pageviews), = sql(f"SELECT count(*), count(DISTINCT visitor_id), count(DISTINCT session_id), count(*) FILTER (WHERE name = 'pageview') FROM events WHERE site = '{SITE}'")
    if n_sess != n_visitors or n_sess_visitors != n_visitors:
        problems.append(f"{n_visitors} visitors but {n_sess} sessions (a restart must not split a visit)")
    if n_ev_sessions != n_sess:
        problems.append(f"events carry {n_ev_sessions} session ids, the sessions table has {n_sess}")
    if s_events != n_events or s_pageviews != n_pageviews:
        problems.append(f"session counters say {s_events} events / {s_pageviews} pageviews, the events table has {n_events} / {n_pageviews}")
    orphans = sql(f"SELECT count(*) FROM events e WHERE site = '{SITE}' AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.session_id = e.session_id)")[0][0]
    if orphans:
        problems.append(f"{orphans} events point at a session that does not exist")
    return problems, len(present), len(lost), len(dup), sum(1 for i in present if i not in all_acked)


def check_traces(sent, acked):
    stored = dict(sql("SELECT trace_id, count(*) FROM spans GROUP BY 1"))
    problems = []
    lost = [t for t in acked if t not in stored]
    partial = [t for t, n in stored.items() if n != 3]
    if lost:
        problems.append(f"{len(lost)} acknowledged traces are missing, e.g. {lost[:2]}")
    if partial:
        problems.append(f"{len(partial)} traces do not have their 3 spans exactly once, e.g. {[(t, stored[t]) for t in partial[:3]]}")
    if set(stored) - sent:
        problems.append("stored traces were never sent")
    return problems


def replay_line(since):
    with open(LOG) as f:
        f.seek(since)
        for line in f:
            if "journal replay" in line:
                return line.split("journal replay: ", 1)[1].strip()
    return "nothing to replay"


def main():
    cleanup_files()
    os.makedirs(os.path.dirname(args.db) or ".", exist_ok=True)
    counter, lock = [0], threading.Lock()
    all_sent, all_acked = set(), set()
    tr_sent, tr_acked = set(), set()
    failures = 0
    start()
    print(f"server {args.bin} on :{args.port}, db {args.db}, ack={args.ack}, {args.threads} sender threads, site {SITE}")
    for rnd in range(1, args.rounds + 2):
        graceful = rnd == args.rounds + 1
        stop_evt = threading.Event()
        senders = [Sender(i, counter, lock, stop_evt) for i in range(args.threads)]
        [s.start() for s in senders]
        run_for = rng.uniform(args.min_run, args.max_run)
        time.sleep(run_for)
        log_pos = os.path.getsize(LOG)
        if graceful:
            # a clean stop: senders finish first, then SIGTERM
            stop_evt.set()
            [s.join() for s in senders]
            stop(signal.SIGTERM)
        else:
            stop(signal.SIGKILL)
            [s.join() for s in senders]
        sent = sum(len(s.sent) for s in senders)
        acked = sum(len(s.acked) for s in senders)
        refused = sum(s.refused for s in senders)
        for s in senders:
            all_sent.update(s.sent)
            all_acked.update(s.acked)
            tr_sent.update(s.traces)
            tr_acked.update(s.traces_acked)
        t = time.time()
        start()
        up_ms = (time.time() - t) * 1000
        problems, present, lost, dup, unacked_present = check(all_sent, all_acked)
        problems += check_traces(tr_sent, tr_acked)
        if refused:
            problems.append(f"{refused} requests were refused while the server was up")
        kind = "SIGTERM" if graceful else "kill -9"
        print(f"round {rnd}: {kind} after {run_for:.2f}s | this round sent {sent}, acked {acked} | total acked {len(all_acked)}, stored {present} "
              f"(of which {unacked_present} in flight at a kill) | lost {lost}, duplicated {dup} | restart {up_ms:.0f} ms, {replay_line(log_pos)}")
        for p in problems:
            print("   PROBLEM:", p)
        failures += len(problems)
    stop(signal.SIGTERM)
    if not args.keep and not failures:
        cleanup_files()
    print(f"\n{args.rounds} crash rounds + 1 clean restart, {len(all_acked)} acknowledged events, {len(tr_acked)} acknowledged traces: " + ("PASS — none lost, none duplicated, rollups and sessions agree with the raw rows" if not failures else f"FAIL — {failures} problems (database kept at {args.db}, log {LOG})"))
    sys.exit(1 if failures else 0)


try:
    main()
finally:
    if proc and proc.poll() is None:
        proc.kill()
