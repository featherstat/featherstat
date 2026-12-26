#!/usr/bin/env python3
"""Find out how much one Featherstat node takes: ramp the ingest rate and watch what gives.

For each target rate (events per second) this sends, for `--step` seconds, a
mix shaped like a real product: browser beacons to /e one at a time (each with
its own client address, user agent and beacon id), server-side event batches
to /api/ingest/events, and request / log / metric batches scaled from the
event rate the way `featherstat seed` scales them. While the load runs it
asks the server once a second how it is doing (/api/health: journal, writer,
rollup watermarks) and every two seconds sends a standard ten-widget dashboard
batch to /api/query, so the report says what the load does to answers.

    tools/loadtest.py --start --rates 1000,2000,5000,10000,20000        # own server, own database
    tools/loadtest.py --url http://127.0.0.1:7761 --pid 1234 --rates 5000 --step 60
    tools/loadtest.py --start --mix beacons --rates 500,1000,2000,4000   # only small beacons

Per step: achieved events/s and rows/s, ack latency percentiles per kind of
request, refusals (429/503), the writer's flush time and backlog, how far the
rollup job is behind, resident memory, and dashboard answer times under load.
A step "gives" when less than 90% of the target was accepted, more than 1% of
requests were refused, or rows were still waiting for the writer five seconds
after the step ended; the ramp stops there unless --no-stop.

The generator is Python: it needs CPU too. Each step reports "generator lag"
— how far behind its own schedule it fell. When that is high while acks are
fast, the generator (or the machine both share) is the limit, not the server.

`--start` runs the server with the rate limits and the rows/s circuit breaker
off (they are protections, default 50 beacons/s per address, 2000/s per site
and 50,000 rows/s overall), so the numbers are the engine's.

Standard library only.
"""
import argparse, json, math, multiprocessing as mp, os, random, re, shutil, signal, socket, subprocess, sys, threading, time, urllib.request

MIN, HOUR, DAY = 60_000, 3_600_000, 86_400_000
UAS = [
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1",
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
]
COUNTRIES = ["US", "GB", "DE", "FR", "NL", "IN", "CA", "BR", "AU", "JP", "ES", "SE", "PL", "SG", "MX", "IT", "KR", "NG", "ZA", "AE", "IE", "AR", "TR", "CH", "AT", "BE", "DK", "NO", "FI", "PT"]
SOURCES = [("https://www.google.com/", ""), ("", ""), ("https://x.com/", ""), ("https://www.linkedin.com/", ""), ("https://github.com/", ""), ("https://news.ycombinator.com/", ""), ("https://www.reddit.com/", ""), ("https://www.google.com/", "utm_source=google&utm_medium=cpc&utm_campaign=brand-search"), ("", "utm_source=newsletter&utm_medium=email&utm_campaign=product-updates"), ("https://duckduckgo.com/", "")]
NAMES = [(44, "pageview"), (26, "engage"), (6, "search"), (5, "report_viewed"), (4, "project_opened"), (3, "web_vital"), (3, "filter_applied"), (2, "export_started"), (2, "outbound"), (2, "invite_sent"), (1, "signup"), (1, "login"), (1, "download")]
SERVICES = ["web", "api", "worker"]
LEVELS = [(70, "info"), (15, "debug"), (10, "warn"), (5, "error")]
METRICS = ["system.cpu.user", "system.cpu.system", "system.mem.used_pct", "system.disk.used_pct", "system.load.1", "system.net.rx_bytes", "system.net.tx_bytes", "app.queue.depth", "app.jobs.running", "app.cache.hit_ratio", "db.connections", "db.replication_lag_ms"]


def weighted(rng, items):
    total = sum(w for w, _ in items)
    x = rng.random() * total
    for w, v in items:
        x -= w
        if x < 0:
            return v
    return items[-1][1]


class Vocab:
    """The shape of the data: how many distinct paths, cities, routes … there are."""

    def __init__(self, args):
        n = args.paths
        self.paths = ["/", "/pricing", "/features", "/signup", "/login", "/changelog", "/about", "/app", "/app/reports", "/app/team", "/app/billing"]
        self.paths += [f"/blog/post-{i}" for i in range(max(0, n // 10))] + [f"/docs/page-{i}" for i in range(max(0, n // 10))]
        self.paths += [f"/app/projects/{i}" for i in range(max(0, n - len(self.paths)) // 2)]
        self.paths += [f"/app/reports/{i}" for i in range(max(0, n - len(self.paths)))]
        self.cities = [(COUNTRIES[i % len(COUNTRIES)], f"City {i}") for i in range(args.cities)]
        self.routes = [("GET", "/api/v1/projects"), ("GET", "/api/v1/projects/:id"), ("POST", "/api/v1/projects"), ("GET", "/api/v1/reports/:id"), ("GET", "/api/v1/search"), ("POST", "/api/v1/events"), ("GET", "/healthz")]
        self.routes += [(("GET", "POST", "PUT", "DELETE")[i % 4], f"/api/v1/resource{i}/:id") for i in range(max(0, args.routes - len(self.routes)))]
        self.hosts = [f"host-{i:02d}" for i in range(args.hosts)]


def zipf_pick(rng, items):
    # most traffic on a few values, a long tail on the rest
    return items[min(len(items) - 1, int(len(items) * rng.random() ** 3))]


# ------------------------------------------------------------------ requests on the wire


def http_request(host, path, body, extra=b""):
    return b"POST " + path + b" HTTP/1.1\r\nHost: " + host + b"\r\nContent-Type: application/json\r\n" + extra + b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body


class Conn:
    def __init__(self, addr):
        self.addr = addr
        self.sock = None
        self.buf = b""

    def connect(self):
        self.sock = socket.create_connection(self.addr, timeout=15)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.buf = b""

    def request(self, data):
        if self.sock is None:
            self.connect()
        self.sock.sendall(data)
        buf = self.buf
        while True:
            i = buf.find(b"\r\n\r\n")
            if i >= 0:
                break
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("closed")
            buf += chunk
        head, rest = buf[:i], buf[i + 4 :]
        status = int(head[9:12])
        m = re.search(rb"content-length: *(\d+)", head, re.I)
        n = int(m.group(1)) if m else 0
        while len(rest) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("closed")
            rest += chunk
        self.buf = rest[n:]
        return status, rest[:n]

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass
        self.sock = None


# ------------------------------------------------------------------ what is sent


class EventBatches:
    """Server-side events from a moving population of visitors: each sends a handful of events, then a new one takes its place."""

    def __init__(self, rng, vocab, args, host, tag):
        self.rng, self.v, self.args, self.host, self.tag = rng, vocab, args, host, tag
        self.n = 0
        self.pool = [self.visitor() for _ in range(max(50, args.batch * 4))]
        self.rows = args.batch

    def visitor(self):
        rng = self.rng
        self.n += 1
        country, city = zipf_pick(rng, self.v.cities)
        ref, utm = rng.choice(SOURCES)
        ua = rng.choice(UAS)
        d = {"visitor": f"{self.tag}-{self.n}", "site": self.args.site, "hostname": "demo.example", "country": country, "city": city, "ua": ua, "referrer": ref, "lang": "en-US"}
        if utm:
            d.update(dict(kv.split("=") for kv in utm.split("&")))
        if rng.random() < self.args.signed_in:
            d["user_id"] = f"u{rng.randrange(self.args.users)}"
        return [json.dumps(d)[1:-1], rng.randint(2, 14)]

    def next(self):
        rng, out = self.rng, []
        for _ in range(self.rows):
            i = rng.randrange(len(self.pool))
            vis = self.pool[i]
            name = weighted(rng, NAMES)
            path = zipf_pick(rng, self.v.paths)
            extra = ""
            if name == "report_viewed":
                extra = ',"value":%d,"props":{"kind":"%s","plan":"%s"}' % (rng.randint(100, 50000), rng.choice(["funnel", "retention", "trend", "table"]), rng.choice(["free", "pro", "team"]))
            elif name == "search":
                extra = ',"props":{"scope":"%s","results":%d}' % (rng.choice(["projects", "reports", "docs", "all"]), rng.randint(0, 40))
            elif name == "engage":
                extra = ',"duration_ms":%d,"scroll":%d' % (rng.randint(1000, 90000), rng.randint(5, 100))
            out.append('{%s,"name":"%s","path":"%s"%s}' % (vis[0], name, path, extra))
            vis[1] -= 1
            if vis[1] <= 0:
                self.pool[i] = self.visitor()
        return http_request(self.host, b"/api/ingest/events", ("[" + ",".join(out) + "]").encode()), self.rows


class Beacons:
    """Browser beacons: one event per request, a client address and user agent per visitor, a beacon id per request."""

    def __init__(self, rng, vocab, args, host, tag):
        self.rng, self.v, self.args, self.host, self.tag = rng, vocab, args, host, tag
        self.seq = 0
        self.rows = 1
        self.pool = [self.visitor() for _ in range(400)]

    def visitor(self):
        rng = self.rng
        ip = "%d.%d.%d.%d" % (rng.randint(11, 99), rng.randint(0, 255), rng.randint(0, 255), rng.randint(1, 254))
        country, city = zipf_pick(rng, self.v.cities)
        head = ("User-Agent: %s\r\nX-Forwarded-For: %s\r\nCF-IPCountry: %s\r\nCF-IPCity: %s\r\n" % (rng.choice(UAS), ip, country, city)).encode()
        ref, utm = rng.choice(SOURCES)
        uid = ',"uid":"u%d"' % rng.randrange(self.args.users) if rng.random() < self.args.signed_in else ""
        return [head, ref, utm, uid, rng.randint(2, 14)]

    def next(self):
        rng = self.rng
        i = rng.randrange(len(self.pool))
        vis = self.pool[i]
        self.seq += 1
        name = "pageview" if rng.random() < 0.6 else "engage"
        url = "https://demo.example" + zipf_pick(rng, self.v.paths) + ("?" + vis[2] if vis[2] else "")
        extra = ',"d":%d,"sc":%d' % (rng.randint(1000, 90000), rng.randint(5, 100)) if name == "engage" else ""
        body = '{"n":"%s","u":"%s","s":"%s","r":"%s","l":"en-US","t":"Europe/Berlin","i":"%s%d"%s%s}' % (name, url, self.args.site, vis[1], self.tag, self.seq, vis[3], extra)
        vis[4] -= 1
        if vis[4] <= 0:
            self.pool[i] = self.visitor()
        return http_request(self.host, b"/e", body.encode(), vis[0]), 1


class Prebuilt:
    """Request, log and metric batches: no identity in them, so a few hundred bodies are built once and sent in turn."""

    def __init__(self, kind, rng, vocab, args, host, tag):
        self.i = 0
        n = {"requests": args.batch_requests, "logs": args.batch_logs, "metrics": args.batch_logs}[kind]
        self.rows = n
        self.bodies = []
        for _ in range(40):
            rows = []
            for _ in range(n):
                if kind == "requests":
                    method, route = zipf_pick(rng, vocab.routes)
                    status = weighted(rng, [(90, 200), (3, 201), (2, 304), (2, 404), (1, 400), (1, 500), (1, 503)])
                    rows.append({"service": rng.choice(SERVICES), "host": rng.choice(vocab.hosts), "kind": "http" if rng.random() < 0.85 else "vendor", "method": method, "route": route, "status": status, "duration_ms": round(rng.lognormvariate(3, 1), 2), "bytes": rng.randint(200, 60000)})
                elif kind == "logs":
                    rows.append({"service": rng.choice(SERVICES), "host": rng.choice(vocab.hosts), "level": weighted(rng, LEVELS), "message": "%s request %d for project %d took %d ms" % (rng.choice(["handled", "queued", "retried", "timeout on", "cache miss for"]), rng.randrange(10**9), rng.randrange(5000), rng.randint(1, 900)), "attrs": {"trace": "%016x" % rng.getrandbits(64), "tenant": rng.randrange(400)}})
                else:
                    rows.append({"name": rng.choice(METRICS), "host": rng.choice(vocab.hosts), "service": rng.choice(SERVICES), "value": round(rng.random() * 100, 3)})
            self.bodies.append(http_request(host, b"/api/ingest/" + kind.encode(), json.dumps(rows, separators=(",", ":")).encode()))

    def next(self):
        self.i += 1
        return self.bodies[self.i % len(self.bodies)], self.rows


# ------------------------------------------------------------------ one generator process


def sender(kind, gen, rate, start, stop_at, addr, out, lock):
    """Send what `gen` produces at `rate` requests/s on one connection, on a fixed schedule (open loop)."""
    conn = Conn(addr)
    lat, sent, rows, refused, errors, lag_max, k = [], 0, 0, {}, 0, 0.0, 0
    period = 1.0 / rate
    t0 = start + random.random() * period
    while True:
        due = t0 + k * period
        now = time.time()
        if due >= stop_at:
            break
        if due > now:
            time.sleep(due - now)
        else:
            lag_max = max(lag_max, now - due)
            if now - due > 1.0:
                # hopelessly behind: skip what could not be sent rather than burst later
                k = int((now - t0) / period)
        k += 1
        data, n = gen.next()
        t = time.perf_counter()
        try:
            status, body = conn.request(data)
        except Exception:
            errors += 1
            conn.close()
            time.sleep(0.05)
            continue
        lat.append((time.perf_counter() - t) * 1000)
        sent += 1
        if status == 202 and (kind != "beacons" or b'"accepted":1' in body):
            rows += n
        else:
            key = str(status) if status != 202 else "dropped"
            refused[key] = refused.get(key, 0) + 1
    conn.close()
    with lock:
        o = out.setdefault(kind, {"lat": [], "sent": 0, "rows": 0, "refused": {}, "errors": 0, "lag": 0.0})
        o["lat"] += lat
        o["sent"] += sent
        o["rows"] += rows
        o["errors"] += errors
        o["lag"] = max(o["lag"], lag_max)
        for key, v in refused.items():
            o["refused"][key] = o["refused"].get(key, 0) + v


def generator(idx, args, plan, start, stop_at, q):
    """One process: `plan` is {kind: (requests per second, connections)} for this process."""
    rng = random.Random(args.seed * 1000 + idx + int(start))
    random.seed(idx + int(start * 1000))
    vocab = Vocab(args)
    host = f"{args.host}:{args.port}".encode()
    out, lock, threads = {}, threading.Lock(), []
    for kind, (rate, conns) in plan.items():
        for c in range(conns):
            tag = f"{int(start) % 100000:x}{idx:x}{c:x}{kind[0]}"
            r2 = random.Random(rng.random())
            gen = EventBatches(r2, vocab, args, host, tag) if kind == "events" else Beacons(r2, vocab, args, host, tag) if kind == "beacons" else Prebuilt(kind, r2, vocab, args, host, tag)
            threads.append(threading.Thread(target=sender, args=(kind, gen, rate / conns, start, stop_at, (args.host, args.port), out, lock)))
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    for o in out.values():
        # enough for percentiles, small enough to pass back
        if len(o["lat"]) > 20000:
            o["lat"] = random.sample(o["lat"], 20000)
    q.put(out)


def plan_for(args, rate):
    """{kind: (requests/s, connections)} for the whole generator, for `rate` events per second."""
    share = {"mixed": args.beacon_share, "beacons": 1.0, "batches": 0.0, "events": 0.0}[args.mix]
    reqs = {}
    if share > 0:
        reqs["beacons"] = rate * share
    if share < 1:
        reqs["events"] = rate * (1 - share) / args.batch
    if args.mix in ("mixed", "batches"):
        reqs["requests"] = rate * args.requests_per_event / args.batch_requests
        reqs["logs"] = rate * args.logs_per_event / args.batch_logs
        reqs["metrics"] = rate * args.metrics_per_event / args.batch_logs
    plan = {}
    for kind, r in reqs.items():
        if r <= 0:
            continue
        # a connection carries a request at a time: allow 20 ms per beacon, 50 ms per batch
        conns = math.ceil(r * (0.02 if kind == "beacons" else 0.05))
        plan[kind] = (r, max(1, min(conns, args.max_conns)))
    return plan


def split(plan, procs):
    """Spread the plan's connections over the generator processes."""
    per = [dict() for _ in range(procs)]
    for kind, (rate, conns) in plan.items():
        conns = max(conns, 1)
        for i in range(procs):
            c = conns // procs + (1 if i < conns % procs else 0)
            if c:
                per[i][kind] = (rate * c / conns, c)
    return [p for p in per if p]


# ------------------------------------------------------------------ watching the server


def get_json(url, body=None, timeout=20):
    req = urllib.request.Request(url, json.dumps(body).encode() if body is not None else None, {"content-type": "application/json", "x-featherstat-csrf": "1"})
    return json.load(urllib.request.urlopen(req, timeout=timeout))


def s(dataset, agg, field=None, flt="", key="a"):
    return {"key": key, "dataset": dataset, "agg": agg, "field": field, "filter": flt}


PV = "name:pageview"
DASHBOARD = [
    {"id": "visitors+pageviews", "shape": "timeseries", "series": [s("events", "uniq", None, PV), s("events", "count", None, PV, "b")], "compare": "previous"},
    {"id": "visitors", "shape": "scalar", "series": [s("events", "uniq", None, PV)], "compare": "previous"},
    {"id": "top pages", "shape": "table", "series": [s("events", "uniq", None, PV), s("events", "count", None, PV, "b")], "group_by": ["path"], "limit": 12},
    {"id": "sources", "shape": "table", "series": [s("events", "uniq", None, PV)], "group_by": ["source"], "limit": 10},
    {"id": "countries", "shape": "table", "series": [s("events", "uniq", None, PV)], "group_by": ["country"], "limit": 250},
    {"id": "bounce", "shape": "scalar", "series": [s("sessions", "avg", "bounce")], "compare": "previous"},
    {"id": "request rate", "shape": "timeseries", "series": [s("requests", "rate", None, "kind:http")], "group_by": ["status_class"]},
    {"id": "latency", "shape": "timeseries", "series": [s("requests", "p50", "duration_ms", "kind:http"), s("requests", "p95", "duration_ms", "kind:http", "b"), s("requests", "p99", "duration_ms", "kind:http", "c")]},
    {"id": "log levels", "shape": "timeseries", "series": [s("logs", "count")], "group_by": ["level"]},
    {"id": "cpu by host", "shape": "timeseries", "series": [s("metrics", "avg", "value", "name:system.cpu.user")], "group_by": ["host"]},
]


def pct(v, p):
    if not v:
        return float("nan")
    v = sorted(v)
    return v[min(len(v) - 1, int(round((len(v) - 1) * p)))]


def rss_mb(pid):
    try:
        return int(subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout.strip() or 0) / 1024
    except Exception:
        return 0.0


def cpu_s(pid):
    """CPU seconds the process has used so far (user + system)."""
    try:
        t = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
        parts = t.replace("-", ":").split(":")
        secs = 0.0
        for p in parts:
            secs = secs * 60 + float(p)
        return secs
    except Exception:
        return 0.0


class Monitor(threading.Thread):
    def __init__(self, url, pid, tz):
        super().__init__(daemon=True)
        self.url, self.pid, self.tz = url, pid, tz
        self.stop = threading.Event()
        self.health, self.widget_ms, self.trip_ms, self.rss, self.errors = [], [], [], [], 0

    def run(self):
        k = 0
        while not self.stop.is_set():
            t = time.time()
            try:
                h = get_json(self.url + "/api/health", timeout=10)
                h["_t"] = t
                self.health.append(h)
            except Exception:
                self.errors += 1
            if self.pid:
                self.rss.append(rss_mb(self.pid))
            if k % 2 == 1:
                now = int(time.time() * 1000)
                span = HOUR if k % 4 == 1 else DAY
                try:
                    t0 = time.perf_counter()
                    r = get_json(self.url + "/api/query", {"from": now - span, "to": now, "tz_offset_min": self.tz, "queries": DASHBOARD})
                    self.trip_ms.append((time.perf_counter() - t0) * 1000)
                    for x in r["results"]:
                        if "error" in x:
                            self.errors += 1
                        else:
                            self.widget_ms.append(x["meta"]["ms"])
                except Exception:
                    self.errors += 1
            k += 1
            self.stop.wait(max(0.05, 1.0 - (time.time() - t)))


def uptime():
    return subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip().split("load averages:")[-1].strip()


# ------------------------------------------------------------------ the server, when we run it


class Server:
    def __init__(self, args):
        self.args, self.proc, self.log = args, None, None

    def files(self):
        db = self.args.db
        return [db, db + ".wal", db + ".salt", db + ".log"]

    def wipe(self):
        for p in self.files():
            if os.path.exists(p):
                os.remove(p)
        shutil.rmtree(self.args.db + ".journal", ignore_errors=True)
        shutil.rmtree(os.path.join(os.path.dirname(self.args.db) or ".", "backups-loadtest"), ignore_errors=True)

    def start(self):
        a = self.args
        self.log = open(a.db + ".log", "a")
        env = dict(os.environ, FEATHERSTAT_ACK=a.ack, FEATHERSTAT_BEACON_RATE_IP="0", FEATHERSTAT_BEACON_RATE_SITE="0", FEATHERSTAT_MAX_ROWS_PER_S="0", FEATHERSTAT_FLUSH_MS=str(a.flush_ms))
        for k in ("FEATHERSTAT_PASSWORD", "FEATHERSTAT_INGEST_TOKEN", "FEATHERSTAT_BACKUP_EVERY", "FEATHERSTAT_TOKEN"):
            env.pop(k, None)
        for kv in a.env:
            k, _, v = kv.partition("=")
            env[k] = v
        t0 = time.time()
        self.proc = subprocess.Popen([a.bin, "--db", a.db, "--threads", str(a.threads), "--memory-mb", str(a.memory_mb), "serve", "--demo", "--port", str(a.port)], stdout=self.log, stderr=subprocess.STDOUT, env=env)
        for _ in range(6000):
            if self.proc.poll() is not None:
                sys.exit(f"server exited with {self.proc.returncode}; see {a.db}.log")
            try:
                urllib.request.urlopen(f"http://{a.host}:{a.port}/api/health", timeout=1).read()
                return time.time() - t0
            except Exception:
                time.sleep(0.05)
        sys.exit("server did not come up")

    def stop(self, sig=signal.SIGINT):
        if self.proc and self.proc.poll() is None:
            t0 = time.time()
            self.proc.send_signal(sig)
            try:
                self.proc.wait(timeout=120)
            except subprocess.TimeoutExpired:
                self.proc.kill()
            self.proc = None
            return time.time() - t0
        return 0.0

    def disk_mb(self):
        db = self.args.db
        total = sum(os.path.getsize(p) for p in (db, db + ".wal") if os.path.exists(p))
        j = db + ".journal"
        jt = sum(os.path.getsize(os.path.join(j, f)) for f in os.listdir(j)) if os.path.isdir(j) else 0
        return total / 1e6, jt / 1e6


# ------------------------------------------------------------------ main


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--url", help="a running server to load (it must accept the load: see the rate limits above)")
    ap.add_argument("--pid", type=int, help="the server's process id, for memory and CPU (with --url)")
    ap.add_argument("--start", action="store_true", help="start an own server on --port with --db (a new, empty database unless --reuse)")
    ap.add_argument("--bin", default="target/release/featherstat")
    ap.add_argument("--db", default="data/t-scale-load.duckdb")
    ap.add_argument("--port", type=int, default=7761)
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--ack", default="durable", choices=["durable", "fast"])
    ap.add_argument("--threads", type=int, default=4, help="DuckDB threads of the started server")
    ap.add_argument("--memory-mb", type=int, default=3072)
    ap.add_argument("--flush-ms", type=int, default=500)
    ap.add_argument("--env", action="append", default=[], help="KEY=VALUE for the started server (repeatable)")
    ap.add_argument("--reuse", action="store_true", help="with --start: keep what the database already holds")
    ap.add_argument("--keep", action="store_true", help="with --start: leave the database behind")
    ap.add_argument("--restart", action="store_true", help="with --start: stop and start the server at the end and time both")
    ap.add_argument("--rates", default="1000,2000,5000,10000", help="events per second to try, in order")
    ap.add_argument("--step", type=float, default=30, help="seconds per rate")
    ap.add_argument("--mix", default="mixed", choices=["mixed", "beacons", "batches", "events"], help="mixed = beacons + event batches + requests/logs/metrics; beacons = only /e; batches = no beacons; events = event batches only")
    ap.add_argument("--beacon-share", type=float, default=0.2, help="share of events that arrive as single beacons (mixed)")
    ap.add_argument("--requests-per-event", type=float, default=1.5)
    ap.add_argument("--logs-per-event", type=float, default=0.2)
    ap.add_argument("--metrics-per-event", type=float, default=0.4)
    ap.add_argument("--batch", type=int, default=100, help="events per /api/ingest/events request")
    ap.add_argument("--batch-requests", type=int, default=500)
    ap.add_argument("--batch-logs", type=int, default=200)
    ap.add_argument("--procs", type=int, default=4, help="generator processes")
    ap.add_argument("--max-conns", type=int, default=256, help="most connections per kind of request")
    ap.add_argument("--site", default="demo")
    ap.add_argument("--paths", type=int, default=400, help="distinct page paths")
    ap.add_argument("--cities", type=int, default=300)
    ap.add_argument("--routes", type=int, default=60)
    ap.add_argument("--hosts", type=int, default=8)
    ap.add_argument("--users", type=int, default=20000, help="distinct signed-in user ids")
    ap.add_argument("--signed-in", type=float, default=0.3, help="share of visitors with a user id")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--no-stop", action="store_true", help="run every rate even after one gave")
    ap.add_argument("--out", help="write every measurement to this JSON file")
    args = ap.parse_args()
    if not args.start and not args.url:
        ap.error("--start or --url")
    if args.url:
        m = re.match(r"https?://([^:/]+):(\d+)", args.url)
        args.host, args.port = m.group(1), int(m.group(2))
    url = f"http://{args.host}:{args.port}"
    server = None
    pid = args.pid
    if args.start:
        server = Server(args)
        if not args.reuse:
            server.wipe()
        took = server.start()
        pid = server.proc.pid
        print(f"started {args.bin} on :{args.port} in {took:.2f}s  db={args.db}  ack={args.ack}  threads={args.threads}  flush={args.flush_ms}ms")
    try:
        run(args, url, server, pid)
    finally:
        if server:
            server.stop()
            if not args.keep:
                server.wipe()


def run(args, url, server, pid):
    h0 = get_json(url + "/api/health")
    tz = h0.get("tz_offset_min", 0)
    print(f"machine: {os.cpu_count()} cores; load averages before: {uptime()}")
    print(f"mix: {args.mix}; per event: {args.requests_per_event} requests, {args.logs_per_event} logs, {args.metrics_per_event} metrics; beacon share {args.beacon_share if args.mix == 'mixed' else '-'}; {args.paths} paths, {args.cities} cities, {args.routes} routes")
    report = []
    rows0 = sum(h0["rows"].values())
    disk0 = server.disk_mb() if server else (h0["db_bytes"] / 1e6, 0)
    for rate in [float(x) for x in args.rates.split(",")]:
        plan = plan_for(args, rate)
        per_proc = split(plan, args.procs)
        mon = Monitor(url, pid, tz)
        start = time.time() + 1.5
        stop_at = start + args.step
        q = mp.Queue()
        procs = [mp.Process(target=generator, args=(i, args, p, start, stop_at, q)) for i, p in enumerate(per_proc)]
        before = get_json(url + "/api/health")
        cpu0 = cpu_s(pid) if pid else 0
        for p in procs:
            p.start()
        time.sleep(max(0, start - time.time()))
        mon.start()
        outs = [q.get(timeout=args.step + 120) for _ in procs]
        for p in procs:
            p.join()
        elapsed = time.time() - start
        mon.stop.set()
        mon.join()
        cpu = (cpu_s(pid) - cpu0) / elapsed if pid else float("nan")
        # is anything still waiting for the writer?
        time.sleep(5)
        after = get_json(url + "/api/health")
        backlog_after = after["journal"]["lsn"] - after["journal"]["applied_lsn"]
        drain = 0.0
        t_drain = time.time()
        while after["journal"]["lsn"] != after["journal"]["applied_lsn"] and time.time() - t_drain < 120:
            time.sleep(0.5)
            after = get_json(url + "/api/health")
            drain = time.time() - t_drain
        kinds = {}
        for o in outs:
            for kind, v in o.items():
                k = kinds.setdefault(kind, {"lat": [], "sent": 0, "rows": 0, "refused": {}, "errors": 0, "lag": 0.0})
                k["lat"] += v["lat"]
                k["sent"] += v["sent"]
                k["rows"] += v["rows"]
                k["errors"] += v["errors"]
                k["lag"] = max(k["lag"], v["lag"])
                for a, b in v["refused"].items():
                    k["refused"][a] = k["refused"].get(a, 0) + b
        ev_rows = sum(kinds.get(k, {}).get("rows", 0) for k in ("beacons", "events"))
        all_rows = sum(k["rows"] for k in kinds.values())
        sent = sum(k["sent"] for k in kinds.values())
        refused = sum(sum(k["refused"].values()) + k["errors"] for k in kinds.values())
        w0, w1 = before.get("writer", {}), after.get("writer", {})
        flushes = max(1, w1.get("flushes", 0) - w0.get("flushes", 0))
        wd = lambda k: (w1.get(k, 0) - w0.get(k, 0))
        backlog = [h["journal"]["backlog_rows"] for h in mon.health]
        # the minute watermark trails the clock by 10–70 s when the rollup job keeps up
        wm_lag = [(h["_t"] * 1000 - h["watermarks"][0]) / 1000 for h in mon.health]
        max_flush = max([h.get("writer", {}).get("max_flush_ms", 0) for h in mon.health] + [0])
        max_rollup = max([h.get("writer", {}).get("max_rollup_ms", 0) for h in mon.health] + [0])
        step = {
            "target_events_s": rate,
            "events_s": ev_rows / args.step,
            "rows_s": all_rows / args.step,
            "requests_s": sent / args.step,
            "refused": refused,
            "kinds": {k: {"requests_s": v["sent"] / args.step, "rows_s": v["rows"] / args.step, "conns": plan[k][1], "p50": pct(v["lat"], 0.5), "p95": pct(v["lat"], 0.95), "p99": pct(v["lat"], 0.99), "max": max(v["lat"] or [0]), "refused": v["refused"], "errors": v["errors"], "generator_lag_s": v["lag"]} for k, v in kinds.items()},
            "writer": {"flushes": flushes, "avg_flush_ms": (wd("prepare_ms") + wd("journal_wait_ms") + wd("stage_ms") + wd("sql_ms")) / flushes, "max_flush_ms": max_flush, "prepare_ms": wd("prepare_ms") / flushes, "journal_wait_ms": wd("journal_wait_ms") / flushes, "stage_ms": wd("stage_ms") / flushes, "sql_ms": wd("sql_ms") / flushes, "rows_per_flush": wd("rows") / flushes, "rollup_runs": wd("rollup_runs"), "max_rollup_ms": max_rollup, "checkpoints": wd("checkpoints"), "checkpoint_ms": wd("checkpoint_ms")},
            "backlog_rows_max": max(backlog or [0]),
            "backlog_records_5s_after": backlog_after,
            "drain_s": drain,
            "wm_lag_s_max": max(wm_lag or [0]),
            "rss_mb": max(mon.rss or [0]),
            "cpu_cores": cpu,
            "open_sessions": w1.get("open_sessions"),
            "first_seen_entries": w1.get("first_seen_entries"),
            "idempotency_keys": w1.get("idempotency_keys"),
            "query": {"widgets": len(mon.widget_ms), "under_10ms_pct": 100 * sum(1 for x in mon.widget_ms if x < 10) / max(1, len(mon.widget_ms)), "p50": pct(mon.widget_ms, 0.5), "p95": pct(mon.widget_ms, 0.95), "max": max(mon.widget_ms or [0]), "dashboard_trip_p50": pct(mon.trip_ms, 0.5), "dashboard_trip_p95": pct(mon.trip_ms, 0.95), "errors": mon.errors},
            "load": uptime(),
        }
        gave = []
        if step["events_s"] < 0.9 * rate:
            gave.append(f"accepted {step['events_s'] / rate * 100:.0f}% of the target")
        if refused > 0.01 * max(1, sent):
            gave.append(f"{refused} of {sent} requests refused or failed")
        if backlog_after > 0 and drain > 5:
            gave.append(f"writer still {drain:.0f}s behind after the step")
        if step["wm_lag_s_max"] > 150:
            gave.append(f"rollup job {step['wm_lag_s_max']:.0f}s behind")
        step["gave"] = gave
        report.append(step)
        print(f"\n== target {rate:,.0f} events/s for {args.step:.0f}s ==   load averages: {step['load']}")
        print(f"  accepted {step['events_s']:,.0f} events/s, {step['rows_s']:,.0f} rows/s in {step['requests_s']:,.0f} requests/s; refused/failed {refused}")
        for k, v in step["kinds"].items():
            ref = f"  refused {v['refused']}" if v["refused"] or v["errors"] else ""
            print(f"  {k:<9} {v['requests_s']:>8,.0f} req/s on {v['conns']:>3} conns   ack ms p50 {v['p50']:>7.2f}  p95 {v['p95']:>7.2f}  p99 {v['p99']:>8.2f}  max {v['max']:>8.1f}   generator lag {v['generator_lag_s']:.2f}s{ref}")
        w = step["writer"]
        print(f"  writer    {w['flushes']} flushes of {w['rows_per_flush']:,.0f} rows: avg {w['avg_flush_ms']:.1f} ms (prepare {w['prepare_ms']:.1f}, journal wait {w['journal_wait_ms']:.1f}, stage {w['stage_ms']:.1f}, sql {w['sql_ms']:.1f}), max {w['max_flush_ms']:.0f} ms; backlog max {step['backlog_rows_max']:,} rows; drain after step {drain:.1f}s")
        print(f"  rollups   {w['rollup_runs']} runs, slowest {w['max_rollup_ms']:.0f} ms; minute watermark at most {step['wm_lag_s_max']:.0f}s behind the clock (10–70 is normal); checkpoints {w['checkpoints']} ({w['checkpoint_ms']:.0f} ms)")
        print(f"  server    RSS {step['rss_mb']:,.0f} MB, {cpu:.1f} cores busy; open sessions {step['open_sessions']}, first-seen entries {step['first_seen_entries']}, idempotency keys {step['idempotency_keys']}")
        qd = step["query"]
        print(f"  queries   {qd['widgets']} widget answers during the load: {qd['under_10ms_pct']:.1f}% under 10 ms, p50 {qd['p50']:.2f}, p95 {qd['p95']:.2f}, max {qd['max']:.1f} ms; whole dashboard round trip p50 {qd['dashboard_trip_p50']:.1f}, p95 {qd['dashboard_trip_p95']:.1f} ms; errors {qd['errors']}")
        if gave:
            print("  GAVE: " + "; ".join(gave))
            if not args.no_stop:
                break
    # what it all cost on disk
    summary = {"steps": report}
    try:
        urllib.request.urlopen(urllib.request.Request(url + "/api/sql", json.dumps({"sql": "CHECKPOINT"}).encode(), {"content-type": "application/json", "x-featherstat-csrf": "1"}), timeout=120).read()
    except Exception:
        pass
    h1 = get_json(url + "/api/health")
    rows1 = sum(h1["rows"].values())
    disk1 = server.disk_mb() if server else (h1["db_bytes"] / 1e6, h1["journal"]["bytes"] / 1e6)
    added = rows1 - rows0
    ev_added = h1["rows"]["events"] - h0["rows"]["events"]
    print(f"\nstored {added:,} rows ({ev_added:,} events); database file {disk0[0]:.0f} → {disk1[0]:.0f} MB, journal {disk1[1]:.0f} MB")
    if added > 0:
        print(f"  = {(disk1[0] - disk0[0]) / added * 1e6:.0f} MB per million rows of this mix, {(disk1[0] - disk0[0]) / max(1, ev_added) * 1e6:.0f} MB per million events with everything that comes with them")
        summary["mb_per_million_rows"] = (disk1[0] - disk0[0]) / added * 1e6
        summary["mb_per_million_events"] = (disk1[0] - disk0[0]) / max(1, ev_added) * 1e6
    summary["rows"] = h1["rows"]
    if server and args.restart:
        down = server.stop()
        up = server.start()
        print(f"restart: clean stop {down:.2f}s, start to first answer {up:.2f}s with {rows1:,} rows ({disk1[0]:.0f} MB)")
        summary["restart"] = {"stop_s": down, "start_s": up}
    print(f"load averages after: {uptime()}")
    if args.out:
        json.dump(summary, open(args.out, "w"), indent=1)
        print("wrote", args.out)


if __name__ == "__main__":
    main()
