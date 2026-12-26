# Install and run

New to Featherstat? The [install tutorial](tutorials/01-install.md) goes step by
step. This page is the reference.

## Install

Featherstat is one server process and one database file. Three ways to run it:

**Docker.** The image holds the server (dashboard and tracker inside the
binary) and the DuckDB library; data lives in the `/data` volume.

```sh
docker compose up -d --build          # docker-compose.yml: volume, healthcheck, the main settings
docker compose logs featherstat       # the first start prints how to create the first admin
# or, without Compose:
docker build -t featherstat .
docker run -d -p 127.0.0.1:7700:7700 -v featherstat-data:/data -e FEATHERSTAT_SETUP_TOKEN=choose-one featherstat
```

**A release archive.** [`tools/package.sh`](../tools/package.sh) builds
`dist/featherstat-<version>-<target>.tar.gz` for the machine it runs on: the
binary with the dashboard embedded, `lib/libduckdb.so` (`.dylib` on macOS) next
to it, and `deploy/`. Unpack it anywhere and run `./featherstat/featherstat
serve`. The binary finds the DuckDB library in its own directory or in `lib/`
beside it, so keep the two together. Prebuilt libraries exist for Linux (glibc)
on x86-64 and arm64, and for macOS. [`deploy/featherstat.service`](../deploy/featherstat.service) is a systemd
unit for this layout.

**From source.** Needs a Rust toolchain (1.88+) and, for the dashboard, Node 22.

```sh
cargo build --release                 # downloads a prebuilt libduckdb on first build
(cd web && npm install && npm run build)

./target/release/featherstat serve    # http://localhost:7700, data in data/featherstat.duckdb
```

Built this way the server reads the dashboard from `web/dist`
(`FEATHERSTAT_WEB_DIR`). With `cargo build --release --features embed-ui`
(after the web build) the dashboard is inside the binary and used whenever that
directory does not exist; `featherstat --version` says which kind of build it is.

**The first admin.** Until the first admin exists, a server shows no data and
accepts no events. Open it from the same machine and the setup page works
directly. From any other machine, and with Docker, the page also asks for the
setup token (`FEATHERSTAT_SETUP_TOKEN`, or the random one printed in the log at
start). You can also create the admin from the command line before the first start:
`featherstat --db <file> user add --email you@example.com --role admin`.

**In production** put a reverse proxy with HTTPS in front and keep the server
on loopback or a private network: [`deploy/Caddyfile`](../deploy/Caddyfile) is a complete example that
passes the visitor's address correctly (see `FEATHERSTAT_TRUSTED_PROXIES`
in [SETTINGS.md](SETTINGS.md)), [`deploy/featherstat.env.example`](../deploy/featherstat.env.example) the settings that go with it.

## See it with data

Before wiring anything up:

```sh
./target/release/featherstat serve --demo     # open to this machine, no sign-in, no ingest key
node tools/simulate.mjs --backfill 6h         # an example SaaS product's traffic, then live at ~15 events/s
# or, for scale: 30 days at a million events a day (a few minutes, a few GB)
./target/release/featherstat --db data/demo.duckdb seed --days 30 --events-per-day 1000000
```

Both generate the same made-up product: a small SaaS web app with marketing
pages, a blog and docs, sign-up, an app (projects, reports, team, billing),
three services (`web`, `api`, `worker`) calling a payment provider, an email
provider, object storage and a database, and visitors from all over the world,
under the site name `demo`. Both also add a dashboard called "Demo: example
SaaS", built on that product's event names. The other built-in dashboards use
only what any site sends (the tracker's standard events, requests, logs and
metrics, including those arriving through OpenTelemetry), so they fill up for
your own data the same way.

## Durability and backups

**What is acknowledged survives a crash.** Every ingest request (`/e`,
`/api/ingest/*`, and the rows the uptime prober and the server's
own metrics produce) is appended to a journal next to the database
(`<db>.journal/`) and fsynced before it is answered `202`; requests that
arrive together share one fsync. The writer thread applies the rows to DuckDB
twice a second and records the journal position in the same transaction, so
after `kill -9` or a power cut the next start replays exactly the records the
database does not have yet (none lost, none twice) and restores the open
sessions and unique-visitor state, so a visitor in the middle of a visit stays
in one session. Applied segments are deleted after the next checkpoint. If the
journal cannot be written (disk full), ingest answers `503` instead of
dropping rows; the browser tracker and well-behaved senders retry.
[`tools/crashtest.py`](../tools/crashtest.py) kills a server mid-ingest over and over and checks all of
this.

**A dead disk costs minutes.** `POST /api/admin/backup`, or
`FEATHERSTAT_BACKUP_EVERY=6h`, writes a consistent copy of the database to
`FEATHERSTAT_BACKUP_DIR` without stopping anything: the writer pauses between
two flushes, checkpoints, and copies the file (a copy-on-write clone on APFS
and reflink filesystems, so milliseconds; about half a second per 250 MB
otherwise) while ingest keeps being journaled and queries keep running. The
copy is opened read-only as a check before it gets its final name
(`featherstat-<UTC time>.duckdb`). `/api/health` reports the last backup's
time, size and error to a signed-in caller (without a sign-in it says only
whether the server is up). Point the directory at another disk or machine: a
backup on the disk that dies is not a backup.

To restore, stop the server and run

```sh
./target/release/featherstat --db data/featherstat.duckdb restore --from /backups/featherstat-20270101T060000Z.duckdb --force
```

(or simply copy the backup file to the database path with no `.wal` file and
no `.journal/` directory beside it). The previous database, if there is one,
is kept as `*.before-restore-<time>`. Everything ingested after the backup was
taken is gone: the schedule is the most you can lose.

## Behind a reverse proxy

Behind a reverse proxy ([`deploy/Caddyfile`](../deploy/Caddyfile) is a worked example), set `FEATHERSTAT_TRUSTED_PROXIES` to the proxy's
address if it is not on a private network. Forwarded-for headers from anyone
else are ignored, so visitors cannot be forged; from `X-Forwarded-For` the
right-most address that is not itself a trusted proxy is used. Have the proxy
overwrite (not pass through) the header it sets.

## Protecting ingest, and privacy

The tracker endpoint is open to the internet by design, so it is limited and
filtered ([API.md](API.md) §9, §13): a rate limit per address and per site, a
per-site **allowlist of page domains** (so somebody else's page cannot report
into your numbers), an optional daily quota, "known sites only", filters for
crawlers, link previewers, headless browsers and referrer spam, sanity limits
on every field, and a circuit breaker on rows per second. Whatever is dropped
is counted by site and reason (`GET /api/admin/ingest-stats`). Retried requests
are stored once: send an `Idempotency-Key` header (or an `id` per row) to
`/api/ingest/*`; the memory of keys is journaled, so it holds across a crash.

Before a row is written anywhere, a scrubber replaces email addresses, JWTs,
bearer tokens and API keys, card numbers and secret-looking values and URL
parameters with fixed markers (`[email]`, `[card]` …), drops attributes with
names like `password` or `authorization`, and applies your own regular
expressions. `POST /api/admin/privacy/export` and `/erase` answer data subject
requests for a `user_id`; an erasure also rebuilds the rollups of the affected
days and clears the journal, and says what remains (older backups). Raw-row
retention is per dataset.

[PRIVACY.md](PRIVACY.md) is the operator's document: exactly what is collected,
what is derived and discarded (the IP address, the user agent), how the visitor
id and its daily salt work, the scrubbing defaults, retention, and a checklist
of what remains your responsibility. It states what the software does; it is
not legal advice.
