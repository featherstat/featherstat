#!/usr/bin/env python3
"""Access control, end to end.

Starts a server of its own (port 7721, a throwaway database), creates one user per
role and one API key per scope, then calls EVERY route with each credential and with
none, and checks the answer against the allow / deny matrix below. The list of routes
is read from the Rust source (`.route("…")` in src/api.rs, src/otlp.rs,
src/accounts.rs): a route that is added without a line in ROUTES here fails the run.

One server is one team: this is what each role and key scope may do. Projects,
sources and what their keys decide are tools/projecttest.py.

Also checked: first-run behaviour (nothing is served before setup; setup token), CSRF, cookie
flags, sessions across a restart, sign-out, lockout, key revocation and site limits,
the audit log, the SQL guard, the legacy FEATHERSTAT_PASSWORD / FEATHERSTAT_INGEST_TOKEN
settings, and `featherstat user …` on the database file.

    tools/authtest.py                 # build first: cargo build --release
    tools/authtest.py --keep          # leave the database and log behind

Standard library only.
"""
import argparse, base64, http.client, json, os, re, shutil, signal, socket, subprocess, sys, time

ap = argparse.ArgumentParser()
ap.add_argument("--bin", default="target/release/featherstat")
ap.add_argument("--port", type=int, default=7721)
ap.add_argument("--db", default="data/t-authtest.duckdb")
ap.add_argument("--keep", action="store_true")
ap.add_argument("--verbose", action="store_true")
args = ap.parse_args()

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.chdir(ROOT)
LOG = args.db + ".log"
BACKUPS = args.db + ".backups"
SETUP_TOKEN = "setup-token-for-the-test"
PW = {"admin": "admin password 1!", "editor": "editor password 2!", "viewer": "viewer password 3!"}
proc = None
fails = []
checks = 0


def ok(cond, what):
    global checks
    checks += 1
    if not cond:
        fails.append(what)
        print("  FAIL", what)
    elif args.verbose:
        print("  ok  ", what)


def cleanup_files():
    for p in [args.db, args.db + ".wal", args.db + ".salt", LOG]:
        if os.path.exists(p):
            os.remove(p)
    for d in [args.db + ".journal", BACKUPS]:
        shutil.rmtree(d, ignore_errors=True)


def start(env_extra=None, wait_ready=True):
    global proc
    env = {k: v for k, v in os.environ.items() if not k.startswith("FEATHERSTAT_")}
    env.update({"FEATHERSTAT_DB": args.db, "FEATHERSTAT_PORT": str(args.port), "FEATHERSTAT_BACKUP_DIR": BACKUPS, "FEATHERSTAT_SETUP_TOKEN": SETUP_TOKEN})
    env.update(env_extra or {})
    proc = subprocess.Popen([args.bin, "serve"], env=env, stdout=open(LOG, "a"), stderr=subprocess.STDOUT)
    if not wait_ready:
        return
    for _ in range(300):
        try:
            if call("GET", "/api/health")[0] == 200:
                return
        except OSError:
            pass
        if proc.poll() is not None:
            sys.exit(f"the server exited at once: see {LOG}")
        time.sleep(0.1)
    sys.exit("the server did not come up")


def stop():
    global proc
    if proc and proc.poll() is None:
        proc.send_signal(signal.SIGINT)
        try:
            proc.wait(20)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    proc = None


def call(method, path, body=None, cred=None, headers=None, csrf=True, raw=None):
    """→ (status, json-or-None, response headers). `cred` is None, {"cookie": …} or {"key": …}."""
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
    c = http.client.HTTPConnection("127.0.0.1", args.port, timeout=120)
    c.request(method, path, data, h)
    r = c.getresponse()
    text = r.read()
    c.close()
    try:
        j = json.loads(text)
    except ValueError:
        j = None
    return r.status, j, r.headers


def login(email, password, headers=None):
    st, j, h = call("POST", "/api/login", {"email": email, "password": password}, headers=headers)
    if st != 200:
        return None, st, j, h
    m = re.search(r"fs_session=([0-9a-f]+)", h.get("Set-Cookie", ""))
    return m.group(1), st, j, h


def ws(cred, headers=None):
    """Try the WebSocket handshake on /api/live; → the HTTP status (101 = accepted)."""
    s = socket.create_connection(("127.0.0.1", args.port), timeout=10)
    lines = ["GET /api/live HTTP/1.1", f"Host: 127.0.0.1:{args.port}", "Upgrade: websocket", "Connection: Upgrade", "Sec-WebSocket-Version: 13", "Sec-WebSocket-Key: " + base64.b64encode(os.urandom(16)).decode()]
    if cred and "cookie" in cred:
        lines.append("Cookie: fs_session=" + cred["cookie"])
    if cred and "key" in cred:
        lines.append("Authorization: Bearer " + cred["key"])
    for k, v in (headers or {}).items():
        lines.append(f"{k}: {v}")
    s.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
    status = int(s.recv(4096).split(b" ")[1])
    s.close()
    return status


# --------------------------------------------------------------- the matrix
# (method, route pattern, a real path, a body, who may call it)
#   open    nobody is asked for anything
#   anyone  never refused (sign-in, health)
#   ingest  an ingest or admin key (once an ingest key exists)
#   view / edit / admin   at least that role (a read key is a viewer, an admin key an admin)
#   sql     FEATHERSTAT_SQL_ROLE, default editor
#   person  a person signed in to their own account (never a key)
T = int(time.time() * 1000)
RANGE = {"from": T - 3600_000, "to": T}
Q = {**RANGE, "queries": [{"id": "a", "shape": "scalar", "series": [{"key": "a", "dataset": "events", "agg": "count"}]}]}
ROUTES = [
    ("POST", "/e", "/e", {"n": "pageview", "u": "https://example.com/"}, "ingest"),
    ("OPTIONS", "/e", "/e", None, "open"),
    ("GET", "/t.js", "/t.js", None, "open"),
    ("POST", "/api/ingest/{kind}", "/api/ingest/logs", {"logs": [{"service": "t", "level": "info", "message": "m"}]}, "ingest"),
    ("OPTIONS", "/api/ingest/{kind}", "/api/ingest/logs", None, "open"),
    ("POST", "/v1/logs", "/v1/logs", {"resourceLogs": []}, "ingest"),
    ("POST", "/v1/metrics", "/v1/metrics", {"resourceMetrics": []}, "ingest"),
    ("POST", "/v1/traces", "/v1/traces", {"resourceSpans": []}, "ingest"),
    ("GET", "/api/health", "/api/health", None, "anyone"),
    ("GET", "/api/me", "/api/me", None, "anyone"),
    ("POST", "/api/login", "/api/login", {}, "anyone"),
    ("POST", "/api/logout", "/api/logout", None, "anyone"),
    ("GET", "/api/setup", "/api/setup", None, "anyone"),
    ("POST", "/api/setup", "/api/setup", {}, "anyone"),
    ("GET", "/api/invitations", "/api/invitations", None, "admin"),
    ("POST", "/api/invitations", "/api/invitations", {"role": "viewer"}, "admin"),
    ("DELETE", "/api/invitations/{id}", "/api/invitations/nope", None, "admin"),
    ("GET", "/api/invitations/accept", "/api/invitations/accept?token=nope", None, "anyone"),
    ("POST", "/api/invitations/accept", "/api/invitations/accept", {}, "anyone"),
    ("GET", "/api/projects", "/api/projects", None, "view"),
    ("POST", "/api/projects", "/api/projects", {}, "admin"),
    ("GET", "/api/projects/{id}", "/api/projects/nope", None, "view"),
    ("PUT", "/api/projects/{id}", "/api/projects/nope", {}, "admin"),
    ("DELETE", "/api/projects/{id}", "/api/projects/nope", None, "admin"),
    ("POST", "/api/projects/{id}/restore", "/api/projects/nope/restore", None, "admin"),
    ("GET", "/api/projects/{id}/sources", "/api/projects/nope/sources", None, "view"),
    ("POST", "/api/projects/{id}/sources", "/api/projects/nope/sources", {}, "admin"),
    ("GET", "/api/sources/{id}", "/api/sources/nope", None, "view"),
    ("PUT", "/api/sources/{id}", "/api/sources/nope", {}, "admin"),
    ("DELETE", "/api/sources/{id}", "/api/sources/nope", None, "admin"),
    ("POST", "/api/sources/{id}/restore", "/api/sources/nope/restore", None, "admin"),
    ("GET", "/api/sources/{id}/keys", "/api/sources/nope/keys", None, "admin"),
    ("POST", "/api/sources/{id}/keys", "/api/sources/nope/keys", {}, "admin"),
    ("DELETE", "/api/sources/{id}/keys/{key}", "/api/sources/nope/keys/nope", None, "admin"),
    ("POST", "/api/sources/{id}/rotate-key", "/api/sources/nope/rotate-key", None, "admin"),
    ("GET", "/api/schema", "/api/schema", None, "view"),
    ("GET", "/api/values", "/api/values?dataset=events&field=country", None, "view"),
    ("POST", "/api/query", "/api/query", Q, "view"),
    ("POST", "/api/rows", "/api/rows", {"dataset": "logs", **RANGE}, "view"),
    ("POST", "/api/sql", "/api/sql", {"sql": "select count(*) from events"}, "sql"),
    ("POST", "/api/funnel", "/api/funnel", {**RANGE, "steps": [{"label": "a", "filter": "name:pageview"}, {"label": "b", "filter": "name:x"}]}, "view"),
    ("POST", "/api/retention", "/api/retention", {**RANGE, "start_filter": "", "unit": "day", "periods": 3, "actor": "visitor"}, "view"),
    ("POST", "/api/flow", "/api/flow", {**RANGE, "direction": "after", "depth": 2}, "view"),
    ("GET", "/api/sessions", f"/api/sessions?from={T - 3600_000}&to={T}", None, "view"),
    ("GET", "/api/traces", f"/api/traces?from={T - 3600_000}&to={T}", None, "view"),
    ("GET", "/api/traces/{id}", "/api/traces/abc123", None, "view"),
    ("GET", "/api/sessions/{id}/events", "/api/sessions/1/events", None, "view"),
    ("GET", "/api/dashboards", "/api/dashboards", None, "view"),
    ("POST", "/api/dashboards", "/api/dashboards", {"title": "matrix"}, "edit"),
    ("GET", "/api/dashboards/{id}", "/api/dashboards/web-overview", None, "view"),
    ("PUT", "/api/dashboards/{id}", "/api/dashboards/matrix-put", {"title": "matrix put"}, "edit"),
    ("DELETE", "/api/dashboards/{id}", "/api/dashboards/no-such-dashboard", None, "edit"),
    ("GET", "/api/monitors", "/api/monitors", None, "view"),
    ("POST", "/api/monitors", "/api/monitors", {}, "edit"),
    ("PUT", "/api/monitors/{id}", "/api/monitors/nope", {}, "edit"),
    ("DELETE", "/api/monitors/{id}", "/api/monitors/nope", None, "edit"),
    ("GET", "/api/alerts", "/api/alerts", None, "view"),
    ("POST", "/api/alerts", "/api/alerts", {}, "edit"),
    ("GET", "/api/alerts/state", "/api/alerts/state", None, "view"),
    ("GET", "/api/alerts/summary", "/api/alerts/summary", None, "view"),
    ("GET", "/api/alerts/history", "/api/alerts/history", None, "view"),
    ("POST", "/api/alerts/preview", "/api/alerts/preview", {}, "view"),
    ("GET", "/api/alerts/{id}", "/api/alerts/nope", None, "view"),
    ("PUT", "/api/alerts/{id}", "/api/alerts/nope", {}, "edit"),
    ("DELETE", "/api/alerts/{id}", "/api/alerts/nope", None, "edit"),
    ("POST", "/api/alerts/{id}/mute", "/api/alerts/nope/mute", {}, "edit"),
    ("POST", "/api/alerts/{id}/unmute", "/api/alerts/nope/unmute", {}, "edit"),
    ("GET", "/api/channels", "/api/channels", None, "view"),
    ("POST", "/api/channels", "/api/channels", {}, "edit"),
    ("PUT", "/api/channels/{id}", "/api/channels/nope", {}, "edit"),
    ("DELETE", "/api/channels/{id}", "/api/channels/nope", None, "edit"),
    ("POST", "/api/channels/{id}/test", "/api/channels/nope/test", {}, "edit"),
    ("GET", "/api/live", "/api/live", None, "view"),
    ("GET", "/api/perf", "/api/perf", None, "view"),
    ("DELETE", "/api/perf", "/api/perf", None, "admin"),
    ("POST", "/api/admin/rebuild", "/api/admin/rebuild", None, "admin"),
    ("POST", "/api/admin/backup", "/api/admin/backup", None, "admin"),
    ("POST", "/api/admin/clear-cache", "/api/admin/clear-cache", None, "admin"),
    ("GET", "/api/admin/sites", "/api/admin/sites", None, "admin"),
    ("POST", "/api/admin/sites", "/api/admin/sites", {}, "admin"),
    ("GET", "/api/admin/sites/{id}", "/api/admin/sites/nope", None, "admin"),
    ("PUT", "/api/admin/sites/{id}", "/api/admin/sites/matrix-site", {}, "admin"),
    ("DELETE", "/api/admin/sites/{id}", "/api/admin/sites/nope", None, "admin"),
    ("GET", "/api/admin/settings", "/api/admin/settings", None, "admin"),
    ("PUT", "/api/admin/settings", "/api/admin/settings", {}, "admin"),
    ("GET", "/api/admin/ingest-stats", "/api/admin/ingest-stats", None, "admin"),
    ("POST", "/api/admin/scrub/test", "/api/admin/scrub/test", {"text": "mail ana@example.com"}, "admin"),
    ("POST", "/api/admin/privacy/export", "/api/admin/privacy/export", {"user_id": "nobody-matrix"}, "admin"),
    ("POST", "/api/admin/privacy/erase", "/api/admin/privacy/erase", {"user_id": "nobody-matrix", "dry_run": True}, "admin"),
    ("GET", "/api/admin/privacy/erasures", "/api/admin/privacy/erasures", None, "admin"),
    ("GET", "/api/admin/retention", "/api/admin/retention", None, "admin"),
    ("POST", "/api/admin/retention/run", "/api/admin/retention/run", None, "admin"),
    ("GET", "/api/account", "/api/account", None, "person"),
    ("PUT", "/api/account", "/api/account", {}, "person"),
    ("POST", "/api/account/password", "/api/account/password", {"current": "", "new": ""}, "person"),
    ("DELETE", "/api/account/sessions/{id}", "/api/account/sessions/nope", None, "person"),
    ("POST", "/api/account/sign-out-everywhere", "/api/account/sign-out-everywhere", None, "person"),
    ("GET", "/api/users", "/api/users", None, "admin"),
    ("POST", "/api/users", "/api/users", {}, "admin"),
    ("PUT", "/api/users/{id}", "/api/users/nope", {}, "admin"),
    ("DELETE", "/api/users/{id}", "/api/users/nope", None, "admin"),
    ("DELETE", "/api/users/{id}/sessions", "/api/users/nope/sessions", None, "admin"),
    ("GET", "/api/auth/sessions", "/api/auth/sessions", None, "admin"),
    ("DELETE", "/api/auth/sessions/{id}", "/api/auth/sessions/nope", None, "admin"),
    ("GET", "/api/keys", "/api/keys", None, "admin"),
    ("POST", "/api/keys", "/api/keys", {}, "admin"),
    ("DELETE", "/api/keys/{id}", "/api/keys/nope", None, "admin"),
    ("GET", "/api/audit", "/api/audit", None, "admin"),
    ("POST", "/api/insights/explain", "/api/insights/explain", {**RANGE, "series": {"dataset": "events", "agg": "count"}}, "view"),
    ("POST", "/api/insights/impact", "/api/insights/impact", {**RANGE, "exposure": {"filter": "name:js_error"}, "outcome": {"measure": "bounce"}}, "view"),
    ("GET", "/api/insights/examples", "/api/insights/examples", None, "view"),
    ("GET", "/api/insights/findings", "/api/insights/findings", None, "view"),
    ("GET", "/api/insights/findings/{id}", "/api/insights/findings/nope", None, "view"),
    ("GET", "/api/insights/findings/{id}/alert", "/api/insights/findings/nope/alert", None, "view"),
    ("POST", "/api/insights/findings/{id}/dismiss", "/api/insights/findings/nope/dismiss", None, "edit"),
    ("GET", "/api/insights/settings", "/api/insights/settings", None, "view"),
    ("PUT", "/api/insights/settings", "/api/insights/settings", {}, "edit"),
    ("POST", "/api/insights/scan", "/api/insights/scan", {"dry_run": True}, "edit"),
]
CREDS = ["none", "viewer", "editor", "admin", "key:ingest", "key:read", "key:admin"]
ALLOW = {
    "open": set(CREDS),
    "anyone": set(CREDS),
    "ingest": {"key:ingest", "key:admin"},
    "view": {"viewer", "editor", "admin", "key:read", "key:admin"},
    "edit": {"editor", "admin", "key:admin"},
    "sql": {"editor", "admin", "key:admin"},
    "admin": {"admin", "key:admin"},
    "person": {"viewer", "editor", "admin"},
}
# these end the session they are called with: each call gets a session of its own
ENDS_SESSION = {"/api/logout", "/api/account/sign-out-everywhere"}


def routes_in_source():
    found = set()
    for f in ["src/api.rs", "src/otlp.rs", "src/accounts.rs", "src/projects.rs"]:
        for line in open(f):
            if line.lstrip().startswith("//"):
                continue
            for piece in line.split('.route("')[1:]:
                path, rest = piece.split('"', 1)
                for m in ["get", "post", "put", "delete", "options", "patch", "head", "any"]:
                    if re.search(r"(?<![A-Za-z0-9_])" + m + r"\(", rest):
                        found.add((m.upper(), path))
    return found


def refused(status, j, access):
    """Did the access check say no? (A 403 / 404 / 400 from the handler itself is not that.)"""
    if access == "ingest":
        return status == 401
    code = (j or {}).get("code") if isinstance(j, dict) else None
    return (status == 401 and code in ("unauthenticated", "bad_key")) or (status == 403 and code in ("forbidden", "csrf"))


def section(name):
    print(f"\n== {name}")


def main():
    if not os.path.exists(args.bin):
        sys.exit(f"{args.bin}: build it first (cargo build --release)")
    stop()
    cleanup_files()
    os.makedirs(os.path.dirname(args.db) or ".", exist_ok=True)

    # ------------------------------------------------------------ first run
    section("first run: nothing is served until setup is done")
    start()
    PROXIED = {"X-Forwarded-For": "203.0.113.9"}  # how a request through a reverse proxy looks
    st, me, _ = call("GET", "/api/me")
    ok(st == 200 and me["mode"] == "setup" and not me["authenticated"] and me["auth_required"] and me["setup"]["available"] and not me["setup"]["needs_token"], f"this machine is asked to set the server up (no token needed from here): {me}")
    ok(call("GET", "/api/dashboards")[0] == 401, "nothing is served before setup, not even to this machine (there is no open mode)")
    st, me, _ = call("GET", "/api/me", headers=PROXIED)
    ok(me["mode"] == "setup" and not me["authenticated"] and me["setup"]["needs_token"], f"through a proxy setup asks for the token: {me}")
    ok(call("GET", "/api/dashboards", headers=PROXIED)[0] == 401, "through a proxy: nothing is served")
    ok(ws(None) == 401, "the live socket is closed")
    st, h, _ = call("GET", "/api/health", headers=PROXIED)
    ok(st == 200 and set(h) == {"ok", "version", "rebuilding"}, f"health tells a stranger only that it is up: {h}")
    ok(call("POST", "/api/ingest/logs", {"logs": [{"service": "t", "level": "info", "message": "m"}]})[0] == 503, "no events are accepted before setup")

    section("creating the first admin")
    new_admin = {"email": "admin@example.com", "name": "Ada Admin", "password": PW["admin"]}
    st, j, _ = call("POST", "/api/setup", new_admin, headers=PROXIED)
    ok(st == 403, f"setup from elsewhere without the token is refused ({st})")
    st, j, _ = call("POST", "/api/setup", {**new_admin, "token": "guess"}, headers=PROXIED)
    ok(st == 403, "setup with a wrong token is refused")
    st, j, _ = call("POST", "/api/setup", {**new_admin, "password": "short", "token": SETUP_TOKEN}, headers=PROXIED)
    ok(st == 400 and "10 characters" in j["error"], f"a short password is refused: {j}")
    st, j, h = call("POST", "/api/setup", {**new_admin, "token": SETUP_TOKEN}, headers=PROXIED)
    ok(st == 200 and "fs_session=" in h.get("Set-Cookie", ""), f"setup with the token creates the admin and signs in ({st} {j})")
    st, j, _ = call("POST", "/api/setup", {"email": "second@example.com", "password": PW["admin"], "token": SETUP_TOKEN})
    ok(st == 409, "setup works once")
    st, me, _ = call("GET", "/api/me")
    ok(me["mode"] == "accounts" and not me["authenticated"] and not me["setup"]["available"], f"with an account, this machine has to sign in too: {me}")
    st, me, _ = call("GET", "/api/me", None, {"cookie": re.search(r"fs_session=([0-9a-f]+)", h.get("Set-Cookie", "")).group(1)})
    ok(me["authenticated"] and me["user"]["role"] == "admin" and "is_super" not in me and "orgs" not in me, f"setup made the first admin: {me['user']}")
    ok(call("GET", "/api/dashboards")[0] == 401, "and is served nothing until it does")

    # ------------------------------------------------- users, keys, sessions
    section("users and keys")
    admin, st, _, h = login("admin@example.com", PW["admin"])
    ok(admin is not None, "the admin signs in")
    cookie = h.get("Set-Cookie", "")
    ok("HttpOnly" in cookie and "SameSite=Lax" in cookie and "Secure" not in cookie and "Path=/" in cookie, f"cookie flags over http: {cookie}")
    _, _, _, h = login("admin@example.com", PW["admin"], headers={"X-Forwarded-Proto": "https"})
    ok("; Secure" in h.get("Set-Cookie", ""), "the cookie is Secure when a trusted proxy says the request came over https")
    A = {"cookie": admin}
    for role in ["editor", "viewer"]:
        st, j, _ = call("POST", "/api/users", {"email": f"{role}@example.com", "name": role.title(), "role": role, "password": PW[role]}, A)
        ok(st == 200 and j["role"] == role and "pw" not in j and "password" not in j, f"create the {role}: {st} {j}")
    ok(call("POST", "/api/users", {"email": "editor@example.com", "role": "viewer", "password": PW["viewer"]}, A)[0] == 400, "one account per email")
    creds = {"none": None, "admin": A}
    for role in ["editor", "viewer"]:
        c, st, _, _ = login(f"{role}@example.com", PW[role])
        ok(c is not None, f"the {role} signs in")
        creds[role] = {"cookie": c}
    st, j, _ = call("POST", "/api/keys", {"name": "reader", "scope": "read"}, A)
    ok(st == 200 and j["token"].startswith("fs_read_"), f"create a read key: {st}")
    creds["key:read"] = {"key": j["token"]}
    ok(call("POST", "/api/ingest/logs", {"logs": []})[0] == 401, "ingest needs a key")
    st, j, _ = call("POST", "/api/keys", {"name": "backend", "scope": "ingest"}, A)
    creds["key:ingest"] = {"key": j["token"]}
    ingest_key_id = j["id"]
    st, j, _ = call("POST", "/api/keys", {"name": "ops", "scope": "admin"}, A)
    creds["key:admin"] = {"key": j["token"]}
    st, j, _ = call("GET", "/api/keys", None, A)
    ok(st == 200 and len(j["keys"]) == 3 and not j["ingest_open"] and all("token" not in k and "hash" not in k for k in j["keys"]), "keys are listed without their secrets, and ingest is not open")

    # ------------------------------------------------------------ the matrix
    section("every route × every credential")
    src = routes_in_source()
    mine = {(m, p) for m, p, _, _, _ in ROUTES}
    ok(src == mine, f"the route list matches the source — only in the source: {sorted(src - mine)}, only here: {sorted(mine - src)}")
    table = {}
    for method, pattern, path, body, access in ROUTES:
        row = []
        for who in CREDS:
            cred = creds[who]
            if path in ENDS_SESSION and cred and "cookie" in cred:
                c, _, _, _ = login(f"{who}@example.com", PW[who])
                cred = {"cookie": c}
            if pattern == "/api/live":
                st, j = ws(cred), None
                denied = st != 101
            else:
                headers = {"Content-Type": "application/json"} if path.startswith("/v1/") else None
                st, j, _ = call(method, path, body, cred, headers=headers)
                denied = refused(st, j, access)
            if path == "/api/account/sign-out-everywhere" and cred and "cookie" in cred:
                # that ended every session of the account, the one in `creds` too
                creds[who] = {"cookie": login(f"{who}@example.com", PW[who])[0]}
            want = who in ALLOW[access]
            row.append((who, st, not denied))
            ok((not denied) == want, f"{method} {pattern} as {who}: {'allowed' if not denied else 'refused'} ({st}), expected {'allowed' if want else 'refused'}")
            if not denied and st >= 500 and pattern not in ("/api/admin/backup",):
                ok(False, f"{method} {pattern} as {who}: server error {st} {j}")
        table[(method, pattern)] = (access, row)
    n_allow = sum(1 for _, row in table.values() for _, _, a in row if a)
    n_deny = sum(1 for _, row in table.values() for _, _, a in row if not a)
    print(f"  {len(ROUTES)} routes × {len(CREDS)} credentials = {len(ROUTES) * len(CREDS)} calls: {n_allow} allowed, {n_deny} refused")
    if args.verbose:
        for (m, p), (access, row) in table.items():
            print(f"  {m:7} {p:36} {access:7} " + " ".join(f"{'+' if a else '-'}{st}" for _, st, a in row))
    A = creds["admin"]
    admin = A["cookie"]
    ok(call("GET", "/api/nope")[0] == 404 and call("GET", "/api/nope", None, A)[0] == 404, "an unknown /api path is a 404, not the dashboard page")
    ok(call("GET", "/some/page")[0] in (200, 404), "the dashboard's own files need no sign-in")

    # -------------------------------------------------------------- details
    section("CSRF, sessions, lockout")
    E, V = creds["editor"], creds["viewer"]
    st, j, _ = call("POST", "/api/dashboards", {"title": "csrf"}, E, csrf=False)
    ok(st == 403 and j["code"] == "csrf", "a session without the CSRF header cannot change anything")
    ok(call("POST", "/api/dashboards", {"title": "csrf"}, E, headers={"Sec-Fetch-Site": "cross-site"})[0] == 403, "nor can a cross-site request")
    ok(call("POST", "/api/query", Q, V, csrf=False)[0] == 200, "reading needs no CSRF header")
    ok(call("POST", "/api/dashboards", {"title": "by key"}, creds["key:admin"], csrf=False)[0] == 200, "an API key needs no CSRF header")
    ok(call("GET", "/api/dashboards", None, {"key": "fs_read_" + "0" * 64})[0] == 401, "an unknown key is refused")
    ok(call("GET", "/api/dashboards", None, {"cookie": "0" * 64})[0] == 401, "an unknown session is refused")
    ok(ws(V) == 101 and ws(None) == 401 and ws(creds["key:ingest"]) == 403, "the live socket: viewer yes, nobody no, ingest key no")
    ok(ws(V, {"Sec-Fetch-Site": "cross-site"}) == 403, "the live socket refuses a cross-site page")

    st, j, _ = call("POST", "/api/dashboards", {"title": "Owned"}, E)
    ok(st == 200 and j["owner"]["name"] == "Editor" and j["created_by"]["name"] == "Editor" and j["updated_by"]["name"] == "Editor", f"a dashboard records who made it: {j.get('owner')}")
    did = j["id"]
    st, j, _ = call("PUT", f"/api/dashboards/{did}", {"title": "Owned, edited", "owner": {"id": "x", "name": "Forged"}}, A)
    ok(st == 200 and j["owner"]["name"] == "Editor" and j["updated_by"]["name"] == "Ada Admin", f"…and who edited it last; the owner cannot be forged: {j.get('owner')} {j.get('updated_by')}")
    st, j, _ = call("GET", "/api/dashboards", None, V)
    ok(any(d["id"] == did and d["owner"]["name"] == "Editor" and d["updated_by"]["name"] == "Ada Admin" for d in j["dashboards"]), "the list carries owner and last editor")

    st, j, _ = call("GET", "/api/account", None, V)
    ok(st == 200 and j["user"]["email"] == "viewer@example.com" and len(j["sessions"]) >= 1 and any(s["current"] for s in j["sessions"]), "my account lists my sessions")
    v2, _, _, _ = login("viewer@example.com", PW["viewer"])
    st, j, _ = call("GET", "/api/account", None, V)
    other = [s for s in j["sessions"] if not s["current"]]
    ok(len(other) >= 1, "a second sign-in is a second session")
    ok(call("DELETE", f"/api/account/sessions/{other[0]['id']}", None, creds["editor"])[0] == 404, "nobody can end someone else's session through their own account")
    st, j, _ = call("POST", "/api/account/password", {"current": "wrong", "new": "a new viewer password"}, V)
    ok(st == 403 and "current password" in j["error"], "changing a password needs the current one")
    st, j, _ = call("POST", "/api/account/password", {"current": PW["viewer"], "new": "short"}, V)
    ok(st == 400, "the new password has a minimum length")
    st, j, _ = call("POST", "/api/account/password", {"current": PW["viewer"], "new": "a new viewer password"}, V)
    ok(st == 200, f"change the password: {st} {j}")
    PW["viewer"] = "a new viewer password"
    ok(call("GET", "/api/account", None, V)[0] == 200 and call("GET", "/api/account", None, {"cookie": v2})[0] == 401, "a new password keeps this session and ends the others")
    ok(login("viewer@example.com", PW["viewer"])[0] is not None, "the new password works")

    section("restart: sessions and keys survive")
    stop()
    start()
    ok(call("GET", "/api/account", None, V)[0] == 200 and call("GET", "/api/users", None, A)[0] == 200, "sessions survive a restart")
    ok(call("GET", "/api/dashboards", None, creds["key:read"])[0] == 200, "keys survive a restart")
    ok(call("POST", "/api/ingest/logs", {"logs": []})[0] == 401, "ingest still needs a key after a restart")
    st, j, _ = call("GET", "/api/keys", None, A)
    used = {k["name"]: k["last_used"] for k in j["keys"]}
    ok(used.get("reader") and used.get("backend") and used.get("ops"), f"each key's last use was kept across the restart: {used}")

    c, _, _, _ = login("editor@example.com", PW["editor"])
    ok(call("POST", "/api/logout", None, {"cookie": c})[0] == 200 and call("GET", "/api/dashboards", None, {"cookie": c})[0] == 401, "signing out ends the session on the server")
    c1, _, _, _ = login("editor@example.com", PW["editor"])
    c2, _, _, _ = login("editor@example.com", PW["editor"])
    st, j, _ = call("POST", "/api/account/sign-out-everywhere", None, {"cookie": c1})
    ok(st == 200 and all(call("GET", "/api/dashboards", None, {"cookie": c})[0] == 401 for c in (c1, c2, E["cookie"])), "sign out everywhere ends every session of the account")
    c3, _, _, _ = login("editor@example.com", PW["editor"])
    E = creds["editor"] = {"cookie": c3}
    st, j, _ = call("GET", "/api/users", None, A)
    ed = next(u for u in j["users"] if u["email"] == "editor@example.com")
    st, j, _ = call("DELETE", f"/api/users/{ed['id']}/sessions", None, A)
    ok(st == 200 and j["signed_out"] == 1 and call("GET", "/api/dashboards", None, E)[0] == 401, "an admin can sign a user out")
    c4, _, _, _ = login("editor@example.com", PW["editor"])
    st, j, _ = call("PUT", f"/api/users/{ed['id']}", {"role": "viewer"}, A)
    ok(st == 200 and j["role"] == "viewer" and call("GET", "/api/dashboards", None, {"cookie": c4})[0] == 200 and call("POST", "/api/dashboards", {"title": "no more"}, {"cookie": c4})[0] == 403, "a role change applies at once, to the sessions that are open too")
    call("PUT", f"/api/users/{ed['id']}", {"role": "editor"}, A)
    E = creds["editor"] = {"cookie": c4}
    ok(call("POST", "/api/dashboards", {"title": "again"}, E)[0] == 200, "…in both directions")
    st, j, _ = call("GET", "/api/users", None, A)
    me_id = next(u for u in j["users"] if u["email"] == "admin@example.com")["id"]
    ok(call("PUT", f"/api/users/{me_id}", {"role": "viewer"}, A)[0] == 409 and call("DELETE", f"/api/users/{me_id}", None, A)[0] == 409 and call("PUT", f"/api/users/{me_id}", {"disabled": True}, creds["key:admin"])[0] == 409, "the only admin cannot be demoted, removed or disabled (409)")

    for i in range(5):
        _, st, j, _ = login("viewer@example.com", "wrong password " + str(i))
        ok(st == 401, f"wrong password {i + 1}: 401")
    _, st, j, h = login("viewer@example.com", PW["viewer"])
    ok(st == 429 and int(h.get("Retry-After", "0")) > 0 and j["code"] == "locked", f"after five failures even the right password waits: {st} {j}")
    _, st, j, _ = login("nobody@example.com", "whatever password")
    ok(st == 401 and j["error"] == "Wrong email or password.", "an unknown account answers like a wrong password")
    ok(login("editor@example.com", PW["editor"])[0] is not None, "other accounts are not locked")

    section("keys")
    st, j, _ = call("POST", "/api/keys", {"name": "shop only", "scope": "ingest", "site": "shop"}, A)
    shop = {"key": j["token"]}
    st, j, _ = call("POST", "/api/ingest/events", {"events": [{"name": "a", "visitor": "v1"}, {"name": "b", "visitor": "v1", "site": "shop"}, {"name": "c", "visitor": "v1", "site": "other"}]}, shop)
    ok(st == 202 and j == {"accepted": 3, "rejected": 0}, f"a key limited to a project (a site, before) writes that project: {j}")
    time.sleep(1.2)
    st, j, _ = call("POST", "/api/sql", {"sql": "select site, count(*) from events where name in ('a','b','c') group by 1"}, A)
    ok(j["rows"] == [["shop", 3]], f"…whatever the events say: one that names another is stored under the key's ({j.get('rows')})")
    ok(call("POST", "/api/ingest/logs", {"logs": []}, creds["key:read"])[0] == 401 and call("POST", "/api/ingest/logs", {"logs": []}, A)[0] == 401, "a read key or a browser session cannot send data")
    st, j, _ = call("DELETE", f"/api/keys/{ingest_key_id}", None, A)
    ok(st == 200 and j["revoked_at"], "revoke a key")
    ok(call("POST", "/api/ingest/logs", {"logs": []}, creds["key:ingest"])[0] == 401, "a revoked key stops working at once")
    ok(call("POST", "/v1/logs", {"resourceLogs": []}, creds["key:ingest"], headers={"Content-Type": "application/json"})[0] == 401, "…on the OTLP endpoints too")
    ok(call("POST", "/api/keys", {"name": "x", "scope": "read", "site": "shop"}, A)[0] == 400, "only ingest keys take a project")

    section("SQL guard and audit log")
    for bad in ["select * from meta_auth_users", "select * from meta_auth_sessions", "select * from meta_audit", "select doc from meta_alert_channels", "select * from read_blob('" + args.db + "')", "select * from query_table('meta_' || 'auth_users')"]:
        st, j, _ = call("POST", "/api/sql", {"sql": bad}, A)
        ok(st == 403, f"SQL cannot read secrets ({st}): {bad}")
    ok(call("POST", "/api/sql", {"sql": "select count(*) from meta_dashboards"}, E)[0] == 200, "ordinary SQL still works")
    call("POST", "/api/admin/backup", None, A)
    call("DELETE", f"/api/dashboards/{did}", None, E)
    st, j, _ = call("GET", "/api/audit?limit=500", None, A)
    ok(st == 200 and j["retention_days"] == 365, "the audit log answers")
    # one log: what is done in the dashboard, sign-ins and their failures, "my account"
    ok({e["action"] for e in j["entries"]} >= {"login.failed", "login.blocked", "logout", "password.change", "dashboard.create", "sql.run"}, "one audit log has the sign-in trouble and what was done")
    seen = {}
    for e in j["entries"]:
        seen.setdefault(e["action"], e)
    for action in ["setup", "login", "login.failed", "login.blocked", "logout", "user.create", "user.role", "key.create", "key.revoke", "password.change", "session.revoke_all", "dashboard.create", "dashboard.update", "dashboard.delete", "admin.backup", "admin.rebuild", "sql.run", "sql.refused", "access.denied"]:
        ok(action in seen, f"audit log has {action}")
    ok(seen.get("sql.run", {}).get("detail", {}).get("sql", "").startswith("select"), "SQL statements are recorded as text")
    ok(seen.get("dashboard.delete", {}).get("actor") == "editor@example.com" and seen["dashboard.delete"]["target"] == did, f"entries say who and what: {seen.get('dashboard.delete')}")
    ok(seen.get("login.failed", {}).get("actor") in ("viewer@example.com", "nobody@example.com") and seen["login.failed"]["ip"] == "127.0.0.1", "failed sign-ins record the name tried and the address")
    whole = json.dumps(j)
    ok(not any(p in whole for p in list(PW.values()) + [SETUP_TOKEN, creds["key:admin"]["key"], admin]), "no password, token, key or session in the audit log")
    st, j, _ = call("GET", "/api/audit?action=login&limit=3", None, A)
    ok(st == 200 and len(j["entries"]) == 3 and j["next"] and all(e["action"].startswith("login") for e in j["entries"]), "the audit log filters and pages")
    stop()
    log = open(LOG).read()
    ok(not any(p in log for p in list(PW.values()) + ["wrong password", creds["key:admin"]["key"], admin]), "no password, key or session token in the server log")

    # ------------------------------------------------------------------ CLI
    section("featherstat user … on the database file")
    env = {k: v for k, v in os.environ.items() if not k.startswith("FEATHERSTAT_")}
    def cli(*a, stdin=None):
        r = subprocess.run([args.bin, "--db", args.db, "user", *a], env=env, input=stdin, capture_output=True, text=True, timeout=60)
        return r.returncode, r.stdout + r.stderr
    rc, out = cli("list")
    ok(rc == 0 and "admin@example.com" in out and "viewer@example.com" in out, f"user list: {out.strip()}")
    rc, out = cli("passwd", "--email", "admin@example.com", stdin="recovered password 9\n")
    ok(rc == 0 and "password changed" in out, f"user passwd (password on standard input): {out.strip()}")
    rc, out = cli("add", "--email", "second@example.com", "--role", "admin", "--password", "second admin password")
    ok(rc == 0, f"user add: {out.strip()}")
    rc, out = cli("add", "--email", "second@example.com", "--password", "second admin password")
    ok(rc != 0 and "already" in out, "user add refuses a duplicate")
    rc, out = cli("role", "--email", "second@example.com", "--role", "viewer")
    ok(rc == 0 and "now viewer" in out, f"user role: {out.strip()}")
    rc, out = cli("remove", "--email", "admin@example.com")
    ok(rc != 0 and "only" in out, f"user remove keeps the last admin: {out.strip()[:100]}")
    rc, out = cli("remove", "--email", "second@example.com")
    ok(rc == 0, f"user remove: {out.strip()}")
    start()
    rc, out = cli("list")
    ok(rc != 0 and "in use" in out and "Stop the server" in out, f"with the server running the CLI says why it cannot: {out.strip()[:120]}")
    ok(call("GET", "/api/users", None, A)[0] == 401, "the CLI's password change signed the admin out")
    A2, st, _, _ = login("admin@example.com", "recovered password 9")
    ok(A2 is not None, "…and the recovered password signs in")
    st, j, _ = call("GET", "/api/audit?actor=cli", None, {"cookie": A2})
    ok(st == 200 and {e["action"] for e in j["entries"]} >= {"user.password", "user.create", "user.role", "user.delete"}, "CLI changes are in the audit log")
    stop()

    # --------------------------------------------------------------- legacy
    section("legacy settings: FEATHERSTAT_PASSWORD and FEATHERSTAT_INGEST_TOKEN")
    cleanup_files()
    start({"FEATHERSTAT_PASSWORD": "the old shared password", "FEATHERSTAT_INGEST_TOKEN": "the-old-ingest-token"})
    st, me, _ = call("GET", "/api/me")
    ok(me["mode"] == "setup" and not me["authenticated"] and me["shared_password"], f"before setup: {me['mode']}")
    ok(call("POST", "/api/login", {"password": "the old shared password"})[0] == 401, "before setup the shared password opens nothing")
    ok(call("POST", "/api/ingest/logs", {"logs": []}, {"key": "the-old-ingest-token"})[0] == 503, "before setup the ingest token stores nothing")
    st, j, _ = call("POST", "/api/setup", {"email": "first@example.com", "password": "first admin password", "token": SETUP_TOKEN}, headers=PROXIED)
    ok(st == 200, f"setup: {st} {j}")
    st, me, _ = call("GET", "/api/me")
    ok(me["mode"] == "accounts" and not me["authenticated"] and me["auth_required"] and me["shared_password"], f"a password-protected server still asks for the password: {me}")
    ok(call("GET", "/api/dashboards")[0] == 401, "and serves nothing without it")
    ok(call("POST", "/api/login", {"password": "nope"})[0] == 401, "wrong shared password")
    st, j, h = call("POST", "/api/login", {"password": "the old shared password"})
    S = {"cookie": re.search(r"fs_session=([0-9a-f]+)", h.get("Set-Cookie", "")).group(1)} if st == 200 else None
    ok(st == 200 and S, "the shared password signs in (the old request shape)")
    st, me, _ = call("GET", "/api/me", None, S)
    ok(me["user"]["kind"] == "shared" and me["user"]["role"] == "admin", f"as admin by default: {me['user']}")
    ok(call("POST", "/api/dashboards", {"title": "legacy"}, S)[0] == 200 and call("POST", "/api/admin/clear-cache", None, S)[0] == 200, "it can do what it could before")
    ok(call("GET", "/api/account", None, S)[0] == 403, "it has no account of its own")
    ok(call("POST", "/api/ingest/logs", {"logs": []})[0] == 401, "ingest needs a key")
    ok(call("POST", "/api/ingest/logs", {"logs": []}, {"key": "the-old-ingest-token"})[0] == 202, "FEATHERSTAT_INGEST_TOKEN is one")
    ok(call("POST", "/v1/logs", {"resourceLogs": []}, {"key": "the-old-ingest-token"}, headers={"Content-Type": "application/json"})[0] == 200, "…on the OTLP endpoints too")
    ok(call("GET", "/api/dashboards", None, {"key": "the-old-ingest-token"})[0] == 403, "the ingest token cannot read")
    stop()
    start({"FEATHERSTAT_PASSWORD": "the old shared password", "FEATHERSTAT_PASSWORD_ROLE": "viewer"})
    st, j, h = call("POST", "/api/login", {"password": "the old shared password"})
    S = {"cookie": re.search(r"fs_session=([0-9a-f]+)", h.get("Set-Cookie", "")).group(1)}
    ok(call("GET", "/api/dashboards", None, S)[0] == 200 and call("POST", "/api/dashboards", {"title": "no"}, S)[0] == 403, "FEATHERSTAT_PASSWORD_ROLE=viewer makes the shared login read-only")
    ok(login("first@example.com", "first admin password")[0] is not None, "accounts and the shared password work side by side")
    stop()
    start()
    ok(call("GET", "/api/dashboards", None, S)[0] == 401, "without FEATHERSTAT_PASSWORD its sessions stop working")
    stop()
    ok("FEATHERSTAT_PASSWORD is deprecated" in open(LOG).read(), "the log says the shared password is deprecated")

    print(f"\n{checks} checks, {len(fails)} failed")
    for f in fails:
        print("  FAIL", f)
    return 1 if fails else 0


if __name__ == "__main__":
    code = 1
    try:
        code = main()
    finally:
        stop()
        if not args.keep:
            cleanup_files()
    sys.exit(code)
