#!/usr/bin/env python3
"""Three servers, one database between them: break them in every way and count.

Starts a cluster of its own (own ports, own databases in a temporary directory). The nodes
reach each other through small proxies in this script, so a "network" can be cut or frozen
without touching the machine's. While uniquely numbered events are sent to all three nodes
from several threads, it

  * kills the leader (kill -9), or a follower, or stops the leader politely (SIGTERM);
  * freezes the leader (SIGSTOP) long enough for another to take over, then wakes it up;
  * cuts the leader off from the others, and heals the cut;
  * wipes a node's disk and lets it join again;
  * changes settings and signs people in along the way.

Then it checks that

  * every event that was answered 202 is in the database exactly once, on EVERY node;
  * the three databases hold the same rows, rollups that agree with them, and the same
    accounts, projects, dashboards and keys;
  * an erasure is carried out on every node, and the erased person is in none of their logs.

    tools/clustertest.py [--quick] [--rounds N] [--seed N] [--keep] [--only join,kill,…]
                         [--port 7770] [--bin target/release/featherstat]

It prints how long each takeover took, seen from a client. Exit status 0 = all of the above.
Standard library only.
"""
import argparse, http.client, json, os, random, re, shutil, signal, socket, subprocess, sys, tempfile, threading, time, urllib.error, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--rounds", type=int, default=6, help="random failures after the scripted ones")
ap.add_argument("--threads", type=int, default=6)
ap.add_argument("--port", type=int, default=7770, help="uses this port and the eight after it")
ap.add_argument("--bin", default="target/release/featherstat")
ap.add_argument("--dir", default=None)
ap.add_argument("--seed", type=int, default=None)
ap.add_argument("--log-mb", default="16")
ap.add_argument("--quick", action="store_true", help="no random rounds")
ap.add_argument("--only", default="", help="scripted failures to run, comma-separated")
ap.add_argument("--keep", action="store_true")
args = ap.parse_args()
if args.seed is None:
    args.seed = random.randrange(1 << 30)
rng = random.Random(args.seed)
DIR = args.dir or tempfile.mkdtemp(prefix="featherstat-cluster-")
os.makedirs(DIR, exist_ok=True)
SITE = "clustertest"
N = 3
WEB = [args.port + i for i in range(N)]           # what visitors use
REAL = [args.port + 3 + i for i in range(N)]      # where a node listens for the others
# the address the nodes know each other by: a proxy in this script
NAME = [args.port + 6 + i for i in range(N)]
PEERS = ",".join(f"127.0.0.1:{p}" for p in NAME)
ADMIN = ("admin@example.com", "correct horse battery 9")
failures = []
t_start = time.time()


def say(text):
    print(f"[{time.time() - t_start:6.1f}s] {text}", flush=True)


def fail(text):
    failures.append(text)
    say("FAIL " + text)


# ------------------------------------------------------------------ the network


class Proxy(threading.Thread):
    """Passes connections for node `i` on. While a node is cut off, connections to it are
    refused, and so are the ones it opens itself (`caller` finds out whose they are)."""

    def __init__(self, i):
        super().__init__(daemon=True)
        self.i = i
        self.pairs = set()
        self.lock = threading.Lock()
        self.srv = socket.socket()
        self.srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.srv.bind(("127.0.0.1", NAME[i]))
        self.srv.listen(128)

    def run(self):
        while True:
            a, addr = self.srv.accept()
            threading.Thread(target=self.serve, args=(a, addr), daemon=True).start()

    def serve(self, a, addr):
        who = caller(addr[1])
        if blocked(who, self.i):
            a.close()
            return
        try:
            b = socket.create_connection(("127.0.0.1", REAL[self.i]), timeout=1)
            b.settimeout(None)
        except OSError:
            a.close()
            return
        for s in (a, b):
            s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        pair = (a, b, who)
        with self.lock:
            self.pairs.add(pair)
        threading.Thread(target=self.pump, args=(b, a, pair), daemon=True).start()
        self.pump(a, b, pair)

    def pump(self, x, y, pair):
        try:
            while True:
                d = x.recv(1 << 18)
                if not d:
                    break
                y.sendall(d)
        except OSError:
            pass
        self.close(pair)

    def close(self, pair):
        with self.lock:
            self.pairs.discard(pair)
        for s in pair[:2]:
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            s.close()


cut_off = set()


def blocked(who, to):
    return to in cut_off or who in cut_off


def caller(port):
    """Which node holds this local port (macOS and Linux: lsof; only asked while a cut is on)."""
    if not cut_off:
        return None
    pids = {str(n.proc.pid): i for i, n in enumerate(nodes) if n.proc and n.proc.poll() is None}
    # one call for all of them: it is slow on a busy machine, and the connection waits for it
    out = subprocess.run(["lsof", "-a", "-p", ",".join(pids), f"-iTCP:{port}", "-n", "-P", "-t"], capture_output=True, text=True).stdout.split()
    return pids[out[0]] if out else None


def cut(i):
    cut_off.add(i)
    for p in proxies:
        for pair in list(p.pairs):
            # who opened a connection made before the cut is not known: all of them are
            # closed, and only the ones of the other nodes can be opened again
            p.close(pair)


def heal():
    cut_off.clear()


# ------------------------------------------------------------------ the nodes


class Node:
    def __init__(self, i):
        self.i, self.proc = i, None
        self.db = f"{DIR}/n{i}/featherstat.duckdb"
        self.log = f"{DIR}/n{i}.log"

    def start(self, *extra, single=False):
        os.makedirs(os.path.dirname(self.db), exist_ok=True)
        env = {k: v for k, v in os.environ.items() if not k.startswith("FEATHERSTAT_")}
        if not single:
            env.update(FEATHERSTAT_CLUSTER_ADDR=f"127.0.0.1:{NAME[self.i]}", FEATHERSTAT_CLUSTER_PEERS=PEERS, FEATHERSTAT_CLUSTER_SECRET="a secret for tests only", FEATHERSTAT_CLUSTER_BIND=f"127.0.0.1:{REAL[self.i]}", FEATHERSTAT_CLUSTER_LOG_MB=args.log_mb)
        env.update(FEATHERSTAT_SETUP_TOKEN="setup-token-for-tests", FEATHERSTAT_INGEST_TOKEN="ingest-token-for-tests", FEATHERSTAT_TRUSTED_PROXIES="127.0.0.1/32", FEATHERSTAT_MEMORY_MB="512", FEATHERSTAT_THREADS="2")
        out = open(self.log, "a")
        self.log_from = os.path.getsize(self.log)
        self.proc = subprocess.Popen([args.bin, "--db", self.db, "serve", "--port", str(WEB[self.i]), *extra], stdout=out, stderr=subprocess.STDOUT, env=env)
        out.close()

        self.started = time.time()

    def identity(self):
        """The node's own number, as its last start wrote it to the log ("" = still starting)."""
        with open(self.log, encoding="utf-8", errors="replace") as f:
            ids = re.findall(r"cluster: node (\d+) at", f.read()[self.log_from:])
        return ids[-1] if ids else ""

    def signal(self, s):
        self.proc.send_signal(s)

    def kill(self):
        self.signal(signal.SIGKILL)
        self.proc.wait()

    def stop(self):
        self.signal(signal.SIGTERM)
        try:
            self.proc.wait(timeout=40)
        except subprocess.TimeoutExpired:
            fail(f"node {self.i} did not stop within 40 s of SIGTERM")
            self.kill()

    def up(self):
        return self.proc is not None and self.proc.poll() is None

    def wipe(self):
        shutil.rmtree(os.path.dirname(self.db))


class Api:
    """A signed-in browser that talks to one node."""

    def __init__(self, i):
        self.i, self.cookie = i, None

    def __call__(self, method, path, body=None, timeout=15):
        h = {"content-type": "application/json", "x-featherstat-csrf": "1"}
        if self.cookie:
            h["cookie"] = self.cookie
        req = urllib.request.Request(f"http://127.0.0.1:{WEB[self.i]}{path}", None if body is None else json.dumps(body).encode(), h, method=method)
        with urllib.request.urlopen(req, timeout=timeout) as r:
            c = r.headers.get("set-cookie")
            if c:
                self.cookie = c.split(";")[0]
            return json.loads(r.read() or b"null")

    def retry(self, method, path, body=None, for_s=30):
        t0 = time.time()
        while True:
            try:
                return self(method, path, body)
            except urllib.error.HTTPError as e:
                if e.code != 503 or time.time() - t0 > for_s:
                    raise AssertionError(f"{method} {path}: {e.code} {e.read()[:300]}")
            except (OSError, http.client.HTTPException) as e:
                if time.time() - t0 > for_s:
                    raise AssertionError(f"{method} {path}: {e}")
            time.sleep(0.1)


def status(i):
    """The cluster as node i's visitors see it."""
    a = Api(i)
    a.cookie = admin.cookie
    return a("GET", "/api/health", timeout=10)["cluster"]


def leader_index(for_s=30, not_=None):
    t0 = time.time()
    while time.time() - t0 < for_s:
        for i in range(N):
            if nodes[i].up() and i not in frozen:
                try:
                    c = status(i)
                    if c["state"] == "leader":
                        k = NAME.index(int(c["addr"].rsplit(":", 1)[1]))
                        if k != not_:
                            return k
                except Exception:
                    pass
        time.sleep(0.05)
    raise AssertionError("no leader")


def whole(for_s=90):
    """Wait until all three vote, are in touch, and have everything."""
    t0 = time.time()
    c = None
    while time.time() - t0 < for_s:
        try:
            c = status(leader_index())
            # (the leader takes a moment to notice that a node is gone: ask for this run of each)
            known = {n["id"]: n for n in c["nodes"]}
            now = [known.get(x.identity(), {}) for x in nodes]
            fresh = all(n.get("this") or (n.get("seen_ms") is not None and n["seen_ms"] / 1000 < time.time() - x.started) for x, n in zip(nodes, now))
            if len(known) == N and fresh and all(n["voter"] and n["up"] and (n["behind"] or 0) < 50 for n in now):
                return time.time() - t0
        except Exception:
            pass
        time.sleep(0.1)
    raise AssertionError(f"the cluster is not whole after {for_s} s: {json.dumps(c)}")


# ------------------------------------------------------------------ the visitors


class Sender(threading.Thread):
    counter = 0
    lock = threading.Lock()

    def __init__(self, idx):
        super().__init__(daemon=True)
        self.idx = idx
        self.r = random.Random(args.seed + idx)
        self.sent, self.acked, self.refused, self.broken = [], [], 0, 0
        self.halt = threading.Event()

    def run(self):
        conn, node, k = None, self.idx % N, 0
        while not self.halt.is_set():
            k += 1
            if k % 40 == 0:
                node = self.r.randrange(N)
                conn = conn and conn.close()
            n = self.r.choice([1, 1, 2, 5, 20])
            with Sender.lock:
                a = Sender.counter
                Sender.counter += n
            ids = list(range(a, a + n))
            v = self.r.randrange(60)
            body = json.dumps({"events": [{"site": SITE, "name": self.r.choice(["pageview", "pageview", "click"]), "visitor": f"v{v}", "user_id": f"user-{v}", "path": f"/ct/{i}", "props": {"plan": self.r.choice(["a", "b"])}} for i in ids]})
            self.sent.extend(ids)
            try:
                if conn is None:
                    conn = http.client.HTTPConnection("127.0.0.1", WEB[node], timeout=12)
                conn.request("POST", "/api/ingest/events", body, {"content-type": "application/json", "authorization": "Bearer ingest-token-for-tests"})
                r = conn.getresponse()
                data = r.read()
                if r.status == 202 and json.loads(data).get("accepted") == n:
                    self.acked.extend(ids)
                else:
                    self.refused += 1
                    conn = conn.close()
                    time.sleep(0.05)
            except Exception:
                self.broken += 1
                conn = conn and conn.close()
                node = (node + 1) % N
                time.sleep(0.05)
            time.sleep(0.004)


class Probe(threading.Thread):
    """One small event every 25 ms to a node that is up: how long is nobody answering?"""

    def __init__(self):
        super().__init__(daemon=True)
        self.ok = [time.time()]
        self.avoid = set()
        self.halt = threading.Event()

    def run(self):
        i = 0
        while not self.halt.is_set():
            i = (i + 1) % N
            if i in self.avoid or not nodes[i].up():
                continue
            try:
                c = http.client.HTTPConnection("127.0.0.1", WEB[i], timeout=1.0)
                c.request("POST", "/api/ingest/logs", json.dumps({"logs": [{"service": "probe", "message": "x"}]}), {"content-type": "application/json", "authorization": "Bearer ingest-token-for-tests"})
                r = c.getresponse()
                r.read()
                if r.status == 202:
                    self.ok.append(time.time())
                if i % 2:
                    t = time.time_ns()
                    span = {"traceId": f"{t:032x}", "spanId": f"{t:016x}", "name": "probe", "kind": 1, "startTimeUnixNano": str(t), "endTimeUnixNano": str(t + 10**6)}
                    c.request("POST", "/v1/traces", json.dumps({"resourceSpans": [{"scopeSpans": [{"spans": [span]}]}]}), {"content-type": "application/json", "authorization": "Bearer ingest-token-for-tests"})
                    c.getresponse().read()
                c.close()
            except Exception:
                pass
            time.sleep(0.025)

    def gap_since(self, t):
        """The longest time without an answer after `t`."""
        ts = [t] + [x for x in self.ok if x > t] + [time.time()]
        return max(b - a for a, b in zip(ts, ts[1:]))


# ------------------------------------------------------------------ what goes wrong

frozen = set()
takeovers = {}


def note(kind, t0, settle=2.0):
    """After a failure at t0: wait for service, keep the length of the interruption."""
    time.sleep(settle)
    t1 = time.time()
    while probe.ok[-1] < t1 - 0.5 and time.time() - t1 < 60:
        time.sleep(0.05)
    if probe.ok[-1] <= t0:
        fail(f"{kind}: nobody answers after {time.time() - t0:.0f} s")
        return
    gap = probe.gap_since(t0)
    takeovers.setdefault(kind, []).append(gap)
    say(f"  {kind}: {gap:.2f} s without an answer")


def do_kill_leader():
    k = leader_index()
    t0 = time.time()
    nodes[k].kill()
    note("leader killed", t0, 5)
    nodes[k].start()


def do_stop_leader():
    k = leader_index()
    t0 = time.time()
    nodes[k].stop()
    note("leader stopped politely", t0)
    nodes[k].start()


def do_kill_follower():
    k = rng.choice([i for i in range(N) if i != leader_index()])
    t0 = time.time()
    nodes[k].kill()
    note("follower killed", t0)
    nodes[k].start()


def do_freeze_leader():
    k = leader_index()
    t0 = time.time()
    frozen.add(k)
    probe.avoid.add(k)
    nodes[k].signal(signal.SIGSTOP)
    note("leader frozen", t0, 6)
    nodes[k].signal(signal.SIGCONT)
    frozen.discard(k)
    probe.avoid.discard(k)


def do_cut_leader():
    k = leader_index()
    t0 = time.time()
    cut(k)
    note("leader cut off", t0, 6)
    # the one that is alone must not pretend: it takes nothing and answers nothing. It starts
    # over as a follower, so for a moment nobody listens; after that it says 503
    a = Api(k)
    a.cookie = admin.cookie
    t1, said = time.time(), None
    while said != 503 and time.time() - t1 < 15:
        try:
            a("GET", "/api/health", timeout=12)
            said = 200
        except urllib.error.HTTPError as e:
            said = e.code
        except (OSError, http.client.HTTPException) as e:
            said = e
            time.sleep(0.1)
            continue
        if said != 503:
            break
    if said == 200:
        fail(f"node {k} is cut off from the others and still answers")
    elif said != 503:
        fail(f"a node that is cut off should say 503, not {said}")
    heal()


def do_wipe():
    k = rng.choice([i for i in range(N) if i != leader_index()])
    nodes[k].kill()
    nodes[k].wipe()
    t0 = time.time()
    nodes[k].start()
    s = whole(120)
    say(f"  node {k} lost its disk and is a full member again after {time.time() - t0:.1f} s")


def do_wipe_leader():
    k = leader_index()
    t0 = time.time()
    nodes[k].kill()
    nodes[k].wipe()
    note("leader killed, its disk lost", t0, 5)
    nodes[k].start()


def do_all_down():
    for n in nodes:
        n.kill()
    time.sleep(0.3)
    t0 = time.time()
    for n in nodes:
        n.start()
    note("all three killed at once", t0, 2)


def do_flap():
    k = rng.choice([i for i in range(N) if i != leader_index()])
    for _ in range(5):
        nodes[k].kill()
        nodes[k].start()
        time.sleep(rng.uniform(0.2, 1.6))
    say(f"  node {k} was killed five times in a row while catching up")


KINDS = {"flap": do_flap, "kill": do_kill_leader, "follower": do_kill_follower, "stop": do_stop_leader, "freeze": do_freeze_leader, "cut": do_cut_leader, "wipe": do_wipe, "wipe-leader": do_wipe_leader, "all": do_all_down}


# ------------------------------------------------------------------ the count


def compare():
    """Start each database alone and look into it."""
    META = {"meta_auth_users": "id, email, name, role, pw", "meta_projects": "id, slug, name, removed_at", "meta_sources": "id, slug", "meta_auth_keys": "id, name, hash, revoked_at", "meta_dashboards": "id, doc, updated_at", "meta_settings": "id, doc", "meta_sites": "id, doc", "meta_auth_invites": "id, hash", "meta_monitors": "id, doc", "meta_audit": "seq, action, target"}
    reads = {
        "events": "SELECT count(*), count(DISTINCT path), sum(hash(ts, site, name, visitor_id, user_id, path, session_id, props))::VARCHAR FROM events",
        "event ids": f"SELECT CAST(substr(path, 5) AS INTEGER) FROM events WHERE site = '{SITE}' AND path LIKE '/ct/%'",
        "logs": f"SELECT count(*), sum(hash(ts, service, message))::VARCHAR FROM logs WHERE ts < {until}",
        "metrics": f"SELECT count(*) FROM metrics WHERE ts < {until}",
        "spans": f"SELECT count(*), sum(hash(ts, trace_id, span_id, name))::VARCHAR FROM spans WHERE ts < {until}",
        "sessions": "SELECT count(*), sum(pageviews), sum(events) FROM sessions",
        "wrong session counters": "SELECT count(*) FROM sessions s JOIN (SELECT session_id, count(*) n FROM events WHERE name NOT IN ('engage', 'web_vital') GROUP BY 1) e USING (session_id) WHERE s.events <> e.n",
        "session rows": "SELECT count(DISTINCT session_id) FROM events",
    }
    got = []
    for n in nodes:
        out = {}
        for name, q in reads.items():
            out[name] = query(n.db, q)
        for t, cols in META.items():
            out[t] = query(n.db, f"SELECT count(*), sum(hash({cols}))::VARCHAR FROM {t}")
        got.append(out)
    return got


def query(db, sql):
    r = subprocess.run([args.bin, "--db", db, "peek", sql], capture_output=True, text=True)
    if r.returncode:
        raise AssertionError(f"{db}: {r.stderr[-600:]}")
    return json.loads(r.stdout)


def in_the_logs(text):
    """Files of the replicated log and the ingest journal that contain `text` as a whole word."""
    hits = []
    for n in nodes:
        for d in (n.db + ".raft", n.db + ".journal"):
            for f in os.listdir(d):
                with open(os.path.join(d, f), "rb") as h:
                    if re.search(re.escape(text.encode()) + rb"(?![0-9])", h.read()):
                        hits.append(os.path.relpath(os.path.join(d, f), DIR))
    return hits


def rollups_agree(i):
    a = Api(i)
    a.cookie = admin.cookie
    for ds, agg, field in [("events", "count", None), ("events", "uniq", "visitor_id"), ("sessions", "count", None)]:
        q = {"shape": "scalar", "series": [{"key": "a", "dataset": ds, "agg": agg, "field": field, "filter": f"site:{SITE}"}]}
        v = []
        for raw in (True, False):
            body = {"from": int((t_start - 3600) * 1000), "to": int(time.time() * 1000) + 60_000, "tz_offset_min": int(-time.timezone / 60), "raw_only": raw, "queries": [q]}
            v.append(a.retry("POST", "/api/query", body)["results"][0].get("values", [{}])[0].get("value"))
        if v[0] != v[1] or not v[0]:
            fail(f"node {i} leading: {ds} {agg}: {v[0]} counted from raw rows, {v[1]} from rollups")


nodes = [Node(i) for i in range(N)]
proxies = [Proxy(i) for i in range(N)]
admin = Api(0)
probe = Probe()
senders = [Sender(i) for i in range(args.threads)]


def main():
    say(f"seed {args.seed}, files in {DIR}")
    for p in proxies:
        p.start()
    # the first node has been a single server for a while: that data is the cluster's
    nodes[0].start(single=True)
    admin.retry("POST", "/api/setup", {"email": ADMIN[0], "name": "Admin", "password": ADMIN[1], "token": "setup-token-for-tests"})
    if not admin.cookie:
        admin.retry("POST", "/api/login", {"email": ADMIN[0], "password": ADMIN[1]})
    req = urllib.request.Request(f"http://127.0.0.1:{WEB[0]}/api/ingest/events", json.dumps({"events": [{"site": SITE, "name": "pageview", "visitor": "early", "path": f"/before/{i}"} for i in range(100)]}).encode(), {"content-type": "application/json", "authorization": "Bearer ingest-token-for-tests"})
    assert urllib.request.urlopen(req).status == 202
    nodes[0].stop()
    t0 = time.time()
    for n in nodes:
        n.start()
    time.sleep(1)
    whole()
    say(f"a single server became a cluster of three in {time.time() - t0:.1f} s")
    probe.start()
    for s in senders:
        s.start()
    time.sleep(1.5)

    kinds = [k for k in args.only.split(",") if k] or ["kill", "stop", "follower", "freeze", "cut", "wipe", "wipe-leader", "all", "flap"]
    if not args.quick and not args.only:
        kinds += [rng.choice(["kill", "kill", "follower", "stop", "freeze", "cut"]) for _ in range(args.rounds)]
    boards = []
    for n, kind in enumerate(kinds):
        whole()
        say(f"{kind} …")
        # a setting that is confirmed must survive what comes right after it, and so must the sign-in
        i = rng.randrange(N)
        api = Api(i)
        api.cookie = admin.cookie
        d = api.retry("POST", "/api/dashboards", {"title": f"Round {n}", "widgets": []})
        boards.append(d["id"])
        KINDS[kind]()
        have = {x["id"] for x in admin.retry("GET", "/api/dashboards")["dashboards"]}
        if not set(boards) <= have:
            fail(f"after {kind}: confirmed dashboards are gone: {set(boards) - have}")
    say(f"whole again after {whole():.1f} s")
    time.sleep(1.0)
    for s in senders:
        s.halt.set()
    probe.halt.set()
    for s in senders:
        s.join(20)

    # an erasure reaches every node
    marker = "user-7"
    r = admin.retry("POST", "/api/admin/privacy/erase", {"user_id": marker})
    say(f"erased {r['deleted'].get('events')} events of one person")
    erased = r["deleted"].get("events", 0)
    whole()
    for i in range(N):  # every node leads once and answers from its own rollups
        time.sleep(3)
        k = leader_index()
        rollups_agree(k)
        if i < N - 1:
            nodes[k].stop()
            leader_index(not_=k)
            nodes[k].start()
            whole()
    # what the servers measure about themselves goes on while they stop one after the other
    global until
    until = int(time.time() * 1000)
    time.sleep(4)
    for n in reversed(nodes):
        n.stop()

    acked = {i for s in senders for i in s.acked}
    sent = {i for s in senders for i in s.sent}
    got = compare()
    for i, g in enumerate(got):
        ids = [r[0] for r in g.pop("event ids")]
        have = set(ids)
        if len(ids) != len(have):
            fail(f"node {i}: {len(ids) - len(have)} events are there twice")
        lost = acked - have
        if len(lost) > erased:
            fail(f"node {i}: {len(lost) - erased} acknowledged events are missing")
        if have - sent:
            fail(f"node {i}: events nobody sent")
        g["ids"] = hash(frozenset(have))
        if g["wrong session counters"][0][0]:
            fail(f"node {i}: {g['wrong session counters'][0][0]} sessions do not add up to their events")
    for k in got[0]:
        if any(g[k] != got[0][k] for g in got):
            fail(f"the databases differ in {k}: {[g[k] for g in got]}")
    left = in_the_logs(marker)
    if left:
        fail(f"the erased person is still in {left}")
    say(f"sent {len(sent):,}, acknowledged {len(acked):,}, refused {sum(s.refused for s in senders)}, cut connections {sum(s.broken for s in senders)}")
    for i, n in enumerate(nodes):
        log = open(n.log, encoding="utf-8", errors="replace").read()
        for bad in ("panicked", "giving up", "an erasure failed"):
            if bad in log:
                fail(f"node {i}'s log says '{bad}': {n.log}")
    print()
    for kind, v in takeovers.items():
        print(f"  {kind:32} {len(v)}x   without an answer for {min(v):.2f} to {max(v):.2f} s")
    print()


code = 1
try:
    main()
    code = 1 if failures else 0
except AssertionError as e:
    fail(str(e))
finally:
    for n in nodes:
        if n.up():
            n.signal(signal.SIGCONT)
            n.kill()
    if code == 0 and not args.keep and not args.dir:
        shutil.rmtree(DIR, ignore_errors=True)
print("PASS" if code == 0 else f"FAILED ({len(failures)}), seed {args.seed}, files in {DIR}\n  " + "\n  ".join(failures))
sys.exit(code)
