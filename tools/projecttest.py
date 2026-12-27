#!/usr/bin/env python3
"""Projects, sources and roles, end to end (docs/PROJECTS.md).

Starts servers of its own in a scratch directory and checks:

  * first start: nothing is served and no events are accepted until an admin exists;
    setup from this machine directly, from elsewhere with the token; demo mode;
  * roles: for EVERY route in auth::POLICY (read from src/auth.rs), who is let in —
    nobody, a viewer, an editor, an admin, a read key, an ingest key;
  * two projects with two sources each: the key decides project and source, a sender
    cannot file data under another (what it names is replaced), removed sources and
    projects refuse their keys and keep their rows;
  * project- and source-scoped answers of every query-type route equal hand-written SQL
    over the raw rows;
  * SQL cannot leave the database; the last admin cannot be removed, demoted or disabled;
    invitations; the command line;
  * both migrations — a database from before (accounts in its own tables, no project or
    source columns) and one with a `.platform` directory of the organizations build —
    with identical query answers before and after;
  * moving a project: export from a server with two projects, import into a fresh server
    and into one that already has a project of that name; same answers on both sides,
    equal to the raw rows; nothing of the other project; the source's key works on the
    new server; a damaged export is refused and changes nothing.

    tools/projecttest.py --port 7771 --dir /some/scratch/dir     # build first

Standard library only. Uses --port and --port+1.
"""
import argparse, base64, hashlib, http.client, json, os, re, shutil, signal, socket, subprocess, sys, time, urllib.parse

ap = argparse.ArgumentParser()
ap.add_argument("--bin", default="target/release/featherstat")
ap.add_argument("--port", type=int, default=7771)
ap.add_argument("--dir", default="data/t-projecttest")
ap.add_argument("--keep", action="store_true")
ap.add_argument("--verbose", action="store_true")
args = ap.parse_args()

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.chdir(ROOT)
BIN = os.path.abspath(args.bin)
DIR = os.path.abspath(args.dir)
SETUP_TOKEN = "setup-token-for-the-test"
PW = "a long test password 1!"
PROXIED = {"X-Forwarded-For": "203.0.113.9"}  # how a request through a reverse proxy looks
MIN, HOUR, DAY = 60_000, 3_600_000, 86_400_000
procs = {}
HAND = {}  # port → the credentials hand-written SQL is run with
fails = []
checks = 0
PORT = args.port


def ok(cond, what):
    global checks
    checks += 1
    if not cond:
        fails.append(what)
        print("  FAIL", what)
    elif args.verbose:
        print("  ok  ", what)
    return cond


def section(name):
    print(f"\n== {name}")


def clean_env(extra=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith("FEATHERSTAT_")}
    env.update(extra or {})
    return env


def db_of(sub):
    return os.path.join(DIR, sub, "main.duckdb")


def start(sub, env_extra=None, argv=None, port=None, expect_exit=False):
    d = os.path.join(DIR, sub)
    os.makedirs(d, exist_ok=True)
    port = port or args.port
    env = clean_env({"FEATHERSTAT_DB": db_of(sub), "FEATHERSTAT_PORT": str(port), "FEATHERSTAT_SETUP_TOKEN": SETUP_TOKEN, "FEATHERSTAT_MEMORY_MB": "512", "FEATHERSTAT_THREADS": "2", "FEATHERSTAT_FLUSH_MS": "200"})
    env.update(env_extra or {})
    p = subprocess.Popen([BIN, "serve"] + (argv or []), env=env, stdout=open(os.path.join(d, "server.log"), "a"), stderr=subprocess.STDOUT)
    if expect_exit:
        try:
            return p.wait(20)
        except subprocess.TimeoutExpired:
            p.kill()
            return None
    procs[port] = p
    for _ in range(600):
        try:
            if call("GET", "/api/health", port=port)[0] == 200:
                return p
        except OSError:
            pass
        if p.poll() is not None:
            sys.exit(f"the server exited at once: see {d}/server.log")
        time.sleep(0.1)
    sys.exit("the server did not come up")


def stop(port=None):
    p = procs.pop(port or args.port, None)
    if p and p.poll() is None:
        p.send_signal(signal.SIGINT)
        try:
            p.wait(60)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()


def cli(sub, *argv, env_extra=None):
    r = subprocess.run([BIN, "--db", db_of(sub), "--memory-mb", "512", "--threads", "2", *argv], env=clean_env(env_extra), capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr


def log_text(sub):
    return open(os.path.join(DIR, sub, "server.log")).read()


def call(method, path, body=None, cred=None, headers=None, csrf=True, raw=None, port=None):
    """→ (status, json-or-None, response headers, text). `cred`: None, {"cookie": …} or {"key": …}."""
    h = {}
    if csrf:
        h["X-Featherstat-CSRF"] = "1"
    data = None
    if raw is not None:
        data = raw
    elif body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
    if cred and "cookie" in cred:
        h["Cookie"] = "fs_session=" + cred["cookie"]
    if cred and "key" in cred:
        h["Authorization"] = "Bearer " + cred["key"]
    h.update(headers or {})
    c = http.client.HTTPConnection("127.0.0.1", port or PORT, timeout=180)
    c.request(method, path, data, h)
    r = c.getresponse()
    text = r.read().decode("utf-8", "replace")
    c.close()
    try:
        j = json.loads(text)
    except ValueError:
        j = None
    return r.status, j, r.headers, text


def cookie_of(h):
    m = re.search(r"fs_session=([0-9a-f]+)", h.get("Set-Cookie", "") or "")
    return {"cookie": m.group(1)} if m else None


def login(email, password=PW):
    st, j, h, _ = call("POST", "/api/login", {"email": email, "password": password})
    return cookie_of(h) if st == 200 else None


def ws_status(cred, path="/api/live"):
    s = socket.create_connection(("127.0.0.1", PORT), timeout=10)
    lines = [f"GET {path} HTTP/1.1", f"Host: 127.0.0.1:{PORT}", "Upgrade: websocket", "Connection: Upgrade", "Sec-WebSocket-Version: 13", "Sec-WebSocket-Key: " + base64.b64encode(os.urandom(16)).decode()]
    if cred and "cookie" in cred:
        lines.append("Cookie: fs_session=" + cred["cookie"])
    if cred and "key" in cred:
        lines.append("Authorization: Bearer " + cred["key"])
    s.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
    status = int(s.recv(4096).split(b" ")[1])
    s.close()
    return status


def policy():
    """auth::POLICY as [(method, path, access)], access ∈ open anyone view edit admin sql person."""
    src = open("src/auth.rs").read()
    table = src[src.index("pub static POLICY"):src.index("static UNLISTED")]
    names = {"Access::Open": "open", "Access::Anyone": "anyone", "VIEW": "view", "EDIT": "edit", "ADMIN": "admin", "Access::Sql": "sql", "Access::Person": "person"}
    out = []
    for m in re.finditer(r'(?:read|write|note|own)\("([A-Z]+)", "([^"]+)", ([A-Za-z:]+)', table):
        out.append((m.group(1), m.group(2), names[m.group(3)]))
    for m in re.finditer(r'Rule \{ method: "([A-Z]+)", path: "([^"]+)", access: ([A-Za-z:]+)', table):
        out.append((m.group(1), m.group(2), names[m.group(3)]))
    return out


def routes_in_source():
    found = set()
    for f in ["src/api.rs", "src/otlp.rs", "src/accounts.rs", "src/projects.rs"]:
        for line in open(f):
            if line.lstrip().startswith("//"):
                continue
            for piece in line.split('.route("')[1:]:
                path, rest = piece.split('"', 1)
                for m in ["get", "post", "put", "delete", "options"]:
                    if re.search(r"(?<![A-Za-z0-9_])" + m + r"\(", rest):
                        found.add((m.upper(), path))
    return found


def denied(st, j):
    code = j.get("code") if isinstance(j, dict) else None
    return (st == 401 and code in ("unauthenticated", "bad_key")) or (st == 403 and code in ("forbidden", "setup_required"))


def sql(cred, text, port=None, **scope):
    st, j, _, t = call("POST", "/api/sql" + qs(**scope), {"sql": text}, cred, port=port)
    if st != 200:
        raise RuntimeError(f"sql {st}: {t[:300]}")
    return j["rows"]


def one(cred, text, port=None):
    return sql(cred, text, port=port)[0][0]


def qs(project=None, source=None, **more):
    p = {k: v for k, v in {"project": project, "source": source, **more}.items() if v is not None}
    return ("?" + urllib.parse.urlencode(p)) if p else ""


def query(cred, rng, queries, project=None, source=None, raw=False, port=None):
    st, j, _, t = call("POST", "/api/query" + qs(project, source), {**rng, "raw_only": raw, "queries": queries}, cred, port=port)
    if st != 200:
        raise RuntimeError(f"query {st}: {t[:300]}")
    return j["results"]


def s(dataset, agg, field=None, flt="", key="a"):
    return {"key": key, "dataset": dataset, "agg": agg, "field": field, "filter": flt}


def strip(j, volatile=("meta", "ms")):
    if isinstance(j, dict):
        return {k: strip(v, volatile) for k, v in sorted(j.items()) if k not in volatile}
    if isinstance(j, list):
        return [strip(x, volatile) for x in j]
    return j


def wait_until(f, timeout=30, every=0.25):
    for _ in range(int(timeout / every)):
        if f():
            return True
        time.sleep(every)
    return False


def wait_ready(cred, port=None, timeout=180):
    """Until a rollup rebuild (a migrated or imported database) is over."""
    return wait_until(lambda: call("GET", "/api/health", cred=cred, port=port)[1].get("rebuilding") is False, timeout, 0.5)


# The questions whose answers are compared between servers and against hand-written SQL.
def questions():
    return [
        {"id": "events", "shape": "scalar", "series": [s("events", "count"), s("events", "uniq", None, "", "b"), s("events", "count", None, "name:pageview", "c")]},
        {"id": "pages", "shape": "table", "series": [s("events", "count", None, "name:pageview"), s("events", "uniq", None, "name:pageview", "b")], "group_by": ["path"], "limit": 500},
        {"id": "by_source", "shape": "table", "series": [s("events", "count"), s("events", "uniq", None, "", "b")], "group_by": ["origin"], "limit": 50},
        {"id": "by_name", "shape": "table", "series": [s("events", "count")], "group_by": ["name"], "limit": 100},
        {"id": "traffic", "shape": "table", "series": [s("events", "uniq", None, "name:pageview")], "group_by": ["source"], "limit": 100},
        {"id": "hourly", "shape": "timeseries", "interval": HOUR, "series": [s("events", "count"), s("events", "uniq", None, "", "b")]},
        {"id": "sessions", "shape": "scalar", "series": [s("sessions", "count"), s("sessions", "sum", "bounce", "", "b"), s("sessions", "sum", "pageviews", "", "c")]},
        {"id": "entry", "shape": "table", "series": [s("sessions", "count")], "group_by": ["entry_path"], "limit": 500},
        {"id": "requests", "shape": "scalar", "series": [s("requests", "count"), s("requests", "sum", "duration_ms", "", "b"), s("requests", "count", None, "status_class:5xx", "c")]},
        {"id": "routes", "shape": "table", "series": [s("requests", "count"), s("requests", "max", "duration_ms", "", "b")], "group_by": ["service", "route"], "limit": 500},
        {"id": "logs", "shape": "table", "series": [s("logs", "count")], "group_by": ["level"], "limit": 20},
        {"id": "metrics", "shape": "table", "series": [s("metrics", "count"), s("metrics", "sum", "value", "", "b")], "group_by": ["name"], "limit": 100},
    ]


def by_hand(cred, rng, project=None, source=None, port=None):
    """The same numbers straight from the raw tables, with SQL written here."""
    def where(table):
        w = [f"ts >= {rng['from']}", f"ts < {rng['to']}"]
        if project is not None:
            w.append(f"site = '{project}'")
        if source is not None and table != "checks":
            w.append(f"origin = '{source}'")
        return " and ".join(w)

    def q(text):
        # (whoever asks the question: the raw rows are read by someone who may run SQL)
        return sql(HAND.get(port or PORT, cred), text, port=port)

    def num(x):
        return 0 if x is None else x

    ev, se, rq = where("events"), where("sessions"), where("requests")
    out = {}
    r = q(f"select count(*), (select count(*) from (select distinct visitor_id from events where {ev})), count(*) filter (where name = 'pageview') from events where {ev}")[0]
    out["events"] = [r[0], r[1], r[2]]
    out["pages"] = sorted([p or "", n, u] for p, n, u in q(f"select path, count(*), count(distinct visitor_id) from events where {ev} and name = 'pageview' group by 1"))
    out["by_source"] = sorted([o or "", n, u] for o, n, u in q(f"select origin, count(*), count(distinct visitor_id) from events where {ev} group by 1"))
    out["by_name"] = sorted([n or "", c] for n, c in q(f"select name, count(*) from events where {ev} group by 1"))
    out["traffic"] = sorted([x or "", u] for x, u in q(f"select source, count(distinct visitor_id) from events where {ev} and name = 'pageview' group by 1"))
    out["hourly"] = [sum(c for _, c, _ in rows) for rows in [q(f"select ts - ts % {HOUR}, count(*), 0 from events where {ev} group by 1")]]
    r = q(f"select count(*), sum(bounce), sum(pageviews) from sessions where {se}")[0]
    out["sessions"] = [r[0], num(r[1]), num(r[2])]
    out["entry"] = sorted([p or "", n] for p, n in q(f"select entry_path, count(*) from sessions where {se} group by 1"))
    r = q(f"select count(*), sum(duration_ms), count(*) filter (where status_class = '5xx') from requests where {rq}")[0]
    out["requests"] = [r[0], num(r[1]), r[2]]
    out["routes"] = sorted([sv or "", rt or "", n, mx] for sv, rt, n, mx in q(f"select service, route, count(*), max(duration_ms) from requests where {rq} group by 1, 2"))
    out["logs"] = sorted([l or "", n] for l, n in q(f"select level, count(*) from logs where {where('logs')} group by 1"))
    out["metrics"] = sorted([n or "", c, v] for n, c, v in q(f"select name, count(*), sum(value) from metrics where {where('metrics')} group by 1"))
    return out


def shaped(results):
    """A /api/query answer in the shape of `by_hand`."""
    out = {}
    for r in results:
        if "error" in r:
            out[r["id"]] = "error: " + str(r["error"])
        elif r["shape"] == "scalar":
            out[r["id"]] = [v["value"] or 0 for v in r["values"]]
        elif r["shape"] == "table":
            out[r["id"]] = sorted([(c if c is not None else "") if i < len(r["columns"]) and r["columns"][i]["kind"] == "group" else c for i, c in enumerate(row)] for row in r["rows"])
        else:
            out[r["id"]] = [sum(v or 0 for v in x["values"]) for x in r["series"] if x["key"] == "a"]
    return out


def near(a, b):
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(near(x, y) for x, y in zip(a, b))
    if isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool):
        return abs(a - b) <= 1e-6 * max(1.0, abs(a), abs(b))
    return a == b


def same_as_raw(cred, rng, label, project=None, source=None, port=None):
    """The fast answer, the raw_only answer and hand-written SQL agree, question by question."""
    # (the server's measurements of itself can land between the asking: then all are asked again)
    for attempt in range(3):
        fast = shaped(query(cred, rng, questions(), project, source, port=port))
        slow = shaped(query(cred, rng, questions(), project, source, raw=True, port=port))
        # (by hand: names by which rows are stored — the scope may have been given as UUIDs)
        hand = by_hand(cred, rng, project if project is None or "-" not in project or len(project) != 36 else None, source, port=port) if not (project and len(project) == 36) else None
        if all(near(fast[k], slow[k]) and (hand is None or near(fast[k], hand[k])) for k in fast):
            break
        time.sleep(0.5)
    good = True
    for k in fast:
        if not near(fast[k], slow[k]):
            good = ok(False, f"{label}: '{k}' from rollups differs from raw rows: {str(fast[k])[:160]} vs {str(slow[k])[:160]}") and good
        if hand is not None and not near(fast[k], hand[k]):
            good = ok(False, f"{label}: '{k}' differs from hand-written SQL: {str(fast[k])[:160]} vs {str(hand[k])[:160]}") and good
    ok(good, f"{label}: {len(fast)} questions agree with the raw rows")
    return fast


def send(kind, rows, key, port=None, expect=202):
    st, j, _, t = call("POST", f"/api/ingest/{kind}", rows, {"key": key} if key else None, port=port)
    if st != expect:
        raise RuntimeError(f"ingest {kind}: {st} {t[:200]}")
    return j


def fill(keys, now, tag=""):
    """Different, known data through each of four source keys."""
    def ev(i, name, path, plat, **more):
        return {"name": name, "path": path, "visitor": f"{tag}{plat}-{i % 23}", "ts": now - (i * 37_000) % (110 * MIN), "platform": plat, "referrer": "https://news.example/" if i % 4 == 0 else "", **more}
    n = {}
    n["a_web"] = send("events", [ev(i, "pageview" if i % 3 else "signup", f"/a/{i % 7}", "web", props={"plan": ["free", "pro"][i % 2]}) for i in range(180)], keys["a_web"])["accepted"]
    n["a_api_ev"] = send("events", [ev(i, "job_done", "/jobs", "server") for i in range(40)], keys["a_api"])["accepted"]
    send("requests", [{"service": "admin-service", "route": f"/v1/r{i % 5}", "method": "GET", "status": 500 if i % 17 == 0 else 200, "duration_ms": 5 + i % 90, "ts": now - i * 9_000 % (110 * MIN)} for i in range(240)], keys["a_api"])
    send("logs", [{"service": "admin-service", "level": ["info", "warn", "error"][i % 3], "message": f"alpha line {i}", "ts": now - i * 20_000 % (110 * MIN)} for i in range(90)], keys["a_api"])
    send("metrics", [{"name": "queue.depth", "host": "a-1", "service": "admin-service", "value": i % 13, "ts": now - i * 30_000 % (110 * MIN)} for i in range(60)], keys["a_api"])
    n["b_ios"] = send("events", [ev(i, "pageview" if i % 2 else "purchase", f"/b/{i % 5}", "ios", value=i % 9) for i in range(130)], keys["b_ios"])["accepted"]
    send("metrics", [{"name": "db.connections", "host": "b-db", "value": 10 + i % 5, "ts": now - i * 25_000 % (110 * MIN)} for i in range(70)], keys["b_db"])
    send("logs", [{"service": "postgres", "level": "error" if i % 5 == 0 else "info", "message": f"bravo db line {i}", "ts": now - i * 40_000 % (110 * MIN)} for i in range(50)], keys["b_db"])
    send("requests", [{"service": "postgres", "kind": "db", "route": "select", "status": 200, "duration_ms": 1 + i % 7, "ts": now - i * 11_000 % (110 * MIN)} for i in range(100)], keys["b_db"])
    return n


def main():
    global PORT
    if not os.path.exists(BIN):
        sys.exit(f"{BIN}: build it first (cargo build --release)")
    shutil.rmtree(DIR, ignore_errors=True)
    os.makedirs(DIR)
    rules = policy()
    in_source = routes_in_source()
    ok(len(rules) > 100 and {(m, p) for m, p, _ in rules} == in_source, f"the policy table read from the source covers every route ({len(rules)} rules, {len(in_source)} routes; differing: {sorted({(m, p) for m, p, _ in rules} ^ in_source)[:6]})")
    ok(not any("platform" in p or "/orgs" in p or p == "/api/org" or "session/org" in p for _, p, _ in rules), "no route of the organizations layer is left")
    for gone in ["src/platform.rs", "src/tenant.rs", "docs/TENANCY.md", "tools/tenanttest.py"]:
        ok(not os.path.exists(gone), f"{gone} is gone")

    # ------------------------------------------------------------ first start
    section("first start: nothing is shown, nothing is accepted, until an admin exists")
    start("main")
    st, me, _, _ = call("GET", "/api/me")
    ok(st == 200 and me["mode"] == "setup" and not me["authenticated"] and me["setup"]["available"] and not me["setup"]["needs_token"] and "orgs" not in me and "is_super" not in me, f"/api/me asks for setup; from this machine no token is needed: {me}")
    st, su, _, _ = call("GET", "/api/setup", headers=PROXIED)
    ok(st == 200 and su["available"] and su["needs_token"] and su["existing_projects"] == [], f"from elsewhere setup needs the token: {su}")
    closed = 0
    for m, p, access in rules:
        if access in ("view", "edit", "admin", "sql", "person"):
            body = {} if m in ("POST", "PUT") else None
            st = ws_status(None) if p == "/api/live" else call(m, p.replace("{id}", "x").replace("{key}", "x").replace("{kind}", "logs"), body)[0]
            closed += st == 401
            if st != 401:
                ok(False, f"before setup, from this machine, {m} {p} is closed ({st})")
    ok(closed > 80, f"before setup every one of {closed} routes that need a role answers 401")
    ok(call("POST", "/api/ingest/events", [{"name": "early"}])[0] == 503, "before setup ingest accepts nothing (503)")
    ok(call("POST", "/e?k=whatever", {"n": "pageview", "u": "https://example.com/"})[0] == 503, "before setup the beacon accepts nothing")
    ok(call("POST", "/v1/logs", {"resourceLogs": []})[0] == 503, "before setup OTLP accepts nothing")
    first = {"email": "root@example.com", "name": "Root", "password": PW, "project": {"name": "Alpha"}, "source": {"name": "web", "type": "website", "domains": ["alpha.example"]}}
    ok(call("POST", "/api/setup", first, headers=PROXIED)[0] == 403, "setup from elsewhere without the token is refused")
    ok(call("POST", "/api/setup", {**first, "token": "guess"}, headers=PROXIED)[0] == 403, "setup with a wrong token is refused")
    ok(call("POST", "/api/setup", {**first, "password": "short"})[0] == 400, "a short password is refused")
    ok(call("POST", "/api/setup", {**first, "source": {"name": "web", "type": "spaceship"}})[0] == 400, "a source of an unknown type is refused …")
    ok(call("GET", "/api/setup")[1]["existing_projects"] == [] and call("GET", "/api/me")[1]["mode"] == "setup", "… and a refused setup leaves nothing behind")
    st, j, h, _ = call("POST", "/api/setup", {**first, "token": SETUP_TOKEN}, headers=PROXIED)
    root = cookie_of(h)
    ok(st == 200 and root and j["user"]["role"] == "admin" and j["project"]["slug"] == "alpha" and len(j["project"]["id"]) == 36 and j["source"]["slug"] == "web" and j["source"]["type"] == "website" and j["key"]["token"].startswith("fs_ingest_") and j["key"]["token"] in j["snippet"] and 'data-site="alpha"' in j["snippet"] and "https://YOUR-FEATHERSTAT-HOST/t.js" in j["snippet"], f"setup (with the token) creates the admin, the first project and its first source, and shows key and snippet once: {st} {str(j)[:300]}")
    keys = {"a_web": j["key"]["token"]}
    HAND[PORT] = root
    A, A_web = j["project"]["id"], j["source"]["id"]
    ok(call("POST", "/api/setup", {**first, "email": "second@example.com"})[0] == 409, "setup works once")
    st, me, _, _ = call("GET", "/api/me")
    ok(me["mode"] == "accounts" and not me["authenticated"] and not me["setup"]["available"], "after setup this machine has to sign in like everyone else")
    ok(call("GET", "/api/dashboards")[0] == 401 and call("POST", "/api/ingest/events", [{"name": "x"}])[0] == 401, "… and neither data nor ingest is open")
    st, me, _, _ = call("GET", "/api/me", cred=root)
    ok(me["authenticated"] and me["user"]["role"] == "admin" and me["user"]["kind"] == "user" and me["user"]["email"] == "root@example.com", f"who am I: {me['user']}")

    # ------------------------------------------------------------ people and keys
    section("people of each role, keys of each scope")
    people = {"admin": root}
    for role in ["editor", "viewer"]:
        st, j, _, _ = call("POST", "/api/users", {"email": f"{role}@example.com", "name": role, "role": role, "password": PW}, root)
        ok(st == 200 and j["role"] == role and "is_super" not in j and "managed" not in j, f"an admin adds a {role}: {st} {j}")
        people[role] = login(f"{role}@example.com")
        ok(people[role] is not None, f"the {role} signs in")
    st, j, _, _ = call("POST", "/api/keys", {"name": "reader", "scope": "read"}, root)
    read_key = j["token"]
    st, j, _, _ = call("POST", "/api/keys", {"name": "ops", "scope": "admin"}, root)
    admin_key = j["token"]
    st, j, _, _ = call("POST", "/api/keys", {"name": "old style", "scope": "ingest", "project": "alpha"}, root)
    ok(st == 200 and j["project"] == "alpha" and j["source"] is None, f"a key with a project but no source can still be made: {st} {j}")
    project_only_key = j["token"]
    ok(call("POST", "/api/keys", {"name": "x", "scope": "ingest", "project": "nope"}, root)[0] == 400, "… not for a project that does not exist")

    # ------------------------------------------------------------ projects and sources
    section("two projects, two sources each; the key decides project and source")
    st, j, _, _ = call("POST", f"/api/projects/{A}/sources", {"name": "admin-service", "type": "backend_service"}, root)
    ok(st == 200 and j["source"]["slug"] == "admin-service" and j["key"]["token"].startswith("fs_ingest_") and j["key"]["token"] in j["snippet"] and j["key"]["source"] == j["source"]["id"], f"a second source of alpha, with its key: {st} {str(j)[:200]}")
    keys["a_api"], A_api = j["key"]["token"], j["source"]["id"]
    st, j, _, _ = call("POST", "/api/projects", {"name": "Bravo App"}, root)
    ok(st == 200 and j["slug"] == "bravo-app" and j["sources"] == [], f"a second project: {st} {j}")
    B = j["id"]
    ok(call("POST", "/api/projects", {"name": "bravo app"}, root)[0] == 400 and call("POST", "/api/projects", {"name": "x", "slug": "Not A Slug"}, root)[0] == 400, "slugs are unique and plain")
    st, j, _, _ = call("POST", f"/api/projects/{B}/sources", {"name": "iOS app", "slug": "ios", "type": "mobile_app"}, root)
    keys["b_ios"], B_ios = j["key"]["token"], j["source"]["id"]
    st, j, _, _ = call("POST", "/api/projects/bravo-app/sources", {"name": "db", "type": "database"}, root)
    ok(st == 200, f"a project is named by its UUID or its slug: {st}")
    keys["b_db"], B_db = j["key"]["token"], j["source"]["id"]
    ok(call("POST", f"/api/projects/{B}/sources", {"name": "db", "type": "database"}, root)[0] == 400 and call("POST", f"/api/projects/{B}/sources", {"name": "y", "type": "rocket"}, root)[0] == 400, "source slugs are unique in a project; the type is one of five")
    ok(call("POST", f"/api/projects/{A}/sources", {"name": "db", "type": "database"}, people["editor"])[0] == 403, "an editor cannot add a source")

    st, lst, _, text = call("GET", "/api/projects", cred=people["viewer"])
    ok(st == 200 and [p["slug"] for p in lst["projects"]] == ["alpha", "bravo-app"] and [x["slug"] for x in lst["projects"][0]["sources"]] == ["web", "admin-service"], f"everyone signed in sees every project and its sources: {st}")
    ok(not any(k in text for k in keys.values()) and "fs_ingest_" in text and all("{KEY}" in x["snippet_template"] and x["active_keys"] == 1 and len(x["key_prefixes"]) == 1 and keys_starts(keys, x["key_prefixes"][0]) for p in lst["projects"] for x in p["sources"]), "a listed source shows a snippet template and its key's first characters — never a key")
    ok('data-key="{KEY}"' in lst["projects"][0]["sources"][0]["snippet_template"] and "OTEL_EXPORTER_OTLP_ENDPOINT" in lst["projects"][0]["sources"][1]["snippet_template"], "the template is the tracker tag for a website, the exporter settings for a service")
    st, j, _, text = call("GET", f"/api/sources/{A_web}/keys", cred=root)
    ok(st == 200 and len(j["keys"]) == 1 and "token" not in j["keys"][0] and keys["a_web"] not in text and j["keys"][0]["prefix"] == keys["a_web"][:len(j["keys"][0]["prefix"])], "an admin lists a source's keys, without tokens")
    ok(call("GET", f"/api/sources/{A_web}/keys", cred=people["editor"])[0] == 403, "… an editor does not")

    now = int(time.time() * 1000)
    sent = fill(keys, now)
    rng = {"from": now - 2 * HOUR, "to": now + 10 * MIN}
    ok(wait_until(lambda: one(root, "select count(*) from events") == 350 and one(root, "select count(*) from requests") == 340 and one(root, "select count(*) from logs") == 140 and one(root, "select count(*) from metrics where coalesce(service, '') <> 'featherstat'") == 130), "everything that was sent is stored")
    pairs = lambda t: sorted(map(tuple, sql(root, f"select coalesce(site, ''), coalesce(origin, ''), count(*) from {t} where coalesce(service, '') <> 'featherstat' group by 1, 2" if t != "events" and t != "sessions" else f"select site, origin, count(*) from {t} group by 1, 2")))
    ok(pairs("events") == [("alpha", "admin-service", 40), ("alpha", "web", 180), ("bravo-app", "ios", 130)], f"events carry the key's project and source: {pairs('events')}")
    ok(pairs("requests") == [("alpha", "admin-service", 240), ("bravo-app", "db", 100)] and pairs("logs") == [("alpha", "admin-service", 90), ("bravo-app", "db", 50)] and pairs("metrics") == [("alpha", "admin-service", 60), ("bravo-app", "db", 70)], f"… and so do requests, logs and metrics: {pairs('requests')} {pairs('logs')} {pairs('metrics')}")
    got = lambda: {r[0] for r in sql(root, "select distinct site || '/' || coalesce(origin, '?') from sessions")}
    ok(wait_until(lambda: got() == {"alpha/web", "alpha/admin-service", "bravo-app/ios"}, 20), f"sessions carry the source of their events: {got()}")
    ok(one(root, "select count(*) from events where platform = 'server' and origin = 'admin-service'") == 40 and one(root, "select count(*) from events where source = 'news.example'") > 0, "`platform` and the traffic `source` are what they were; the sending source is `origin`")

    section("a sender cannot file data under another project or source")
    j = send("events", [{"name": "spoof", "site": "bravo-app", "origin": "ios", "project": "bravo-app", "platform": "ios", "visitor": "sp1"}, {"name": "spoof", "visitor": "sp2"}], keys["a_web"])
    ok(j["accepted"] == 2 and wait_until(lambda: one(root, "select count(*) from events where name = 'spoof'") == 2) and pairs("events")[1] == ("alpha", "web", 182) and one(root, "select count(*) from events where name = 'spoof' and (site <> 'alpha' or origin <> 'web')") == 0, "an event that names another project and source is stored under the key's own")
    send("requests", [{"service": "postgres", "site": "bravo-app", "project": "bravo-app", "origin": "db", "route": "spoof", "status": 200}], keys["a_api"])
    send("logs", [{"service": "postgres", "site": "bravo-app", "origin": "db", "message": "spoofed line"}], keys["a_api"])
    send("metrics", [{"name": "spoof.metric", "site": "bravo-app", "origin": "db", "value": 1}], keys["a_api"])
    ok(wait_until(lambda: one(root, "select count(*) from metrics where name = 'spoof.metric'") == 1) and sql(root, "select site, origin from requests where route = 'spoof'") == [["alpha", "admin-service"]] and sql(root, "select site, origin from logs where message = 'spoofed line'") == [["alpha", "admin-service"]] and sql(root, "select site, origin from metrics where name = 'spoof.metric'") == [["alpha", "admin-service"]], "… the same for requests, logs and metrics")
    otlp = {"resourceLogs": [{"resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "postgres"}}, {"key": "site", "value": {"stringValue": "bravo-app"}}]}, "scopeLogs": [{"logRecords": [{"timeUnixNano": str(now * 1_000_000), "severityText": "ERROR", "body": {"stringValue": "otlp spoof"}}]}]}]}
    st, _, _, t = call("POST", "/v1/logs", otlp, {"key": keys["a_api"]})
    ok(st == 200 and wait_until(lambda: sql(root, "select site, origin, service from logs where message = 'otlp spoof'") == [["alpha", "admin-service", "postgres"]]), f"OTLP rows get the key's project and source too ({st} {t[:100]})")
    beacon = {"n": "pageview", "u": "https://alpha.example/landing", "s": "bravo-app", "i": "b1"}
    ua = {"User-Agent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15", "Origin": "https://alpha.example"}
    st, j, _, _ = call("POST", "/e?k=" + keys["a_web"], beacon, headers=ua)
    ok(st == 202 and j["accepted"] == 1 and wait_until(lambda: sql(root, "select site, origin, platform from events where path = '/landing'") == [["alpha", "web", "web"]]), f"the beacon: the key (?k=) decides, whatever data-site says ({st} {j})")
    st, j, _, _ = call("POST", "/e?k=" + keys["a_web"], {"n": "pageview", "u": "https://evil.example/landing2"}, headers={**ua, "Origin": "https://evil.example"})
    ok(st == 202 and j.get("dropped") == "origin_not_allowed", f"a website source's allowed domains hold for its key ({st} {j})")
    ok(call("POST", "/e", beacon, headers=ua)[0] == 401 and call("POST", "/e?k=" + read_key, beacon, headers=ua)[0] == 401, "no key, or a key that cannot send: 401")
    j = send("events", [{"name": "po", "site": "bravo-app", "platform": "android", "visitor": "po1"}], project_only_key)
    ok(wait_until(lambda: sql(root, "select site, origin from events where name = 'po'") == [["alpha", "android"]]), "a key with a project but no source: the project is the key's, the source is the row's own platform")
    st, lst, _, _ = call("GET", "/api/projects/alpha/sources", cred=root)
    ok("android" in [x["slug"] for x in lst["sources"]] and [x for x in lst["sources"] if x["slug"] == "android"][0]["type"] == "mobile_app" and [x for x in lst["sources"] if x["slug"] == "android"][0]["active_keys"] == 0, "… and a source seen that way goes on record (without a key)")
    n_alpha_before = one(root, "select count(*) from events where site = 'alpha'")

    # ------------------------------------------------------------ scoped answers
    section("project- and source-scoped answers equal hand-written SQL over the raw rows")
    time.sleep(1.5)
    all_ = same_as_raw(root, rng, "all projects")
    a = same_as_raw(people["viewer"], rng, "project alpha", "alpha")
    b = same_as_raw({"key": read_key}, rng, "project bravo-app", "bravo-app")
    aw = same_as_raw(root, rng, "alpha / web", "alpha", "web")
    aa = same_as_raw(root, rng, "alpha / admin-service", "alpha", "admin-service")
    bd = same_as_raw(root, rng, "bravo-app / db", "bravo-app", "db")
    ok(a["events"][0] + b["events"][0] == all_["events"][0] and a["events"][0] == n_alpha_before and aw["events"][0] + aa["events"][0] + 1 == a["events"][0] and bd["events"][0] == 0 and bd["requests"][0] == 100 and aa["requests"][0] == 241, f"the scopes partition the data: {all_['events']} = {a['events']} + {b['events']}; alpha = web {aw['events']} + admin-service {aa['events']} + 1")
    by_uuid = shaped(query(root, rng, questions(), A, A_web))
    ok(near(by_uuid, aw) if False else all(near(by_uuid[k], aw[k]) for k in aw), "a scope given as UUIDs is the same scope")
    ok(shaped(query(root, rng, questions(), None, A_web))["events"] == aw["events"], "a source's UUID alone says which project it is")
    for bad, why in [(qs("nope"), "unknown project"), (qs("alpha", "nope"), "unknown source"), (qs(None, "web"), "a source slug without a project")]:
        ok(call("POST", "/api/query" + bad, {**rng, "queries": questions()[:1]}, root)[0] == 400, f"{why}: 400, not an unscoped answer")
    # the filter language: project: is site:, the old spelling keeps working, origin: is the source
    f = lambda flt: query(root, rng, [{"id": "x", "shape": "scalar", "series": [s("events", "count", None, flt)]}])[0]["values"][0]["value"]
    ok(f("project:alpha") == f("site:alpha") == a["events"][0] and f("project:alpha origin:web") == aw["events"][0] and f("source:news.example") == one(root, "select count(*) from events where source = 'news.example'"), "filters: project: = site:, origin: is the sending source, source: is still the traffic source")
    r = query(root, rng, [{"id": "x", "shape": "table", "series": [s("events", "count")], "group_by": ["project", "origin"]}])[0]
    ok(sorted(map(tuple, r["rows"])) == sorted((p, o, n) for p, o, n in pairs("events")), f"group by project and source: {r['rows']}")
    st, sch, _, _ = call("GET", "/api/schema", cred=root)
    labels = {d["name"]: {x["name"]: x["label"] for x in d["fields"]} for d in sch["datasets"]}
    ok(labels["events"]["site"] == "Project" and labels["events"]["origin"] == "Source" and labels["events"]["source"] == "Traffic source" and labels["sessions"]["source"] == "Traffic source" and all(labels[d].get("origin") == "Source" and labels[d]["site"] == "Project" for d in ["events", "sessions", "requests", "logs", "metrics"]) and labels["checks"]["site"] == "Project", "schema labels: Project, Source, Traffic source")
    # where the answers come from
    # where the answers come from (counts here: this hour's events were sent out of order, and
    # unique visitors of an open, out-of-order day are counted from raw rows whatever the scope —
    # the seeded database further down checks those)
    counts = [{"id": "n", "shape": "scalar", "series": [s("events", "count")]}, {"id": "pv_by_path", "shape": "table", "series": [s("events", "count", None, "name:pageview")], "group_by": ["path"]},
              {"id": "by_name", "shape": "timeseries", "series": [s("events", "count")], "group_by": ["name"]}, {"id": "by_country", "shape": "table", "series": [s("events", "count")], "group_by": ["country"]}] + [q for q in questions() if q["id"] in ("sessions", "entry", "requests", "routes", "logs", "metrics")]
    src = {r["id"]: r["meta"]["source"] for r in query(root, {"from": rng["from"] - HOUR, "to": rng["to"]}, counts, "alpha", "web")}
    ok(all(v.startswith("rollup") for v in src.values()), f"a project+source dashboard is answered from rollups: {src}")

    # every query-type route takes the scope
    def scoped(method, path, body, project, source=None):
        st, j, _, t = call(method, path + ("&" if "?" in path else "?") + qs(project, source)[1:], body, root)
        if st != 200:
            raise RuntimeError(f"{path}: {st} {t[:200]}")
        return j
    rows = scoped("POST", "/api/rows", {"dataset": "events", **rng, "limit": 1000}, "bravo-app")
    ok(len(rows["rows"]) == 130 and {r[rows["columns"].index("site")] for r in rows["rows"]} == {"bravo-app"}, "rows: scoped")
    rows = scoped("POST", "/api/rows", {"dataset": "logs", **rng, "limit": 1000, "filter": "level:error"}, "bravo-app", "db")
    ok(len(rows["rows"]) == one(root, "select count(*) from logs where site = 'bravo-app' and origin = 'db' and level = 'error'") > 0, "rows: scoped, with a filter of its own")
    vals = scoped("GET", f"/api/values?dataset=events&field=path&from={rng['from']}&to={rng['to']}&limit=200", None, "bravo-app")
    ok({v["value"] for v in vals["values"]} == {f"/b/{i}" for i in range(5)}, f"values: scoped ({[v['value'] for v in vals['values']][:8]})")
    vals = scoped("GET", f"/api/values?dataset=events&field=origin&from={rng['from']}&to={rng['to']}", None, "alpha")
    ok({v["value"] for v in vals["values"]} == {"web", "admin-service", "android"}, "values: the sources of a project")
    fu = scoped("POST", "/api/funnel", {**rng, "steps": [{"filter": "name:pageview"}, {"filter": "name:signup"}]}, "alpha", "web")
    fu_all = scoped("POST", "/api/funnel", {**rng, "steps": [{"filter": "name:pageview"}, {"filter": "name:signup"}]}, None)
    hand = one(root, "select count(distinct visitor_id) from events where name = 'pageview' and site = 'alpha' and origin = 'web'")
    ok(fu["steps"][0]["count"] == hand and fu_all["steps"][0]["count"] == one(root, "select count(distinct visitor_id) from events where name = 'pageview'") > hand, f"funnel: scoped ({fu['steps'][0]['count']} of {fu_all['steps'][0]['count']})")
    re_ = scoped("POST", "/api/retention", {**rng, "start_filter": "", "return_filter": "", "unit": "day", "periods": 2, "actor": "visitor"}, "bravo-app")
    re_all = scoped("POST", "/api/retention", {**rng, "start_filter": "", "return_filter": "", "unit": "day", "periods": 2, "actor": "visitor"}, None)
    tot = lambda r: sum(c.get("size", 0) for c in r.get("cohorts", []))
    ok(0 < tot(re_) < tot(re_all), f"retention: scoped ({tot(re_)} of {tot(re_all)})")
    fl = scoped("POST", "/api/flow", {**rng, "direction": "after", "depth": 2}, "bravo-app")
    ok("/a/" not in json.dumps(fl) and "/b/" in json.dumps(fl), "flow: scoped")
    se = scoped("GET", f"/api/sessions?from={rng['from']}&to={rng['to']}&limit=500", None, "bravo-app", "ios")
    ok(len(se["sessions"]) == one(root, "select count(*) from sessions where site = 'bravo-app' and origin = 'ios'") > 0, "sessions: scoped")
    ex = scoped("POST", "/api/insights/explain", {"from": now - 30 * MIN, "to": now, "series": {"dataset": "events", "agg": "count"}, "compare": {"from": now - 60 * MIN, "to": now - 30 * MIN}}, "bravo-app")
    hand = one(root, f"select count(*) from events where site = 'bravo-app' and ts >= {ex['current']['from']} and ts < {ex['current']['to']}")
    ok(ex["current"]["value"] == hand > 0, f"insights explain: scoped ({ex['current']['value']}, by hand {hand})")
    pv = scoped("POST", "/api/alerts/preview", {"rule": {"query": {"series": [s("events", "count")]}, "condition": {"op": "above", "threshold": 1}, "window_s": 3600, "project": "bravo-app", "source": "ios"}, "from": now - HOUR, "to": now}, None)
    pv_all = scoped("POST", "/api/alerts/preview", {"rule": {"query": {"series": [s("events", "count")]}, "condition": {"op": "above", "threshold": 1}, "window_s": 3600}, "from": now - HOUR, "to": now}, None)
    last = lambda p: max((v for g in p["series"] for v in g["values"] if v is not None), default=None)
    ok(last(pv) is not None and last(pv) <= 130 < last(pv_all), f"alerts preview: the rule's project and source limit it ({last(pv)} of {last(pv_all)}; {list(pv)})")
    r = sql(root, "select count(*) from events where ($project is null or site = $project) and ($source is null or origin = $source)", project="alpha", source="web")
    ok(r[0][0] == aw["events"][0] and one(root, "select count(*) from events where ($project is null or site = $project)") == all_["events"][0], "SQL: $project and $source are the request's scope (NULL without one)")

    # ------------------------------------------------------------ dashboards, alerts, monitors
    section("dashboards pinned to a project; alert rules and monitors with a project")
    st, d, _, _ = call("POST", "/api/dashboards", {"title": "Alpha board", "project": A, "widgets": []}, people["editor"])
    ok(st == 200 and d["project"] == A, f"a dashboard keeps its pin: {st}")
    st, d2, _, _ = call("POST", "/api/dashboards", {"title": "Follows the picker", "widgets": []}, people["editor"])
    ok(call("POST", "/api/dashboards", {"title": "x", "project": "nope"}, people["editor"])[0] == 400, "… not to a project that does not exist")
    st, d3, _, _ = call("POST", "/api/dashboards", {"title": "By slug", "project": "bravo-app", "source": "ios"}, people["editor"])
    ok(st == 200 and d3["project"] == B and d3["source"] == B_ios, "a pin given by slug is stored as the UUID")
    st, l, _, _ = call("GET", "/api/dashboards", cred=people["viewer"])
    by = {x["title"]: x for x in l["dashboards"]}
    ok(by["Alpha board"]["project"] == A and by["Follows the picker"]["project"] is None and by["By slug"]["source"] == B_ios, "the list says which dashboards are pinned")
    st, l, _, _ = call("GET", "/api/dashboards?project=alpha", cred=people["viewer"])
    titles = {x["title"] for x in l["dashboards"]}
    ok("Alpha board" in titles and "Follows the picker" in titles and "By slug" not in titles, "?project= lists that project's dashboards and the unpinned ones")
    rule = {"name": "bravo purchases", "query": {"series": [s("events", "count", None, "name:purchase")]}, "condition": {"op": "above", "threshold": 1000000}, "window_s": 3600, "project": "bravo-app"}
    st, al, _, t = call("POST", "/api/alerts", rule, people["editor"])
    ok(st == 200 and al["project"] == B and al["source"] is None, f"an alert rule with a project (stored as its UUID): {st} {t[:120]}")
    ok(call("POST", "/api/alerts", {**rule, "project": "nope"}, people["editor"])[0] == 400, "… not with an unknown project")
    st, mo, _, t = call("POST", "/api/monitors", {"name": "bravo up", "url": f"http://127.0.0.1:{args.port}/api/health", "interval_s": 5, "project": "bravo-app"}, people["editor"])
    ok(st == 200 and mo["project"] == B, f"a monitor with a project: {st} {t[:120]}")
    st, mo2, _, _ = call("POST", "/api/monitors", {"name": "anything up", "url": f"http://127.0.0.1:{args.port}/api/health", "interval_s": 5}, people["editor"])
    ok(wait_until(lambda: one(root, "select count(*) from checks where monitor = 'bravo up' and site = 'bravo-app'") > 0 and one(root, "select count(*) from checks where monitor = 'anything up' and coalesce(site, '') = ''") > 0, 20), "a monitor's checks are stored under its project")
    st, l, _, _ = call("GET", "/api/monitors?project=bravo-app", cred=root)
    ok([m["name"] for m in l["monitors"]] == ["bravo up"], "?project= lists that project's monitors")
    r = query(root, {"from": now - HOUR, "to": int(time.time() * 1000) + MIN}, [{"id": "c", "shape": "table", "series": [s("checks", "count")], "group_by": ["monitor"]}], "bravo-app", "ios")
    ok([x[0] for x in r[0]["rows"]] == ["bravo up"], "checks follow the project scope (a source scope does not narrow them)")

    # ------------------------------------------------------------ insights per project
    section("the insights feed reads its standing series per project")
    st, sc, _, t = call("POST", "/api/insights/scan", {"dry_run": True}, people["editor"])
    ok(st == 200 and sc.get("watched", 0) >= 6, f"a scan watches each project's series ({st} {str(sc)[:160]})")
    st, fi, _, _ = call("GET", "/api/insights/findings?status=all&project=alpha", cred=people["viewer"])
    ok(st == 200 and all(f.get("project") == "alpha" for f in fi["findings"]), "findings can be listed for one project")

    # ------------------------------------------------------------ roles
    section("roles: every route of the policy table, for nobody, each role and each kind of key")
    creds = {"nobody": None, "viewer": people["viewer"], "editor": people["editor"], "admin": root, "read key": {"key": read_key}, "ingest key": {"key": keys["a_api"]}}
    rank = {"nobody": 0, "ingest key": 0, "viewer": 1, "read key": 1, "editor": 2, "admin": 3}
    need = {"view": 1, "edit": 2, "admin": 3, "sql": 2}
    bodies = {
        ("POST", "/api/query"): {**rng, "queries": questions()[:1]},
        ("POST", "/api/rows"): {"dataset": "events", **rng},
        ("POST", "/api/sql"): {"sql": "select 1"},
        ("POST", "/api/funnel"): {**rng, "steps": [{"filter": "name:pageview"}, {"filter": "name:x"}]},
        ("POST", "/api/retention"): {**rng, "start_filter": "", "return_filter": "", "unit": "day", "periods": 2, "actor": "visitor"},
        ("POST", "/api/flow"): {**rng, "direction": "after", "depth": 2},
        ("POST", "/api/insights/explain"): {**rng, "series": {"dataset": "events", "agg": "count"}},
        ("POST", "/api/insights/impact"): {**rng, "exposure": {"filter": "name:js_error"}, "outcome": {"measure": "bounce"}},
        ("POST", "/api/insights/scan"): {"dry_run": True},
        ("POST", "/api/admin/scrub/test"): {"text": "mail ana@example.com"},
        ("POST", "/api/admin/privacy/export"): {"user_id": "nobody-sweep"},
        ("POST", "/api/admin/privacy/erase"): {"user_id": "nobody-sweep", "dry_run": True},
    }
    # routes an allowed caller is not sent through here: they would change what later sections rely on
    skip_allowed = {("POST", "/api/admin/rebuild"), ("POST", "/api/admin/backup"), ("POST", "/api/admin/retention/run"), ("DELETE", "/api/perf"), ("POST", "/api/admin/clear-cache"), ("PUT", "/api/admin/settings"), ("PUT", "/api/insights/settings")}
    swept = 0
    for m, p, access in rules:
        if access in ("open", "anyone", "person"):
            continue
        path = p.replace("{id}", "no-such-id").replace("{key}", "no-such-key")
        for who, cred in creds.items():
            may = rank[who] >= need[access]
            if may and ((m, p) in skip_allowed or m == "DELETE" or (m in ("POST", "PUT") and (m, p) not in bodies and "{id}" not in p)):
                continue
            body = bodies.get((m, p), {} if m in ("POST", "PUT") else None)
            st, j = (ws_status(cred), {"code": "forbidden" if cred else "unauthenticated"}) if p == "/api/live" else call(m, path, body, cred)[:2]
            if p == "/api/live":
                good = (st == 101) if may else st in (401, 403)
            else:
                good = (not denied(st, j) and st not in (401,)) if may else denied(st, j)
            swept += 1
            if not good:
                ok(False, f"{who} {'may' if may else 'may not'} {m} {p} — got {st} {str(j)[:100]}")
    ok(swept > 400, f"{swept} combinations of caller and route answered as the policy table says")
    for who in ["viewer", "editor"]:
        st, j, _, _ = call("POST", "/api/admin/rebuild", {}, creds[who])
        ok(st == 403 and j["needs"] == "admin", f"a {who} is told what role a refused route needs")
    ok(call("GET", "/api/account", cred={"key": admin_key})[0] == 403 and call("GET", "/api/account", cred=people["viewer"])[0] == 200, "\"my account\" is for people, not keys")
    ok(call("POST", "/api/dashboards", {"title": "no csrf"}, people["editor"], csrf=False)[0] == 403 and call("POST", "/api/dashboards", {"title": "key needs none"}, {"key": admin_key}, csrf=False)[0] == 200, "a session needs the CSRF header on changes; a key does not")
    ok(call("GET", "/api/projects", cred={"key": "fs_read_" + "0" * 64})[0] == 401, "an unknown key is 401, not nobody")

    # ------------------------------------------------------------ SQL
    section("SQL cannot leave the database, nor read its secrets")
    other = os.path.join(DIR, "other.duckdb")
    escapes = [f"ATTACH '{other}' AS o", f"select * from read_csv('{DIR}/x.csv')", f"select * from read_blob('{db_of('main')}')", f"select * from '{DIR}/x.parquet'", f"COPY events TO '{DIR}/out.csv'", f"copy (select 1) to '{DIR}/out2.csv'", "INSTALL httpfs", "LOAD httpfs", "SET enable_external_access = true", "RESET lock_configuration", "PRAGMA enable_external_access=true", f"EXPORT DATABASE '{DIR}/exp'",
               "select * from read_parquet('https://example.com/x.parquet')", "select * from glob('/*')", "select getenv('HOME')", "select * from duckdb_databases()", "select set_config('enable_external_access', 'true')", f"select * from query('select 1')", "select * from query_table('meta_' || 'auth_users')",
               "select * from meta_auth_users", "select pw from META_AUTH_USERS", 'select * from "meta_auth_sessions"', "select hash from meta_auth_keys", "select * from meta_auth_invites", "summarize meta_audit", "select doc from meta_alert_channels",
               "select * from query/**/('select * from meta_' || 'auth_users')", "select * from \"query_table\"('meta_' || 'auth_users')", "explain analyze/**/delete from events", "explain/**/analyze delete from events", "with d as (delete from events returning *) select * from d", "select * from pragma_storage_info('meta_auth_users')", "select * from meta_kv", "select setting from pg_catalog.pg_settings", "select sql from sqlite_master", "select * from information_schema.columns", "select * from (summarize meta_auth_users)",
               "explain analyze delete from events", "describe delete from events", "delete from events", "update events set site = 'x'", "drop table events", "create table t as select 1", "select 1; select 2", "insert into meta_projects values ('a','b','c',0,0,0)"]
    refused = [e for e in escapes if call("POST", "/api/sql", {"sql": e}, root)[0] in (400, 403)]
    ok(refused == escapes, f"{len(refused)} of {len(escapes)} statements that reach outside, read secrets or write are refused (not refused: {[e for e in escapes if e not in refused][:3]})")
    ok(not any(os.path.exists(os.path.join(DIR, f)) for f in ["out.csv", "out2.csv", "exp", "other.duckdb"]), "… and nothing was written")
    ok(sql(root, "select slug from meta_projects order by 1") == [["alpha"], ["bravo-app"]] and call("POST", "/api/sql", {"sql": "select 1"}, people["viewer"])[0] == 403, "project records can be read with SQL (by those who may run SQL: not a viewer)")

    # ------------------------------------------------------------ the last admin
    section("the server keeps one admin who can sign in")
    st, us, _, _ = call("GET", "/api/users", cred=root)
    ids = {u["email"]: u["id"] for u in us["users"]}
    rid = ids["root@example.com"]
    for what, (m, body) in {"demote": ("PUT", {"role": "editor"}), "disable": ("PUT", {"disabled": True}), "remove": ("DELETE", None)}.items():
        for who, cred in [("themselves", root), ("an admin key", {"key": admin_key})]:
            st, j, _, _ = call(m, f"/api/users/{rid}", body, cred)
            ok(st == 409, f"the only admin cannot be {what}d by {who} ({st} {j})")
    ok(login("root@example.com") is not None and call("GET", "/api/users", cred=root)[0] == 200, "… and is still an admin who can sign in")
    st, j, _, _ = call("PUT", f"/api/users/{ids['editor@example.com']}", {"role": "admin"}, root)
    ok(st == 200 and j["role"] == "admin" and call("GET", "/api/users", cred=people["editor"])[0] == 200, "a new role applies at once, without signing in again")
    ok(call("PUT", f"/api/users/{ids['editor@example.com']}", {"disabled": True}, people["editor"])[0] == 409, "nobody disables their own login")
    st, j, _, _ = call("PUT", f"/api/users/{rid}", {"role": "viewer"}, people["editor"])
    ok(st == 200 and j["role"] == "viewer" and call("GET", "/api/users", cred=root)[0] == 403, "with a second admin the first can be demoted")
    ok(call("PUT", f"/api/users/{ids['editor@example.com']}", {"role": "editor"}, people["editor"])[0] == 409, "… and now that one is the last")
    call("PUT", f"/api/users/{rid}", {"role": "admin"}, people["editor"])
    call("PUT", f"/api/users/{ids['editor@example.com']}", {"role": "editor"}, root)
    st, j, _, _ = call("PUT", f"/api/users/{ids['viewer@example.com']}", {"disabled": True}, root)
    ok(st == 200 and j["disabled"] and call("GET", "/api/dashboards", cred=people["viewer"])[0] == 401 and login("viewer@example.com") is None, "a disabled login is signed out and cannot sign in")
    call("PUT", f"/api/users/{ids['viewer@example.com']}", {"disabled": False}, root)
    people["viewer"] = login("viewer@example.com")
    ok(people["viewer"] is not None, "… until it is enabled again")

    # ------------------------------------------------------------ invitations
    section("invitations: a single-use, expiring link with a role")
    st, inv, _, _ = call("POST", "/api/invitations", {"email": "new@example.com", "role": "editor", "expires_days": 3}, root)
    ok(st == 200 and inv["token"].startswith("fsi_") and inv["path"] == "/invite/" + inv["token"] and inv["status"] == "pending" and inv["emailed"] is False and "org_id" not in inv, f"an admin makes an invitation: {st} {str(inv)[:160]}")
    ok(call("POST", "/api/invitations", {"email": "x@example.com"}, people["editor"])[0] == 403, "an editor cannot")
    ok(call("POST", "/api/invitations", {"email": "editor@example.com"}, root)[0] == 400, "not for someone who has an account")
    st, lst, _, text = call("GET", "/api/invitations", cred=root)
    ok(st == 200 and lst["invitations"][0]["email"] == "new@example.com" and inv["token"] not in text and lst["default_days"] == 7, "the list never shows a link again")
    st, pk, _, _ = call("GET", "/api/invitations/accept?token=" + inv["token"])
    ok(st == 200 and pk["valid"] and pk["role"] == "editor" and pk["email"] == "new@example.com" and pk["account_exists"] is False and "org" not in pk, f"anyone with the link sees what it is for: {pk}")
    ok(call("GET", "/api/invitations/accept?token=fsi_nope")[0] == 404, "a wrong link is 404")
    ok(call("POST", "/api/invitations/accept", {"token": inv["token"], "name": "New", "password": "short"})[0] == 409, "a short password is refused (and the link stays good)")
    st, j, h, _ = call("POST", "/api/invitations/accept", {"token": inv["token"], "name": "New", "password": PW, "email": "other@example.com"})
    new = cookie_of(h)
    ok(st == 200 and new and j["user"]["email"] == "new@example.com" and j["user"]["role"] == "editor", f"accepting creates the account the invitation is for, with its role, signed in: {st} {j}")
    ok(call("POST", "/api/dashboards", {"title": "by the invited"}, new)[0] == 200 and call("GET", "/api/users", cred=new)[0] == 403, "… and the role is what the invitation said")
    ok(call("POST", "/api/invitations/accept", {"token": inv["token"], "name": "Again", "password": PW})[0] == 404 and call("GET", "/api/invitations/accept?token=" + inv["token"])[0] == 404, "the link works once")
    st, inv2, _, _ = call("POST", "/api/invitations", {"role": "viewer"}, root)
    ok(st == 200 and inv2["email"] is None, "an invitation without an address: whoever holds the link")
    ok(call("POST", "/api/invitations/accept", {"token": inv2["token"], "name": "X", "password": PW})[0] == 409, "… they say who they are")
    ok(call("DELETE", f"/api/invitations/{inv2['id']}", cred=root)[0] == 200 and call("GET", "/api/invitations/accept?token=" + inv2["token"])[0] == 404, "a revoked invitation stops working")
    st, au, _, _ = call("GET", "/api/audit?limit=500", cred=root)
    acts = {e["action"] for e in au["entries"]}
    ok(st == 200 and {"setup", "login", "user.create", "user.role", "user.disable", "project.create", "source.create", "key.create", "invitation.create", "invitation.accept", "invitation.revoke", "sql.run", "sql.refused", "access.denied", "dashboard.create"} <= acts, f"one audit log has all of it (missing: {sorted({'setup', 'login', 'user.create', 'user.role', 'user.disable', 'project.create', 'source.create', 'key.create', 'invitation.create', 'invitation.accept', 'invitation.revoke', 'sql.run', 'sql.refused', 'access.denied', 'dashboard.create'} - acts)})")
    ok(call("GET", "/api/audit", cred=people["editor"])[0] == 403, "… for admins")

    # ------------------------------------------------------------ keys: rotate, remove
    section("rotating a key; removing a source or a project stops its keys and keeps its rows")
    st, rot, _, _ = call("POST", f"/api/sources/{B_ios}/rotate-key", {}, root)
    ok(st == 200 and rot["token"].startswith("fs_ingest_") and rot["token"] != keys["b_ios"] and len(rot["revoked"]) == 1 and rot["token"] in rot["snippet"], f"rotation returns the new key once: {st}")
    ok(call("POST", "/api/ingest/events", [{"name": "old key"}], {"key": keys["b_ios"]})[0] == 401 and send("events", [{"name": "new key", "visitor": "nk"}], rot["token"])["accepted"] == 1, "the old key is refused, the new one accepted")
    keys["b_ios"] = rot["token"]
    st, extra, _, _ = call("POST", f"/api/sources/{B_db}/keys", {"name": "second db key"}, root)
    ok(st == 200 and send("metrics", [{"name": "x.second", "value": 1}], extra["token"])["accepted"] == 1 and call("DELETE", f"/api/sources/{B_db}/keys/{extra['id']}", cred=root)[0] == 200 and call("POST", "/api/ingest/metrics", [{"name": "x", "value": 1}], {"key": extra["token"]})[0] == 401, "a source can have several keys; one can be revoked")
    ok(call("DELETE", f"/api/sources/{A_web}/keys/{extra['id']}", cred=root)[0] == 404, "a key is revoked through its own source only")
    n_db = one(root, "select count(*) from metrics where site = 'bravo-app' and origin = 'db'")
    st, j, _, _ = call("DELETE", f"/api/sources/{B_db}", cred=root)
    st2, j2, _, _ = call("POST", "/api/ingest/metrics", [{"name": "after.removal", "value": 1}], {"key": keys["b_db"]})
    ok(st == 200 and j["removed_at"] and st2 == 403 and "removed" in j2["error"], f"a removed source refuses its key ({st2} {j2})")
    ok(one(root, "select count(*) from metrics where site = 'bravo-app' and origin = 'db'") == n_db and "db" not in [x["slug"] for x in call("GET", "/api/projects/bravo-app/sources", cred=root)[1]["sources"]] and "db" in [x["slug"] for x in call("GET", "/api/projects/bravo-app/sources?removed=1", cred=root)[1]["sources"]], "its rows are all still there; it leaves the list (?removed=1 shows it)")
    ok(shaped(query(root, rng, questions(), "bravo-app", "db"))["requests"][0] == 100, "… and can still be asked about")
    ok(call("POST", f"/api/sources/{B_db}/restore", {}, root)[0] == 200 and send("metrics", [{"name": "after.restore", "value": 1}], keys["b_db"])["accepted"] == 1, "restoring it accepts its key again")
    wait_until(lambda: one(root, "select count(*) from events where name = 'new key'") == 1)
    n_b = one(root, "select count(*) from events where site = 'bravo-app'")
    st, j, _, _ = call("DELETE", f"/api/projects/{B}", cred=root)
    ok(st == 200 and j["removed_at"] and call("POST", "/api/ingest/events", [{"name": "x"}], {"key": keys["b_ios"]})[0] == 403 and call("POST", "/v1/logs", otlp, {"key": keys["b_db"]})[0] == 403, "a removed project refuses every key of its sources")
    time.sleep(1)
    ok(one(root, "select count(*) from events where site = 'bravo-app'") == n_b and [p["slug"] for p in call("GET", "/api/projects", cred=root)[1]["projects"]] == ["alpha"] and len(call("GET", "/api/projects?removed=1", cred=root)[1]["projects"]) == 2, "its rows are not deleted; it leaves the list")
    ok(call("POST", f"/api/projects/{B}/restore", {}, root)[0] == 200 and send("events", [{"name": "back", "visitor": "bk"}], keys["b_ios"])["accepted"] == 1, "restoring it accepts its keys again")
    ok(call("PUT", f"/api/projects/{B}", {"name": "Bravo"}, root)[1]["name"] == "Bravo" and call("PUT", f"/api/projects/{B}", {"slug": "bravo"}, root)[0] == 400, "a project's name can be changed; its slug cannot (stored rows say it)")
    stop()

    # ------------------------------------------------------------ CLI
    section("the command line (server stopped)")
    rc, out = cli("main", "user", "list")
    ok(rc == 0 and "root@example.com" in out and "admin" in out, f"user list: {out[:120]}")
    rc, out = cli("main", "user", "role", "--email", "root@example.com", "--role", "viewer")
    rc2, out2 = cli("main", "user", "remove", "--email", "root@example.com")
    rc3, out3 = cli("main", "user", "disable", "--email", "root@example.com")
    ok(rc != 0 and rc2 != 0 and rc3 != 0 and "only admin" in out and "only admin" in out2 and "only admin" in out3, f"the last admin is protected on the command line too: {out.strip()[:120]}")
    rc, out = cli("main", "user", "add", "--email", "cli@example.com", "--role", "viewer", "--password", PW)
    ok(rc == 0 and "created" in out, f"user add: {out.strip()}")
    rc, out = cli("main", "user", "passwd", "--email", "cli@example.com", env_extra={"FEATHERSTAT_USER_PASSWORD": PW + "2"})
    ok(rc == 0, f"user passwd: {out.strip()}")
    ok(cli("main", "user", "disable", "--email", "cli@example.com")[0] == 0 and "[disabled]" in cli("main", "user", "list")[1] and cli("main", "user", "enable", "--email", "cli@example.com")[0] == 0 and cli("main", "user", "role", "--email", "cli@example.com", "--role", "editor")[0] == 0, "user disable / enable / role")
    rc, out = cli("main", "project", "add", "--name", "Charlie")
    ok(rc == 0 and "charlie" in out, f"project add: {out.strip()[:100]}")
    rc, out = cli("main", "source", "add", "--project", "charlie", "--name", "web", "--type", "website", "--domain", "charlie.example")
    m = re.search(r"fs_ingest_[0-9a-f]{64}", out)
    ok(rc == 0 and m and "data-key" in out, f"source add prints the key and the snippet once: {out.strip()[:100]}")
    c_key = m.group(0) if m else ""
    rc, out = cli("main", "source", "rotate-key", "--project", "charlie", "web")
    m2 = re.search(r"fs_ingest_[0-9a-f]{64}", out)
    ok(rc == 0 and m2 and m2.group(0) != c_key and "revoked 1" in out, f"source rotate-key: {out.strip()[:100]}")
    rc, out = cli("main", "source", "list")
    ok(rc == 0 and c_key not in out and (m2 is None or m2.group(0) not in out) and "charlie" in out and "fs_ingest_" in out, "source list shows key prefixes, never keys")
    rc, out = cli("main", "project", "rename", "charlie", "--name", "Charlie Co")
    rc2, out2 = cli("main", "project", "list")
    ok(rc == 0 and rc2 == 0 and "Charlie Co" in out2 and "charlie" in out2 and "alpha" in out2, f"project rename / list: {out2[:200]}")
    rc, out = cli("main", "source", "remove", "--project", "charlie", "web")
    ok(rc == 0 and "not deleted" in out, f"source remove says what it does not do: {out.strip()}")
    rc, out = cli("main", "project", "remove", "alpha")
    ok(rc == 0 and "not deleted" in out, f"project remove says what it does not do: {out.strip()[:140]}")
    for gone in ["org", "super"]:
        ok(cli("main", gone, "list")[0] != 0, f"`featherstat {gone}` does not exist any more")
    start("main")
    root = login("root@example.com")
    HAND[PORT] = root
    ok(login("cli@example.com", PW + "2") is not None and call("POST", "/api/ingest/events", [{"name": "x"}], {"key": keys["a_web"]})[0] == 403 and (m2 is None or call("POST", "/api/ingest/events", [{"name": "x"}], {"key": m2.group(0)})[0] == 403), "the server sees what the command line did (a removed project's key: 403)")
    ok(one(root, "select count(*) from events where site = 'alpha'") >= n_alpha_before, "… and alpha's rows are all there")
    ok(call("POST", f"/api/projects/{A}/restore", {}, root)[0] == 200, "alpha is restored")
    ok("cli" in {e["actor"] for e in call("GET", "/api/audit?actor=cli", cred=root)[1]["entries"]}, "what the command line did is in the audit log")
    stop()

    # ------------------------------------------------------------ demo mode
    section("demo mode: explicit, open, this machine only")
    code = start("demo", {"FEATHERSTAT_BIND": "0.0.0.0"}, ["--demo"], expect_exit=True)
    ok(code not in (0, None) and "loopback" in log_text("demo"), f"--demo refuses to listen on a public address (exit {code})")
    start("demo", argv=["--demo"])
    st, me, _, _ = call("GET", "/api/me")
    ok(me["mode"] == "demo" and me["authenticated"] and me["user"]["kind"] == "local" and me["user"]["role"] == "admin" and not me["auth_required"], f"demo: this machine is an admin without signing in: {me['mode']}")
    ok(call("GET", "/api/me", headers=PROXIED)[1]["authenticated"] is False and call("GET", "/api/dashboards", headers=PROXIED)[0] == 401, "… a request through a proxy is not")
    j = send("events", [{"name": "pageview", "site": "demo-site", "platform": "ios", "visitor": "d1"}, {"name": "pageview", "visitor": "d2"}], None)
    ok(j["accepted"] == 2 and wait_until(lambda: sorted(map(tuple, sql(None, "select site, origin from events"))) == [("default", "server"), ("demo-site", "ios")]), "demo: ingest without a key; project is what the row names, source its platform")
    st, lst, _, _ = call("GET", "/api/projects")
    ok(sorted(p["slug"] for p in lst["projects"]) == ["default", "demo-site"] and [x["type"] for p in lst["projects"] if p["slug"] == "demo-site" for x in p["sources"]] == ["mobile_app"], "… and both go on record as projects with their sources")
    stop()

    # ------------------------------------------------------------ legacy senders
    section("senders from before: FEATHERSTAT_INGEST_TOKEN")
    start("main", {"FEATHERSTAT_INGEST_TOKEN": "env-token"})
    root = login("root@example.com")
    HAND[PORT] = root
    j = send("events", [{"name": "env_sent", "site": "legacy-site", "visitor": "e1"}], "env-token")
    send("requests", [{"service": "legacy-svc", "route": "/l", "status": 200, "site": "legacy-site"}, {"service": "nowhere-svc", "route": "/n", "status": 200}], "env-token")
    ok(wait_until(lambda: sql(root, "select site, origin from events where name = 'env_sent'") == [["legacy-site", "server"]] and sorted(map(tuple, sql(root, "select coalesce(site, ''), origin from requests where route in ('/l', '/n')"))) == [("", "nowhere-svc"), ("legacy-site", "legacy-svc")]), "the built-in token: the row names its project (or none), its service is its source")
    ok(any(k["id"] == "env" and k["builtin"] for k in call("GET", "/api/keys", cred=root)[1]["keys"]) and call("GET", "/api/projects", cred={"key": "env-token"})[0] == 403, "it is listed as a built-in key and can only send")

    # ------------------------------------------------------------ export / import
    section("moving a project: export alpha, with bravo next to it")
    time.sleep(1.5)
    now2 = int(time.time() * 1000)
    rng2 = {"from": now - 2 * HOUR, "to": now2 + 5 * MIN}
    before = same_as_raw(root, rng2, "alpha on the old server", "alpha")
    before_web = same_as_raw(root, rng2, "alpha / web on the old server", "alpha", "web")
    raw_counts = {t: one(root, f"select count(*) from {t} where site = 'alpha'") for t in ["events", "sessions", "requests", "logs", "metrics", "checks", "spans"]}
    props_before = one(root, "select count(*) from event_props where site = 'alpha'")
    st, d, _, _ = call("PUT", f"/api/dashboards/{by['Alpha board']['id']}", {"title": "Alpha board", "project": A, "widgets": [{"id": "w1", "type": "value"}]}, root)
    call("POST", "/api/alerts", {"name": "alpha errors", "query": {"series": [s("requests", "count", None, "status_class:5xx")]}, "condition": {"op": "above", "threshold": 5}, "project": "alpha", "source": "admin-service"}, root)
    call("POST", "/api/monitors", {"name": "alpha up", "url": "http://127.0.0.1:1/", "interval_s": 3600, "project": "alpha", "enabled": False}, root)
    stop()
    exp = os.path.join(DIR, "export-alpha")
    rc, out = cli("main", "project", "export", "alpha", "--out", exp)
    ok(rc == 0 and "exported project alpha" in out, f"project export: {out.strip()[:200]}")
    man = json.load(open(os.path.join(exp, "manifest.json")))
    meta = json.load(open(os.path.join(exp, "meta.json")))
    ok(man["format"] == "featherstat-project-export" and man["format_version"] == 1 and man["project"] == {"id": A, "slug": "alpha", "name": "Alpha"} and {x["id"] for x in man["sources"]} >= {A_web, A_api} and all(man["datasets"][t]["rows"] == raw_counts[t] for t in raw_counts) and man["datasets"]["event_props"]["rows"] == props_before and man["contains"] == {"accounts": False, "other_projects": False, "visitor_salt": False, "ingest_key_hashes": True}, f"the manifest: format, UUIDs, row counts per dataset ({ {t: man['datasets'][t]['rows'] for t in raw_counts} })")
    ok(all(hashlib.sha256(open(os.path.join(exp, f), "rb").read()).hexdigest() == v["sha256"] and os.path.getsize(os.path.join(exp, f)) == v["bytes"] for f, v in man["files"].items()) and set(man["files"]) == {"meta.json"} | {t + ".parquet" for t in raw_counts}, "… and the checksum of every file")
    everything = b"".join(open(os.path.join(exp, f), "rb").read() for f in os.listdir(exp))
    ok(hashlib.sha256(keys["a_web"].encode()).hexdigest() in {k["hash"] for k in meta["keys"]} and keys["a_web"].encode() not in everything and b"argon2" not in everything and b"root@example.com" not in everything.replace(b'"created_by": "root@example.com"', b"").replace(b'"name": "Root"', b""), "keys travel as hashes; no key, no password hash, no account")
    ok(b"bravo" not in everything and b"/b/" not in everything and b"legacy-site" not in everything and b"By slug" not in everything, "nothing of another project is in it")
    ok([d["title"] for d in meta["dashboards"]] == ["Alpha board"] and [r["name"] for r in meta["alert_rules"]] == ["alpha errors"] and [m["name"] for m in meta["monitors"]] == ["alpha up"], "the dashboards pinned to it, its alert rules and its monitors are")
    ok(cli("main", "project", "export", "alpha", "--out", exp)[0] != 0 and cli("main", "project", "export", "nope", "--out", exp + "2")[0] != 0, "export refuses a directory that is in use and a project that does not exist")
    # rows without a project can be filed under one afterwards
    rc, out = cli("main", "project", "adopt", "legacy-site", "--service", "nowhere-svc", "--dry-run")
    ok(rc == 0 and "1 requests" in out and "would be" in out, f"project adopt --dry-run: {out.strip()[-120:]}")
    rc, out = cli("main", "project", "adopt", "legacy-site", "--service", "nowhere-svc")
    ok(rc == 0 and "1 requests" in out, f"project adopt: {out.strip()[-120:]}")
    start("main")
    root = login("root@example.com")
    HAND[PORT] = root
    wait_ready(root)
    ok(sql(root, "select site, origin from requests where route = '/n'") == [["legacy-site", "nowhere-svc"]] and "nowhere-svc" in [x["slug"] for x in call("GET", "/api/projects/legacy-site/sources", cred=root)[1]["sources"]], "the adopted rows have the project; their service is on record as a source")
    got = same_as_raw(root, rng2, "after adopting rows into a project", "legacy-site")
    ok(got["requests"][0] == 2, f"… and its answers count them ({got['requests']})")
    stop()
    salt = open(db_of("main") + ".salt", "rb").read() if os.path.exists(db_of("main") + ".salt") else b"-"
    ok(salt not in everything and not any("salt" in f for f in os.listdir(exp)), "the visitor-hash salt is not exported")

    section("… import into a fresh server")
    PORT = args.port + 1
    rc, out = cli("fresh", "user", "add", "--email", "buyer@example.com", "--role", "admin", "--password", PW)
    ok(rc == 0, f"a new server's first admin, from the shell: {out.strip()[:100]}")
    # a damaged export is refused, and leaves the target as it was
    for name, damage in [("truncated", lambda d: open(os.path.join(d, "events.parquet"), "r+b").truncate(os.path.getsize(os.path.join(d, "events.parquet")) // 2)),
                         ("one byte changed", lambda d: flip(os.path.join(d, "requests.parquet"))),
                         ("a file missing", lambda d: os.remove(os.path.join(d, "logs.parquet"))),
                         ("meta.json edited", lambda d: open(os.path.join(d, "meta.json"), "a").write(" ")),
                         ("the manifest cut off", lambda d: open(os.path.join(d, "manifest.json"), "r+b").truncate(200)),
                         ("a row count that is not true", lambda d: rewrite_manifest(d, lambda m: m["datasets"]["events"].update(rows=m["datasets"]["events"]["rows"] + 1))),
                         ("a newer format", lambda d: rewrite_manifest(d, lambda m: m.update(format_version=99)))]:
        bad = os.path.join(DIR, "export-bad")
        shutil.rmtree(bad, ignore_errors=True)
        shutil.copytree(exp, bad)
        damage(bad)
        rc, out = cli("fresh", "project", "import", bad)
        rc2, out2 = cli("fresh", "project", "list")
        ok(rc != 0 and "Nothing was imported" in out and "no projects yet" in out2, f"an export with {name} is refused cleanly: {out.strip()[-160:]}")
    rc, out = cli("fresh", "project", "import", exp)
    ok(rc == 0 and "imported project" in out, f"project import: {out.strip()[:300]}")
    rc, out = cli("fresh", "project", "import", exp)
    ok(rc != 0 and "not imported twice" in out, "the same project (its UUID) is not imported twice")
    start("fresh", port=PORT)
    buyer = login("buyer@example.com")
    HAND[PORT] = buyer
    ok(wait_ready(buyer), "the new server is ready")
    st, lst, _, _ = call("GET", "/api/projects", cred=buyer)
    p = lst["projects"][0]
    ok(len(lst["projects"]) == 1 and p["id"] == A and p["slug"] == "alpha" and p["name"] == "Alpha" and {x["id"]: x["slug"] for x in p["sources"]}[A_web] == "web" and {x["id"]: x["type"] for x in p["sources"]}[A_api] == "backend_service", "the project and its sources arrive with their UUIDs")
    ok({t: one(buyer, f"select count(*) from {t}") for t in raw_counts} == raw_counts and one(buyer, "select count(*) from event_props") == props_before, "every row of every dataset, and nothing else")
    after = same_as_raw(buyer, rng2, "alpha on the new server", "alpha")
    after_web = same_as_raw(buyer, rng2, "alpha / web on the new server", "alpha", "web")
    ok(all(near(before[k], after[k]) for k in before) and all(near(before_web[k], after_web[k]) for k in before_web), f"the same answers on both servers (e.g. events {before['events']} → {after['events']})")
    ok(all(near(after[k], shaped(query(buyer, rng2, questions()))[k]) for k in after), "… and on the new one the project is everything there is")
    ok(one(buyer, "select count(*) from events where site <> 'alpha'") == 0 and one(buyer, "select count(*) from meta_projects") == 1 and [u["email"] for u in call("GET", "/api/users", cred=buyer)[1]["users"]] == ["buyer@example.com"], "nothing of bravo, and no account, came along")
    j = send("events", [{"name": "after_move", "site": "bravo-app", "visitor": "am1"}], keys["a_web"])
    send("requests", [{"service": "admin-service", "route": "/after-move", "status": 200}], keys["a_api"])
    ok(j["accepted"] == 1 and wait_until(lambda: sql(buyer, "select site, origin from events where name = 'after_move'") == [["alpha", "web"]] and sql(buyer, "select site, origin from requests where route = '/after-move'") == [["alpha", "admin-service"]]), "the old server's source keys are accepted by the new one, and file under the same project and source")
    ok(call("POST", "/api/ingest/events", [{"name": "x"}], {"key": keys["b_ios"]})[0] == 401 and call("GET", "/api/projects", cred={"key": admin_key})[0] == 401, "a key of another project, or one that can read, did not travel")
    st, dl, _, _ = call("GET", "/api/dashboards?project=alpha", cred=buyer)
    st, al, _, _ = call("GET", "/api/alerts", cred=buyer)
    st, ml, _, _ = call("GET", "/api/monitors", cred=buyer)
    arule = [r for r in al["alerts"] if r["name"] == "alpha errors"]
    ok("Alpha board" in [d["title"] for d in dl["dashboards"]] and arule and arule[0]["project"] == A and arule[0]["source"] == A_api and arule[0]["enabled"] is False and arule[0]["channels"] == [] and [m["project"] for m in ml["monitors"] if m["name"] == "alpha up"] == [A], "its pinned dashboard, alert rule (switched off, without channels) and monitor arrived")
    ok("project.import" in {e["action"] for e in call("GET", "/api/audit?actor=cli", cred=buyer)[1]["entries"]}, "the import is in the audit log")
    stop(PORT)

    section("… import into a server that already has a project of that name")
    start("taken", port=PORT)
    st, j, h, _ = call("POST", "/api/setup", {"email": "owner@example.com", "password": PW, "project": {"name": "alpha"}, "source": {"name": "web", "type": "website"}})
    owner = cookie_of(h)
    HAND[PORT] = owner
    own_key = j["key"]["token"]
    send("events", [{"name": "pageview", "path": f"/own/{i % 3}", "visitor": f"own-{i % 5}"} for i in range(60)], own_key)
    send("requests", [{"service": "own-svc", "route": "/own", "status": 200, "duration_ms": 3} for i in range(20)], own_key)
    ok(wait_until(lambda: one(owner, "select count(*) from events") == 60 and one(owner, "select count(*) from requests") == 20 and one(owner, "select count(*) from sessions") == 5), "it has data of its own under 'alpha'")
    time.sleep(1.5)
    own_before = shaped(query(owner, rng2, questions(), "alpha"))
    stop(PORT)
    rc, out = cli("taken", "project", "import", exp)
    ok(rc != 0 and "--as" in out and "Nothing was imported" in out, f"a slug that is taken needs --as: {out.strip()[-200:]}")
    ok(cli("taken", "project", "import", exp, "--as", "Not A Slug")[0] != 0, "--as takes a slug")
    rc, out = cli("taken", "project", "import", exp, "--as", "alpha-bought")
    ok(rc == 0 and "alpha-bought" in out, f"import --as: {out.strip()[:200]}")
    start("taken", port=PORT)
    owner = login("owner@example.com")
    HAND[PORT] = owner
    ok(wait_ready(owner), "ready")
    st, lst, _, _ = call("GET", "/api/projects", cred=owner)
    ok(sorted((p["slug"], p["id"] == A) for p in lst["projects"]) == [("alpha", False), ("alpha-bought", True)], f"both projects are there, the imported one under its new slug and its old UUID: {[(p['slug'], p['id']) for p in lst['projects']]}")
    ok({t: one(owner, f"select count(*) from {t} where site = 'alpha-bought'") for t in raw_counts} == raw_counts and one(owner, "select count(*) from events where site = 'alpha'") == 60, "its rows are stored under the new slug; the server's own are untouched")
    bought = same_as_raw(owner, rng2, "the imported project next to another", "alpha-bought")
    bought_web = same_as_raw(owner, rng2, "… and one source of it", "alpha-bought", "web")
    ok(all(near(before[k], bought[k]) for k in before) and all(near(before_web[k], bought_web[k]) for k in before_web), "the same answers as on the old server")
    own_after = shaped(query(owner, rng2, questions(), "alpha"))
    ok(all(near(own_before[k], own_after[k]) for k in own_before), f"the project that was there answers as before ({ {k: (str(own_before[k])[:150], str(own_after[k])[:150]) for k in own_before if not near(own_before[k], own_after[k])} })")
    same_as_raw(owner, rng2, "both together", None)
    ok(shaped(query(owner, rng2, questions(), A))["events"] == bought["events"], "the UUID still names the imported project")
    j = send("events", [{"name": "after_move", "visitor": "am2"}], keys["a_web"])
    ok(wait_until(lambda: sql(owner, "select site, origin from events where name = 'after_move'") == [["alpha-bought", "web"]]) and send("events", [{"name": "own_after", "visitor": "o9"}], own_key)["accepted"] == 1 and wait_until(lambda: sql(owner, "select site from events where name = 'own_after'") == [["alpha"]]), "the old key files under the imported project (its new slug); the server's own key under its own")
    stop(PORT)
    PORT = args.port

    # ------------------------------------------------------------ migrations
    section("migration (a): a database from before (accounts in its own tables, no project or source columns)")
    rc, out = cli("ref", "seed", "--days", "3", "--events-per-day", "6000")
    ok(rc == 0, f"a seeded database: {out.strip()[-120:]}")
    for sub in ["old", "plat"]:
        os.makedirs(os.path.join(DIR, sub))
        shutil.copy(db_of("ref"), db_of(sub))
    T = int(time.time() * 1000)
    start("ref", argv=["--demo"])
    HAND.pop(PORT, None)
    wait_ready(None)
    # (whole hours: /api/query answers in whole buckets, and the SQL written here should ask for the same rows)
    rng3 = {"from": (T - 3 * DAY) // HOUR * HOUR, "to": (T - 5 * MIN) // HOUR * HOUR}
    ref_all = same_as_raw(None, rng3, "reference, all projects")
    ref_demo = same_as_raw(None, rng3, "reference, project demo", "demo")
    ref_web = same_as_raw(None, rng3, "reference, demo / web", "demo", "web")
    ref_api = same_as_raw(None, rng3, "reference, demo / api", "demo", "api")
    for scope in [("demo", None), ("demo", "web")]:
        src = {r["id"]: r["meta"]["source"] for r in query(None, {"from": rng3["from"] + HOUR, "to": rng3["to"]}, questions(), *scope)}
        slow = sorted(k for k, v in src.items() if v == "raw")
        ok(slow in ([], ["traffic"]) if scope[1] else slow == [], f"scoped to {scope}, over three days: answered from rollups, unique visitors included (from raw rows: {slow}) {src}")
    ok(ref_demo["events"] == ref_all["events"] and ref_web["events"] == ref_all["events"] and 0 < ref_api["requests"][0] < ref_all["requests"][0] and ref_api["events"][0] == 0, f"the seeded project and its sources: events {ref_all['events']}, requests {ref_all['requests'][0]} (api: {ref_api['requests'][0]})")
    stop()
    spec = {"downgrade": True,
            "users": [{"email": "first@old.example", "name": "First", "role": "admin", "password": PW, "created_at": 1000}, {"email": "ed@old.example", "name": "Ed", "role": "editor", "password": PW, "created_at": 2000}, {"email": "vi@old.example", "name": "Vi", "role": "viewer", "password": PW, "created_at": 3000}],
            "keys": [{"name": "old ingest", "scope": "ingest", "site": "demo", "token": "fs_ingest_old_site_key"}, {"name": "old read", "scope": "read", "site": "", "token": "fs_read_old_key"}],
            "sessions": [{"email": "ed@old.example", "token": "0ld5e55i0n"}]}
    rc, out = cli("old", "legacy-fixture", "--spec", json.dumps(spec))
    ok(rc == 0, f"the file as an older version left it: {out.strip()[:200]}")
    size_before = os.path.getsize(db_of("old"))
    start("old")
    first_ = login("first@old.example")
    HAND[PORT] = first_
    ok(first_ is not None and call("GET", "/api/me")[1]["mode"] == "accounts", "it had an admin: no setup, the old password works")
    ok(login("ed@old.example") is not None and call("GET", "/api/me", cred={"cookie": "0ld5e55i0n"})[1]["user"]["email"] == "ed@old.example" and call("GET", "/api/me", cred={"cookie": "0ld5e55i0n"})[1]["user"]["role"] == "editor" and call("GET", "/api/users", cred=login("vi@old.example"))[0] == 403, "roles, passwords and open sessions are what they were")
    ok(wait_ready(first_), "the rollups are rebuilt (their layout changed)")
    log = log_text("old")
    m = re.search(r"rollups rebuilt in ([0-9.]+)s", log)
    print(f"     rollup rebuild of the seeded database (3 days × 6,000 events/day): {m.group(1) if m else '?'} s")
    ok("project(s) and" in log and "Nothing was deleted" in log, "the log says what the migration did")
    st, lst, _, _ = call("GET", "/api/projects", cred=first_)
    ok([p["slug"] for p in lst["projects"]] == ["demo"] and {"web", "api"} <= {x["slug"] for x in lst["projects"][0]["sources"]} and {x["slug"]: x["type"] for x in lst["projects"][0]["sources"]}["web"] == "website", f"its site became a project, its platform and services became sources: {[x['slug'] for x in lst['projects'][0]['sources']]}")
    for label, ref, scope in [("all projects", ref_all, (None, None)), ("project demo", ref_demo, ("demo", None)), ("demo / web", ref_web, ("demo", "web")), ("demo / api", ref_api, ("demo", "api"))]:
        got = same_as_raw({"key": "fs_read_old_key"}, rng3, f"after migration (a), {label}", *scope)
        ok(all(near(ref[k], got[k]) for k in ref if k != "metrics" or scope[1] is None), f"after migration (a), {label}: identical answers ({ {k: (ref[k], got[k]) for k in ref if not near(ref[k], got[k]) and (k != 'metrics' or scope[1] is None)} })")
    send("events", [{"name": "old_key_event", "site": "elsewhere", "platform": "android", "visitor": "ok1"}], "fs_ingest_old_site_key")
    ok(wait_until(lambda: sql(first_, "select site, origin from events where name = 'old_key_event'") == [["demo", "android"]]), "an old site key still decides its site — now the project")
    ok(one(first_, "select count(*) from meta_auth_users") if False else call("POST", "/api/sql", {"sql": "select * from meta_auth_users"}, first_)[0] == 403, "the account tables are in the one database and closed to SQL")
    stop()
    ok(not os.path.exists(db_of("old") + ".platform"), "no directory was made next to the database")

    section("migration (b): a database with a `.platform` directory of the organizations build")
    spec = {"downgrade": True,
            "users": [{"email": "gone@old.example", "name": "Deleted since", "role": "admin", "password": PW}],
            "platform": {"other_org": True,
                         "users": [{"email": "root@x.example", "name": "Root", "password": PW, "is_super": True, "role": "viewer"}, {"email": "boss@x.example", "name": "Boss", "password": PW, "role": "admin"}, {"email": "ed@x.example", "name": "Ed", "password": PW, "role": "editor"}, {"email": "vi@x.example", "name": "Vi", "password": PW, "role": "viewer"}, {"email": "off@x.example", "name": "Off", "password": PW, "role": "editor", "disabled": True}, {"email": "stranger@other.example", "name": "Other", "password": PW}],
                         "keys": [{"name": "site key", "scope": "ingest", "site": "demo", "token": "fs_ingest_platform_site_key"}, {"name": "reader", "scope": "read", "site": "", "token": "fs_read_platform_key"}, {"name": "theirs", "scope": "admin", "site": "", "token": "fs_admin_other_org", "other_org": True}],
                         "sessions": [{"email": "ed@x.example", "token": "p1atf0rm5e55i0n"}, {"email": "stranger@other.example", "token": "0ther5e55i0n"}],
                         "invites": [{"email": "invited@x.example", "role": "editor", "token": "fsi_from_the_platform"}]}}
    rc, out = cli("plat", "legacy-fixture", "--spec", json.dumps(spec))
    pdir = db_of("plat") + ".platform"
    listing = lambda: sorted((os.path.relpath(os.path.join(d, f), pdir), os.path.getsize(os.path.join(d, f))) for d, _, fs in os.walk(pdir) for f in fs if not f.startswith("IMPORTED") and not f.endswith(".wal"))
    before_files = listing()
    ok(rc == 0 and any("orgs" in f for f, _ in before_files) and ("platform.duckdb" in [f for f, _ in before_files]), f"the layout the organizations build left: {[f for f, _ in before_files]}")
    start("plat")
    creds_b = {e: login(e) for e in ["root@x.example", "boss@x.example", "ed@x.example", "vi@x.example", "off@x.example", "stranger@other.example", "gone@old.example"]}
    role = lambda e: call("GET", "/api/me", cred=creds_b[e])[1]["user"]["role"] if creds_b[e] else None
    ok(role("root@x.example") == "admin" and role("boss@x.example") == "admin" and role("ed@x.example") == "editor" and role("vi@x.example") == "viewer", "super admins and admins of the default organization are admins; the others keep their role")
    ok(creds_b["off@x.example"] is None and creds_b["stranger@other.example"] is None and creds_b["gone@old.example"] is None and {u["email"]: u["disabled"] for u in call("GET", "/api/users", cred=creds_b["root@x.example"])[1]["users"]} == {"root@x.example": False, "boss@x.example": False, "ed@x.example": False, "vi@x.example": False, "off@x.example": True}, "a disabled login stays disabled; a login of another organization, and one deleted since, are not there")
    ok(call("GET", "/api/me", cred={"cookie": "p1atf0rm5e55i0n"})[1]["user"]["email"] == "ed@x.example" and not call("GET", "/api/me", cred={"cookie": "0ther5e55i0n"})[1]["authenticated"], "open sessions carry over (not another organization's)")
    ok(call("GET", "/api/projects", cred={"key": "fs_read_platform_key"})[0] == 200 and call("GET", "/api/projects", cred={"key": "fs_admin_other_org"})[0] == 401, "the default organization's keys work; another organization's do not")
    st, pk, _, _ = call("GET", "/api/invitations/accept?token=fsi_from_the_platform")
    ok(st == 200 and pk["email"] == "invited@x.example" and pk["role"] == "editor", "a pending invitation still works")
    adm = creds_b["root@x.example"]
    HAND[PORT] = adm
    ok(wait_ready(adm), "the rollups are rebuilt")
    for label, ref, scope in [("all projects", ref_all, (None, None)), ("project demo", ref_demo, ("demo", None)), ("demo / web", ref_web, ("demo", "web")), ("demo / api", ref_api, ("demo", "api"))]:
        got = same_as_raw(adm, rng3, f"after migration (b), {label}", *scope)
        ok(all(near(ref[k], got[k]) for k in ref if k != "metrics" or scope[1] is None), f"after migration (b), {label}: identical answers")
    send("events", [{"name": "platform_key_event", "visitor": "pk1"}], "fs_ingest_platform_site_key")
    ok(wait_until(lambda: sql(adm, "select site from events where name = 'platform_key_event'") == [["demo"]]), "the site key of that build still writes its site — the project")
    log = log_text("plat")
    ok("accounts of the organizations build were imported" in log and log.count("NOT imported") == 1 and os.path.join(pdir, "orgs") in log, "the log says what was imported, and warns once, naming the path, about the other organization's database")
    ok(listing() == before_files and os.path.exists(os.path.join(pdir, "IMPORTED-INTO-MAIN-DATABASE.txt")), "the directory is still there, file for file, with a note that it was imported")
    call("PUT", "/api/users/" + [u["id"] for u in call("GET", "/api/users", cred=adm)[1]["users"] if u["email"] == "vi@x.example"][0], {"role": "editor"}, adm)
    stop()
    start("plat")
    ok(log_text("plat").count("accounts of the organizations build were imported") == 1 and call("GET", "/api/me", cred=login("vi@x.example"))[1]["user"]["role"] == "editor", "a second start imports nothing again (a change made since is kept)")
    stop()

    print(f"\n{checks} checks, {len(fails)} failed")
    for f in fails:
        print("  FAIL", f[:300])
    if not args.keep and not fails:
        shutil.rmtree(DIR, ignore_errors=True)
    sys.exit(1 if fails else 0)


def keys_starts(keys, prefix):
    return any(k.startswith(prefix) for k in keys.values())


def flip(path):
    with open(path, "r+b") as f:
        f.seek(os.path.getsize(path) // 2)
        b = f.read(1)
        f.seek(-1, 1)
        f.write(bytes([b[0] ^ 0xFF]))


def rewrite_manifest(d, change):
    p = os.path.join(d, "manifest.json")
    m = json.load(open(p))
    change(m)
    json.dump(m, open(p, "w"))


if __name__ == "__main__":
    try:
        main()
    finally:
        for port in list(procs):
            stop(port)
