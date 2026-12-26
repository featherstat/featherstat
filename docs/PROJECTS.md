# Projects, sources and people

One Featherstat server is one team. This page is the model, how an existing database is
brought up to date, the settings, the command line, how a project is moved to another
server, and the complete HTTP reference for everything about accounts, projects and
sources. The older reference (`docs/API.md`) describes every data route; what they
gained is in [Scope](#scope-one-project-one-source).

An earlier development build had several teams on one server, with a platform database,
super admins and support sessions. That is gone: another team runs a server of its own.
[What changed since the multi-team build](#what-changed-since-the-multi-team-build) lists
every route that was removed or changed shape.

Code: `src/projects.rs` (projects, sources, scope, `/api/projects*`, `/api/sources*`),
`src/auth.rs` (accounts, sessions, keys, the route table `POLICY`, the gate),
`src/accounts.rs` (sign-in, setup, members, invitations, keys, audit), `src/legacy.rs`
(migration), `src/transfer.rs` (export / import). Tests: `tools/projecttest.py`,
`tools/authtest.py`, `cargo test`.

## The model

```
server  (one team, one database file)
└── project   one product: a web shop, a mobile app …
    └── source   one part of it that sends data: web, android, ios, admin-service, db …
```

**People** have one role each, for the whole server (each includes the ones before it):

| role | may |
| --- | --- |
| `viewer` | read everything: dashboards, Explore, Insights, logs, every project |
| `editor` | also create and change dashboards, alerts, channels, monitors; run SQL |
| `admin` | also people and invitations, projects, sources and ingest keys, API keys, retention, scrubbing, privacy export / erase, backups, the audit log |

Everyone who is signed in sees every project. (Nothing in the storage prevents
per-person project access later: rows carry their project, and every reading route
already takes a project scope.)

The server always keeps one admin who can sign in: the last one cannot be removed,
demoted or disabled, not through the API, not with an admin key, not on the command
line (`409`).

**Project**: one product. Identity: a UUID (`id`). It also has a **slug** (`shop`:
lower-case letters, digits, `-`, `_`, `.`; at most 64) and a **name** (a label, free to
change).

**Source**: one part of a project that sends data. It has a UUID, a slug (unique within
its project), a name, a **type** (`website`, `mobile_app`, `backend_service`, `database`,
`other`), for websites a list of allowed **domains**, and one or more **ingest keys**.

### What rows store

| | field on every row | holds | label in the UI |
| --- | --- | --- | --- |
| project | `site` | the project's **slug** | Project |
| source | `origin` | the source's **slug** | Source |

`site` is the column events and sessions always had; requests, logs, metrics and uptime
checks now have it too. `origin` is new on events, sessions, requests, logs and metrics.
(Uptime checks belong to a project, not to a source.)

Why the slug and not the UUID: rows are read by people, in filters (`site:shop
origin:web`), in SQL, in exports, and `site = 'shop'` is readable where a UUID is
not; saved dashboards and filters keep working unchanged; and the rollup tables stay
small (a 7-byte string compresses better than 36 random characters in every rollup
row). The price: **a slug cannot be changed once rows carry it** (the name can). The
UUID is the identity everywhere else (the API, keys, pins on dashboards / alerts /
monitors, exports, the audit log) so a project that is moved to another server keeps
its identity even when it has to take another slug there (`import --as`, which rewrites
the slug on the way in).

**Naming.** Events already had a field called `source`: where a visit came from
(Google, Direct, a newsletter). It keeps its key and its meaning (saved filters such as
`source:Google` work as before) and is now labelled **Traffic source**. The part of the
project that sent a row is `origin`, labelled **Source**.

**`platform` and `service` stay** and mean what they meant: what the sender says about
itself (`platform`: web / ios / android / server on events; `service` on requests, logs,
metrics). `origin` is who was *allowed* to send: it comes from the key, not from the
row. One source can report several services (an OpenTelemetry collector), several
sources can report the same platform (a website and an admin website). For rows from
senders without a source key, and for rows stored before sources existed, `origin` is
taken from `platform` (events, sessions) or `service` (requests, logs, metrics), so
they can be filtered and split by source like everything else.

### The key decides

An ingest key belongs to one source, and so decides **project and source** of
everything sent with it: the browser beacon (`/e?k=`), `/api/ingest/*`, OTLP `/v1/*`.
A sender cannot file data under another project or source: a `site` / `project` /
`origin` it names is **replaced** by the key's (not rejected; `/api/admin/ingest-stats`
counts such events as `overridden_rows`). A website source's allowed domains are
enforced for its key.

Senders without a source key keep working:

| sender | project (`site`) | source (`origin`) |
| --- | --- | --- |
| a source's key | the key's | the key's |
| a key with a project only (made with `POST /api/keys`, or a site key of an earlier version) | the key's | the row's `platform` / `service` |
| `FEATHERSTAT_INGEST_TOKEN`, a key without project, demo mode | what the row says (`site`; for requests / logs / metrics also `project`), else none (`default` for events) | the row's `platform` / `service` |

A project or source that such a sender names for the first time is put on record
automatically (a source's type is guessed from its name: `web` → website, `ios` /
`android` → mobile app, else backend service), without a key.

### Removing

Removing a project or a source **stops it accepting data**: every key of it is refused
(`403`): and takes it out of the lists. **No row is deleted**, and its data can still
be read (scopes and filters work as before). It can be restored. Deleting data is what
the privacy and retention tools are for (`docs/PRIVACY.md`).

### One database

Everything is in the one DuckDB file (`--db`): data, rollups, accounts
(`meta_auth_users`), sessions, API keys, invitations, projects (`meta_projects`),
sources (`meta_sources`), dashboards, alerts, the audit log (`meta_audit`). One backup
covers all of it. Next to it, as before: `<db>.journal/` (the ingest journal) and
`<db>.salt` (the visitor-hash salt, deliberately not in the database).

The database is opened with DuckDB's `enable_external_access = false` and
`lock_configuration = true` (`db::harden`): no `ATTACH`, no file or HTTP readers, no
`COPY`, no extensions, and no `SET` that would undo it, for every connection, the SQL
page's included. On top of that `/api/sql` accepts only reads, and a check by DuckDB's own parser
(`sqlguard`) keeps the account tables, the audit log and channel secrets out of
it. (`meta_projects` and `meta_sources` hold no secrets and can be read with SQL.)

## Migration

Automatic, on the first start of this version (server or command line), and
non-destructive: no database file is moved, rewritten as a whole or deleted.

**(a) A database from before the multi-team build** keeps its accounts in its own
`meta_auth_*` tables. That is where they live again: logins, roles, passwords, open
sessions and API keys work as they did. Nothing to import.

**(b) A database that ran on the multi-team build** has a directory next to it,
`<db>.platform/` (or `FEATHERSTAT_DATA_DIR`), whose `platform.duckdb` holds the logins,
memberships, sessions, keys and invitations. They are imported into the database, once:

* super admins and admins of the default team → `admin`; its other members keep
  their role (`editor`, `viewer`); disabled logins stay disabled;
* logins that belonged only to other teams are not imported;
* sessions of imported logins, the default team's API keys and its pending
  invitations come along (people stay signed in, keys and links keep working);
* accounts the database itself still had from before that build (a stale copy, not read
  since) are replaced, otherwise accounts deleted in the meantime would come back.
  They are kept aside in `meta_auth_users_before_import` (and `…_sessions_…`,
  `…_keys_…`).

The directory is **left in place**, unchanged except for a note,
`IMPORTED-INTO-MAIN-DATABASE.txt`; it is not read again (the database also remembers:
`meta_kv.platform_imported`) and can be archived. If it holds databases of **other
teams** (`orgs/<id>/data.duckdb`), their data is **not imported**; the log has
one warning that names the path. To use one, run a Featherstat of its own on that file.

**Both: projects and sources.** Rows from before have no `origin`, and requests, logs,
metrics and checks no `site`. Once (`meta_kv.projects_v`):

1. the new columns are added to the stored tables (`ALTER TABLE … ADD COLUMN`; old rows:
   empty);
2. `origin` of old rows is filled from `platform` (events, sessions) and `service`
   (requests, logs, metrics);
3. every distinct `site` becomes a project (slug = name = the value; a new UUID), and
   every (site, origin) pair a source, without keys;
4. requests, logs, metrics and checks had no project: **if the database has exactly one
   project they are filed under it** (the server's own `featherstat.*` metrics
   excepted). With several projects they stay without one (they show under "All
   projects" and under no single project) until you say whose they are, with the
   server stopped: `featherstat project adopt <project> [--service <name>]…`
   (`--dry-run` first says how many rows; the rollups of those days are recounted).

**Rollups are rebuilt** on that first start: project and source are now part of the
rollup tables of sessions, requests, logs, metrics and checks, and events got rollups by
source, so the rollup signature changed. This is needed, without it a dashboard scoped
to a project could not be answered from rollups for anything but events. The server
answers from raw rows while it rebuilds (`"rebuilding": true` in `/api/health`).
Measured: 14 days × 20,000 events/day (280 k events, 364 k requests, 4.3 M metric
samples) 14 s; 7 days × 300,000 events/day (2.1 M events) 24 s; `docs/CAPACITY.md` has
the figures for large databases. The database grows by about 10 % (the new columns and
rollup tables).

## Settings

| flag / environment | default | |
| --- | --- | --- |
| `--db` `FEATHERSTAT_DB` | `data/featherstat.duckdb` | the database: everything is in it |
| `serve --demo` `FEATHERSTAT_DEMO=1` | off | demo mode, see below |
| `serve --invite-days` `FEATHERSTAT_INVITE_DAYS` | 7 | how long an invitation link works |
| `FEATHERSTAT_SETUP_TOKEN` | random, printed in the log | asked for when setup is done from another machine |
| `FEATHERSTAT_PUBLIC_URL` | – | where people open the dashboard: used in snippets and invitation links |
| `FEATHERSTAT_INGEST_TOKEN` | – | a built-in ingest key without a project |
| `FEATHERSTAT_PASSWORD` (deprecated) | – | a shared login (role: `FEATHERSTAT_PASSWORD_ROLE`); works only after setup |
| `FEATHERSTAT_DATA_DIR` | `<db>.platform` | only read once, to find the directory of the multi-team build (migration b) |

Gone: `--data-dir`, `--org`, `--org-memory-mb` / `FEATHERSTAT_ORG_MEMORY_MB`,
`--org-threads` / `FEATHERSTAT_ORG_THREADS`, `--support-minutes` /
`FEATHERSTAT_SUPPORT_MINUTES`, `FEATHERSTAT_SUPPORT_SECONDS`.

### First start

Until an admin exists the server shows no data and accepts no events (ingest
included): data routes answer 401, ingest answers 503. Setup
(`POST /api/setup`) from the machine itself (loopback peer, `Host: localhost`, no proxy
headers) works directly; from anywhere else it needs the setup token printed in the
log. Setup creates the admin, the first project and its first source, and returns that
source's key and snippet. From a shell instead:
`featherstat --db <file> user add --email you@example.com --role admin`.

### Demo mode

`featherstat serve --demo`: open to requests that come straight from this machine, as an
admin (`kind: "local"`), and ingest without a key. It refuses to start on a non-loopback
bind address, and says `DEMO MODE` in the log. `tools/dev.sh` and `tools/simulate.mjs`
rely on it.

## Command line (server stopped)

```
featherstat [--db F] user add --email E [--name N] [--role admin|editor|viewer] [--password P]
featherstat user list | passwd --email E | role --email E --role R | remove --email E
featherstat user disable|enable --email E

featherstat project add --name "Shop" [--slug shop]
featherstat project list
featherstat project rename <project> --name "New name"        # the label; the slug stays
featherstat project remove|restore <project>                  # stops / resumes accepting data; deletes nothing
featherstat project adopt <project> [--service S]… [--dry-run]  # file requests / logs / metrics / checks that have no project under this one
featherstat project export <project> --out <new directory>
featherstat project import <directory> [--as <new-slug>]

featherstat source add --project <project> --name web [--slug web] [--type website] [--domain shop.example.com]…
featherstat source list [--project <project>]                 # key prefixes, never keys
featherstat source remove --project <project> <source>        # stops accepting data; deletes nothing
featherstat source rotate-key --project <project> <source>    # prints the new key once, revokes the old
```

`<project>` and `<source>` are a UUID or a slug. Passwords: `--password`,
`FEATHERSTAT_USER_PASSWORD`, standard input, or a prompt. `source add` and
`rotate-key` print the key once. Everything is written to the audit log with the actor
`cli`. The server holds the database while it runs: stop it first (or use the
dashboard).

Gone: `featherstat org …`, `featherstat super …`, `user … --in <org>`, `user add --super`.

## Moving a project to another server

A project can be taken out of one Featherstat and put into another: a product is sold
and its new owner runs their own server: **export, hand over the directory, import.**

```
# old server (stopped)
featherstat --db data/featherstat.duckdb project export shop --out /tmp/shop-export

# new server (stopped)
featherstat --db data/featherstat.duckdb project import /tmp/shop-export [--as shop-2]
```

**Both commands need the server stopped.** They read and write the database file
directly, on a connection of their own that no HTTP request can reach (the server's own
connections cannot read or write files at all, see "One database"). Before exporting,
whatever the ingest journal still holds is put into the database, so a cleanly or
uncleanly stopped server exports everything it had acknowledged. There is no HTTP route
for export or import.

### What an export is

A directory in an open format: Parquet and JSON, readable without Featherstat:

| file | |
| --- | --- |
| `manifest.json` | `format` (`featherstat-project-export`), `format_version` (1), `featherstat_version`, `exported_at`, the project's `id` / `slug` / `name`, its sources' `id` / `slug` / `type`, `home_tz_offset_min`, per dataset `rows` / `min_ts` / `max_ts` / `file`, counts of keys, dashboards, alert rules and monitors, and `files`: the size and SHA-256 of every other file |
| `events.parquet`, `sessions.parquet`, `requests.parquet`, `logs.parquet`, `metrics.parquet`, `checks.parquet` | the project's rows of each dataset (`site` = its slug), every column, ordered by time, zstd-compressed |
| `meta.json` | the project record, its sources (removed ones too), its **ingest keys as SHA-256 hashes**, the dashboards pinned to it, its alert rules and monitors, its ingest rules (`/api/admin/sites/{slug}`), and the server's insights settings |

Event properties are not a file of their own: they are derived from `events.props` when
the events are imported (`manifest.datasets.event_props.rows` says how many to expect).

**In it:** everything that belongs to the project. **Not in it:** any other project's
rows or records, accounts, sessions, API keys that can read, notification channels and
their secrets, the audit log, findings, and the visitor-hash salt.

**Keys travel.** The export contains the hashes of the project's ingest keys, so the
deployed website and apps keep working once they are pointed at the new server's
address: nothing has to be re-keyed. The keys themselves cannot be read from the
export, but whoever has it (and the old server's owner, who still knows the keys) can
send data as those sources: rotate the keys on the new server
(`featherstat source rotate-key`) when that matters.

### What import does

* **Refuses** an export that is damaged in any way: a missing, truncated or changed
  file (sizes and SHA-256 are checked before anything is written), a row count that
  does not match the manifest, a newer format version, with `Nothing was imported`.
* **Refuses a project that is already there** (the same UUID): a project is not imported
  twice. (There is no `--replace`.)
* **If the slug is taken** by another project here (or rows are already stored under
  it), it refuses and asks for `--as <new-slug>`; the rows are then stored under the new
  slug. The project keeps its UUID and its name; pins on dashboards, alert rules and
  monitors are by UUID and still fit.
* **All or nothing.** Rows and records are written in one transaction: an import that
  fails leaves the database as it was.
* **Rebuilds the rollups** of the days that got rows: recounted from the raw rows, so
  every answer about the imported project (and about everything else) equals the raw
  rows. If that is interrupted, the next start rebuilds all rollups.
* Never imports accounts or anything of another project. Imported keys are ingest keys
  whatever the file says. Alert rules arrive **switched off and without channels** (the
  channels were the other server's); the server's insights settings are only taken when
  the new server has none.

### Visitor ids after a move

Visitor ids are hashes of address and user agent with a secret salt that lives in
`<db>.salt` and is replaced every day (`docs/PRIVACY.md`). Ids that are already stored
are data: they are exported and imported as they are, and every count over past days is
unchanged. The salt is **not** exported, it is what makes the ids irreversible. So on
the day of the move, a visitor who was seen on the old server in the morning gets a
different id on the new server in the afternoon and counts as a second visitor **for
that one day** (signed-in users are counted by `user_id` and are not affected). From the
next day on nothing differs: the old server would have used a new salt too. To avoid
even that, copy today's `<db>.salt` next to the new database before starting it: a
manual step on purpose, and only possible when the new server has no data of its own
that day.

---

# HTTP reference

Conventions (unchanged): JSON in and out; errors are `{"error": "…"}` and, from the
access check, also `"code"`; times are epoch milliseconds; a browser session must send
the header `X-Featherstat-CSRF: 1` (any value) on every state-changing request; API
keys go in `Authorization: Bearer <key>`.

Refusals of the access check: `401 unauthenticated` (no session), `401 bad_key`,
`403 forbidden` (the role is too low: `"needs": "viewer" | "editor" | "admin"`),
`403 setup_required` (a key or shared-password session on a server without an admin),
`403 csrf`.

## Setup

### `GET /api/setup` (anyone)

```json
{"available": true, "needs_token": false,
 "existing_projects": [{"id": "7def40c2-a94a-4c41-b07e-7b5cde7ac110", "slug": "shop", "name": "shop"}],
 "source_types": ["website", "mobile_app", "backend_service", "database", "other"],
 "min_password": 10}
```

`available`: no admin exists yet. `needs_token`: this request does not come from the
server's own machine, so `POST /api/setup` needs `token`. `existing_projects`: the
database already holds data (a migrated one): offer these instead of asking for a
first project. The same object is in `GET /api/me` as `setup`.

### `POST /api/setup` (anyone, once)

```json
{"email": "you@example.com", "name": "You", "password": "…",
 "token": "from the server log, when needs_token",
 "project": {"name": "Shop", "slug": "shop"},
 "source": {"name": "web", "slug": "web", "type": "website", "domains": ["shop.example.com"]}}
```

`project` and `source` are optional (`source` needs `project`); `slug`s default to the
names; `source.type` defaults to `website`. A `project` whose slug exists already (a
migrated database) is taken as it is. Sets the session cookie.

```json
{"ok": true,
 "user": {"id": "u630bdd48bea0", "email": "you@example.com", "name": "You", "role": "admin", "disabled": false, "created_at": 0, "updated_at": 0},
 "project": {"id": "0b6f…-uuid", "slug": "shop", "name": "Shop", "created_at": 0, "updated_at": 0, "removed_at": null},
 "source": { … Source … },
 "key": { … Key …, "token": "fs_ingest_36a1…" },
 "snippet": "<script defer src=\"https://YOUR-FEATHERSTAT-HOST/t.js\" data-site=\"shop\" data-key=\"fs_ingest_36a1…\"></script>"}
```

`project` is `null` and `source`, `key`, `snippet` are absent when they were not asked
for. `key.token` and `snippet` are shown this one time. The snippet's origin is
`FEATHERSTAT_PUBLIC_URL` when set, else the literal `https://YOUR-FEATHERSTAT-HOST`:
the dashboard replaces that with its own origin. Errors: 409 set up already, 403 wrong
or missing token, 400 bad email / short password / a source without a name or of an
unknown type (nothing is created), 429 too many wrong tokens.

## Sign-in and "who am I"

### `GET /api/me` (anyone)

```json
{"authenticated": true,
 "auth_required": true,
 "mode": "accounts",
 "demo": false,
 "user": {"id": "u630bdd48bea0", "kind": "user", "name": "You", "email": "you@example.com", "role": "admin", "scope": null},
 "setup": {"available": false, "needs_token": false, "existing_projects": [], "source_types": ["website", "…"], "min_password": 10},
 "shared_password": false,
 "sql_role": "editor",
 "min_password": 10,
 "version": "0.1.0"}
```

* `mode`: `setup` (no admin: show the setup screen), `accounts` (show sign-in when
  `authenticated` is false), `demo` (open; `auth_required` is false).
* `user`: `null` when not signed in. `kind`: `user` | `key` | `shared` | `local` (demo).
  `role`: `viewer` | `editor` | `admin` (`null` for a key that can only send data).
  `scope`: a key's scope, else `null`.
* `shared_password: true`: the sign-in screen may offer the password-only form.
* `sql_role`: the lowest role that may use `/api/sql`.

### `POST /api/login` (anyone)

`{"email","password"}` (or only `password` for the deprecated shared login). Sets the
cookie.

```json
{"ok": true, "user": { … User … }, "role": "admin"}
```

`user` is `null` for the shared login. `401` wrong email or password (a disabled login
answers the same); `429` `{"code": "locked", "retry_after_s": 30}` after repeated
failures.

### `POST /api/logout` (anyone)

Ends the session → `{"ok": true}`.

### My account (a signed-in person; not a key)

| route | |
| --- | --- |
| `GET /api/account` | `{"user": User, "sessions": [Session], "session_days": 14}` |
| `PUT /api/account` | `{"name"}` → `{"user": User}` |
| `POST /api/account/password` | `{"current","new"}` → `{"ok": true}`; signs out every other session; `403` wrong current password |
| `DELETE /api/account/sessions/{id}` | sign one of my sessions out |
| `POST /api/account/sign-out-everywhere` | `{"ok": true, "signed_out": 3}` |

`User`: `{"id","email","name","role","disabled","created_at","updated_at"}`.
`Session`: `{"id","user_id","created_at","last_seen","expires_at","user_agent","ip","current"}`.

## Members (admin)

### `GET /api/users`

```json
{"users": [{"id": "u1", "email": "ana@example.com", "name": "Ana", "role": "editor", "disabled": false,
            "created_at": 0, "updated_at": 0, "sessions": 1, "last_seen": 0}],
 "shared_password": null, "min_password": 10, "roles": ["viewer", "editor", "admin"]}
```

### `POST /api/users`

`{"email","name","role","password"}` → `User`. `role` defaults to `viewer`. `400`: an
account for that address exists, a bad email, a short password. (An invitation does the
same by link and lets the person choose the password.)

### `PUT /api/users/{id}`

Any of `{"name","email","role","password","disabled"}` → `User`. A new role applies at
once, to open sessions too. A new password, or `disabled: true`, signs the login out
everywhere. **`409`** when it would leave the server without an admin who can sign in
(demoting or disabling the last one), and for disabling one's own login. `404` unknown
id.

### `DELETE /api/users/{id}`

→ `{"ok": true}`. **`409`** for the last admin.

### Sessions

`DELETE /api/users/{id}/sessions` → `{"ok": true, "signed_out": 2}`;
`GET /api/auth/sessions` → `{"sessions": [Session + "email","name"]}` (everyone's);
`DELETE /api/auth/sessions/{id}`.

## Invitations

By link: single use, expiring, with a role. The link is `<public url>/invite/<token>`
(the dashboard has a page at `/invite/:token`). It is also emailed when
`FEATHERSTAT_SMTP_URL`, `FEATHERSTAT_SMTP_FROM` and `FEATHERSTAT_PUBLIC_URL` are all set
and the invitation has an email. An invitation always creates a **new account**.

### `POST /api/invitations` (admin)

`{"email": "ben@example.com", "role": "editor", "expires_days": 7}`: `email` optional
(then whoever holds the link can use it), `role` defaults to `viewer`, `expires_days`
1–90 (default `FEATHERSTAT_INVITE_DAYS`).

```json
{"id": "i3f2a…", "email": "ben@example.com", "role": "editor", "created_by": "you@example.com",
 "created_at": 0, "expires_at": 0, "accepted_at": null, "accepted_by": null, "revoked_at": null, "status": "pending",
 "token": "fsi_9c1e…", "path": "/invite/fsi_9c1e…", "url": "https://stats.example.com/invite/fsi_9c1e…", "emailed": false}
```

`token`, `path`, `url` are shown this one time (only the token's hash is stored). `url`
starts with `FEATHERSTAT_PUBLIC_URL`, or is just the path when that is not set: build
the link from `path` and the page's origin. `400` if that address has an account.

### `GET /api/invitations` (admin)

`{"invitations": [ … without token / path / url / emailed … ], "smtp": false, "default_days": 7}`;
`status`: `pending` | `accepted` | `revoked` | `expired`.

### `DELETE /api/invitations/{id}` (admin)

Revoke a pending one → `{"ok": true}`; `404` otherwise.

### `GET /api/invitations/accept?token=…` (anyone)

```json
{"valid": true, "role": "editor", "email": "ben@example.com",
 "account_exists": false, "signed_in_as": null, "min_password": 10}
```

`404` (`{"error": …}`) when the link was used, revoked, or has expired. `email` is
`null` for an invitation without an address (ask for one). `account_exists`: that
address got an account in the meantime: the invitation cannot be used; they sign in
instead. `signed_in_as`: the browser is signed in (as that email): accepting needs
signing out first.

### `POST /api/invitations/accept` (anyone, not signed in)

`{"token", "name", "password"}`, plus `"email"` when the invitation has none (an
`email` sent for an invitation that has one is ignored). Creates the account with the
invitation's role and signs in (sets the cookie).

```json
{"ok": true, "user": { … User … }}
```

`404` invalid link; `409` with a sentence to show for everything else (an account
exists for that address, a short password, signed in already, a missing email).
`429` after many wrong tokens.

## Projects

`{id}` is the project's UUID or its slug, everywhere.

### `GET /api/projects[?removed=1]` (viewer)

```json
{"projects": [
   {"id": "0b6f6a56-7c1e-4d0b-9a57-3f6b1c1d2e3f", "slug": "shop", "name": "Shop",
    "created_at": 0, "updated_at": 0, "removed_at": null,
    "sources": [ { … Source … } ]}],
 "source_types": ["website", "mobile_app", "backend_service", "database", "other"],
 "public_url": null, "url_placeholder": "https://YOUR-FEATHERSTAT-HOST", "key_placeholder": "{KEY}"}
```

Oldest first. Removed projects (and removed sources) only with `?removed=1`
(`removed_at` is then a time).

### `GET /api/projects/{id}` (viewer) → `Project` with `sources` (removed ones included)

### `POST /api/projects` (admin)

`{"name": "Shop", "slug": "shop"}`: `slug` optional (made from the name) →
`Project` (with `"sources": []`). `400`: no name, a slug that is not plain, a slug that
is taken (removed projects keep theirs).

### `PUT /api/projects/{id}` (admin)

`{"name": "…"}` → `Project`. `400` when `slug` is sent and differs: the slug is what the
stored rows say and cannot be changed.

### `DELETE /api/projects/{id}` (admin) → `Project` with `removed_at` set

Stops it accepting data (every key of its sources answers `403`). Deletes no row.

### `POST /api/projects/{id}/restore` (admin) → `Project`

## Sources and their keys

### `GET /api/projects/{id}/sources[?removed=1]` (viewer)

`{"project": Project, "sources": [Source], "source_types": [ … ]}`

`Source`:

```json
{"id": "66cce352-56ef-4a71-a44d-e45153512533", "project_id": "0b6f6a56-…", "project": "shop",
 "slug": "web", "name": "Website", "type": "website", "domains": ["shop.example.com"],
 "created_at": 0, "updated_at": 0, "removed_at": null,
 "active_keys": 1, "key_prefixes": ["fs_ingest_36a1dc"], "last_used": 0,
 "snippet_template": "<script defer src=\"https://YOUR-FEATHERSTAT-HOST/t.js\" data-site=\"shop\" data-key=\"{KEY}\"></script>"}
```

**A listed source never contains a key.** `key_prefixes` are the first characters of
its active keys (to tell them apart); `snippet_template` has the literal `{KEY}` where
the key goes, and `https://YOUR-FEATHERSTAT-HOST` where the server's address goes unless
`FEATHERSTAT_PUBLIC_URL` is set. For a `website` the template is the tracker tag; for a
`backend_service` or `database` the OpenTelemetry exporter settings and a `curl` line;
for the others a `curl` line. `last_used`: when one of its keys was last used, or
`null`. A full key exists in two answers only: creating one, and rotating.

### `POST /api/projects/{id}/sources` (admin)

`{"name": "Website", "slug": "web", "type": "website", "domains": ["shop.example.com"]}`:
`slug` optional (from the name), `type` defaults to `other`, `domains` only matter for a
website (`example.com`, `*.example.com`; empty = any page).

```json
{"source": { … Source … },
 "key": {"id": "kda764287c3c6", "name": "shop/web", "scope": "ingest", "project": "shop", "site": "shop",
         "source": "66cce352-…", "prefix": "fs_ingest_36a1dc", "created_at": 0, "created_by": "you@example.com",
         "last_used": null, "revoked_at": null, "builtin": false, "token": "fs_ingest_36a1…"},
 "snippet": "<script defer src=\"…/t.js\" data-site=\"shop\" data-key=\"fs_ingest_36a1…\"></script>"}
```

`key.token` and `snippet` this one time. `400`: no usable name, an unknown type, a slug
the project already has, a removed project.

### `GET /api/sources/{id}` (viewer) → `Source`

`{id}` of a source is its UUID.

### `PUT /api/sources/{id}` (admin)

Any of `{"name","type","domains"}` → `Source`. `400` when `slug` is sent and differs.

### `DELETE /api/sources/{id}` (admin) → `Source` with `removed_at` set

Its keys are refused from now on (`403`); its rows stay.

### `POST /api/sources/{id}/restore` (admin) → `Source`

### `GET /api/sources/{id}/keys` (admin)

`{"source": Source, "keys": [Key], "snippet_template": "…{KEY}…"}`: every key the
source ever had, revoked ones included, without tokens.

`Key`: `{"id","name","scope":"ingest","project","site","source","prefix","created_at","created_by","last_used","revoked_at","builtin":false}`
(`project` and `site` are both the project's slug; `source` is the source's UUID).

### `POST /api/sources/{id}/keys` (admin)

`{"name": "optional"}` → `Key` plus `"token"` and `"snippet"` (this one time): a further
key, for a second deployment. `409` for a removed source.

### `DELETE /api/sources/{id}/keys/{key}` (admin) → `Key` (revoked); `404` if it is not this source's

### `POST /api/sources/{id}/rotate-key` (admin)

A new key; every key the source had is revoked. → `Key` plus `"token"`, `"snippet"`
(this one time) and `"revoked": ["kda7…"]`.

### Other API keys: `/api/keys` (admin)

Unchanged in shape: `GET /api/keys` → `{"keys": [Key], "ingest_open": false}` lists
**every** key (sources' keys included; `source` is `null` for the others; the built-in
`FEATHERSTAT_INGEST_TOKEN` has `"builtin": true`); `POST /api/keys`
`{"name","scope":"read"|"admin"|"ingest","project"}` makes a key for scripts (`read` =
viewer, `admin` = admin; an `ingest` key made here decides the project when `project`
is given: slug or UUID; `site` is accepted as before, but no source);
`DELETE /api/keys/{id}` revokes any key.

### Ingest

* `/api/ingest/*`, `/v1/*`: `Authorization: Bearer <ingest key>`.
* `/e` (the browser beacon, which cannot set headers): `?k=<key>` on the URL. The
  tracker does that when the script tag has `data-key`.

Refusals: `401` no key / unknown or revoked key / a key that cannot send
(`{"error": "bad ingest token: …"}`; OTLP: an OTLP status); `403` the key's source or
project was removed (`{"error": "this key's source was removed: it accepts no data"}`);
`503` before setup. A beacon from a page outside a website source's `domains` is
answered `202 {"accepted": 0, "dropped": "origin_not_allowed"}`.

### Per-project ingest rules: `/api/admin/sites` (admin)

Unchanged from `docs/API.md` §13, and now explicitly per project: `{id}` is the
project's slug; the document holds `daily_quota`, `honor_gpc`, `honor_dnt`,
`beacon_rate`, `beacon_burst` and `domains` (a project-wide allowlist; a website
source's own `domains` are checked in addition). Creating one no longer creates a key
and deleting one no longer revokes keys: keys belong to sources.

## Scope: one project, one source

Every route that reads data takes two optional parameters **on the URL**:

```
?project=<UUID or slug>          one project
?project=<…>&source=<UUID or slug>   one source of it
?source=<UUID>                   a source's UUID alone (it says which project)
```

Without them the answer is about all projects. `project=*` / an empty value mean the
same. `400` (`{"error": "no such project: …"}`) for a project or source that does not
exist: never a silently unscoped answer. A removed project or source can still be
named.

The scope applies to every dataset in the request: `site = <project slug>` and
`origin = <source slug>` on events, sessions, requests, logs and metrics; on uptime
checks the project only (a source scope does not narrow them).

| route | |
| --- | --- |
| `POST /api/query` | every series of every query |
| `POST /api/rows` | |
| `GET /api/values` | (`field=origin` with `?project=` lists a project's sources that have data; `field=project` is accepted for `site`) |
| `POST /api/funnel`, `POST /api/retention`, `POST /api/flow`, `GET /api/sessions` | |
| `POST /api/insights/explain`, `POST /api/insights/impact` | |
| `GET /api/insights/findings` | the findings of that project (`project` only) |
| `GET /api/live` (WebSocket) | the tail is limited to the scope; the `stats` frames count that project / source only |
| `POST /api/sql` | `$project` and `$source` in the statement become the scope's slugs as string literals, or `NULL` without a scope: `WHERE ($project IS NULL OR site = $project)` |
| `GET /api/dashboards`, `GET /api/monitors` | `?project=` lists that project's (dashboards: also the unpinned ones) |
| `POST /api/alerts/preview` | not from the URL: the rule's own `project` / `source` (below) |

**In filters** the fields are `site` (also spelled `project`) and `origin`:
`project:shop origin:web name:pageview`. `site:` keeps working. `source:` is still
the traffic source. Both can be grouped by (`"group_by": ["project", "origin"]`; the
column comes back named `site`).

`GET /api/schema` labels: `site` → "Project", `origin` → "Source", `source` → "Traffic
source"; it also returns
`"scope": {"project_field": "site", "source_field": "origin", "project_alias": "project", "params": ["project", "source"]}`.

**Cost.** Scoping to a project costs nothing: `site` is the leading dimension of every
rollup. Scoping to a source is answered from rollups for totals and time series
(visitors included), events by name, pages (`o_path`), countries / devices / browsers /
traffic sources by **count** (the cube), and for everything about sessions, requests,
logs and metrics (their rollups carry the source). **Unique visitors of one source
split by another dimension** (visitors by country for the website only) are counted
from raw rows. Measured on 2.1 M events over 7 days (4 threads, cold cache), per widget:
1–6 ms from rollups with or without a scope; the raw-row widgets 9–10 ms (3 ms unscoped,
from rollups). A 15-widget dashboard: 44 ms unscoped, 48 ms for a project, 62 ms for a
project and source.

## Dashboards: pinned or following

A dashboard document has two optional fields:

```json
{"title": "Shop overview", "project": "0b6f6a56-…", "source": null, "widgets": [ … ]}
```

* `project: null` (or absent): the dashboard **follows** whatever project / source the
  viewer has chosen: send the chosen scope with its queries.
* `project` set: it is **pinned**: send `?project=<that>` (and `&source=`) with its
  queries whatever the viewer has chosen.

`POST /api/dashboards` and `PUT /api/dashboards/{id}` accept a UUID or a slug for both
and store the UUIDs (`400` for one that does not exist, or a `source` without
`project`). `GET /api/dashboards` returns `project` and `source` for each entry;
`GET /api/dashboards?project=<p>` lists the dashboards pinned to `p` and the unpinned
ones. The server stores the pin; applying it is the page's job (one parameter on the
query call). Saved filters that use the `$site` variable work as before.

## Alert rules and monitors

**Alert rules** (`/api/alerts`) have two optional fields, `project` and `source`
(UUID or slug in; stored and returned as UUIDs; `null` = all projects). The rule's
query is evaluated with that scope. `400` for one that does not exist. A rule whose
project record is gone shows the error in its status instead of silently watching
everything. `POST /api/alerts/preview` takes them in the rule body the same way.

**Monitors** (`/api/monitors`) have an optional `project` (UUID or slug in, UUID out).
A monitor's checks are stored under that project (`site`), so they follow the project
scope; its "is down" alert rule carries the same project.

**Insights feed.** The standing series (visitors, pageviews, sessions, bounce rate,
events by name, error rate / latency / requests per service, error logs, uptime, host
levels) are read **per project**: the same six grouped queries as before, with the
project as one more group (so the cost of a scan does not grow with the number of
projects) and each project's series is judged against its own history. A finding has
`"project": "<slug>"` (`null` for rows without a project and for pinned series), its
`series_key` ends in `@<slug>`, and its series filter starts with `site:<slug>`, so
"explain" and "make this an alert" stay inside the project. Server-wide totals are no
longer watched as such (with one project they are the same series).

## Audit log (admin)

`GET /api/audit?action=&actor=&q=&limit=100&before=` →
`{"entries": [{"id","ts","actor","kind","action","target","ip","detail"}], "next": "…"|null, "retention_days": 365}`.

One log for everything: `setup`, `login`, `login.failed`, `login.blocked`, `logout`,
`password.change`, `account.update`, `session.revoke*`, `user.create|update|role|password|disable|enable|delete`,
`invitation.create|accept|revoke`, `project.create|update|remove|restore|import`,
`source.create|update|remove|restore`, `key.create|revoke|rotate`, dashboards, alerts,
monitors, channels, settings, privacy, backups, `sql.run`, `sql.refused`,
`access.denied`, `migration`, and everything the command line did (`actor: "cli"`,
`kind: "cli"`). `kind`: `user` | `key` | `shared` | `local` | `cli` | `anonymous`.

---

# What changed since the multi-team build

Everything below is relative to that earlier development build.

## Removed

| removed | instead |
| --- | --- |
| `GET /api/orgs`, `POST /api/session/org`, `GET /api/org` | nothing: there is one team. Projects: `GET /api/projects` |
| header `X-Featherstat-Org` | ignored. The project scope is `?project=` |
| all of `/api/platform/*` (health, orgs and their lifecycle, limits, users, support sessions, platform audit) | members: `/api/users`; audit: `/api/audit`; health: `/api/health`. Limits per team, suspend / trash / purge and support sessions do not exist |
| `GET /api/admin/sites/{id}/keys`, `POST …/keys`, `DELETE …/keys/{key}` | `/api/sources/{id}/keys…`, `/api/sources/{id}/rotate-key` |
| error codes `not_a_member`, `no_org`, `support_session_required`, `org_suspended` | not sent any more |
| ingest refusals `429 events_per_day`, `403 storage_limit` (platform limits) | gone with the limits. New: `403` for a removed project / source |
| `/api/me`: `is_super`, `orgs`, `org`, `support`, `support_sessions`, `org_header`, `user.is_super`, `user.support`, `setup.existing_org` | `user.role` is the role; `setup.existing_projects` |
| `/api/login` answer: `org`, `orgs`, `is_super` | `user`, `role` |
| `/api/setup` request `org`, `site`; answer `org`, `site`, `ingest_key` | request `project`, `source`; answer `project`, `source`, `key` |
| `User.is_super`, `managed`; `new_account` in the `POST /api/users` answer; `account_deleted` in the `DELETE` answer | `User.role`, `User.disabled` |
| `/api/invitations*`: `org_id`, `org`; `can_accept_as_me` in the peek; accepting while signed in (joining with an existing login) | an invitation always creates an account |
| `GET /api/admin/retention`: `ceiling_days` | – |
| `/api/health`: `org` | `projects` (how many) |
| CLI `org …`, `super …`, `--org`, `--data-dir`, `user … --in`, `user add --super` | `project …`, `source …` |

## Changed shape or meaning

| route | change |
| --- | --- |
| `GET /api/me` | shape above; `mode` is still `setup` \| `accounts` \| `demo` |
| `POST /api/setup` | creates the admin, the first project and its first source |
| `POST /api/login` | `{"ok", "user", "role"}` |
| `GET /api/account` | no `orgs` |
| `GET /api/users` | everyone with a login; entries have `role` and `disabled`, no `managed`; `"roles"` added |
| `POST /api/users` | always creates an account (`400` if the address has one) |
| `PUT /api/users/{id}` | any admin may change `name`, `email`, `password`, `role`, `disabled` of anyone; the last-admin refusal is **`409`** (was `400`) |
| `DELETE /api/users/{id}` | deletes the login; **`409`** for the last admin |
| `GET /api/auth/sessions` | everyone's |
| `POST /api/invitations/accept` | only for creating an account; `409` when signed in |
| `GET /api/keys` | every key; entries gained `project` and `source` |
| `POST /api/keys` | takes `project` (slug or UUID; `site` still accepted) |
| `POST /api/admin/sites` | no `ingest_key` / `snippet` in the answer; `DELETE` no longer revokes keys |
| `GET /api/audit` | one log: sign-in failures and account events are in it (they had moved to the platform log) |
| `GET /api/health` | full answer for anyone with a role; no `org` |
| ingest with a key that names a project | an event that names another `site` is stored under the key's (was: rejected and counted in `rejected`) |
| every reading route | optional `?project=` / `?source=` |
| `GET /api/schema` | labels (`site` → Project, `source` → Traffic source), new field `origin` (Source) on five datasets, `site` on requests / logs / metrics / checks, `scope` |
| dashboards | optional `project`, `source` (stored as UUIDs), listed |
| alert rules | optional `project`, `source` |
| monitors | optional `project` |
| insights findings | `project`; `series_key` ends in `@<project slug>` |
| `/api/live` | `?project=` / `?source=` |

## New

`GET|POST /api/projects`, `GET|PUT|DELETE /api/projects/{id}`,
`POST /api/projects/{id}/restore`, `GET|POST /api/projects/{id}/sources`,
`GET|PUT|DELETE /api/sources/{id}`, `POST /api/sources/{id}/restore`,
`GET|POST /api/sources/{id}/keys`, `DELETE /api/sources/{id}/keys/{key}`,
`POST /api/sources/{id}/rotate-key`.
