# Settings

Settings are flags or environment variables (`featherstat serve --help`).

| setting | what it does |
| --- | --- |
| `FEATHERSTAT_DB` | the database file (default `data/featherstat.duckdb`): everything is in it (data, accounts, projects, the audit log), so one backup covers all |
| `FEATHERSTAT_DEMO` (`serve --demo`) | demo mode: open to this machine without sign-in or ingest key, loopback only |
| `FEATHERSTAT_INVITE_DAYS` | how long an invitation link works (default 7) |
| `FEATHERSTAT_PORT`, `FEATHERSTAT_BIND` | default `7700` on `127.0.0.1` |
| `FEATHERSTAT_WEB_DIR` | directory with the built dashboard (default `web/dist`); when it does not exist, a binary built with `--features embed-ui` serves its own copy |
| `FEATHERSTAT_SETUP_TOKEN` | the one-time token asked for when the first admin account is created from another machine (unset = a random one, printed in the log while there are no accounts). See [Projects, sources and people](FEATURES.md#projects-sources-and-people) |
| `FEATHERSTAT_INGEST_TOKEN` | a built-in ingest key: bearer token for `/api/ingest/*` and the OTLP endpoints `/v1/*`. More keys, per server or per site, are made in Settings → API keys or come with a source on the Projects page. The browser beacon `/e` uses the source key in the script tag |
| `FEATHERSTAT_SQL_ROLE`, `FEATHERSTAT_SESSION_DAYS`, `FEATHERSTAT_AUDIT_DAYS` | lowest role that may run SQL (`editor`); days without activity before sign-out (14); days audit entries are kept (365) |
| `FEATHERSTAT_PASSWORD`, `FEATHERSTAT_PASSWORD_ROLE` | deprecated: one shared password for everyone, signing in with that role (default `admin`). Still works; create accounts and unset it |
| `FEATHERSTAT_TZ_OFFSET_MIN` | home timezone as minutes east of UTC; days start, and visitor ids rotate, at its midnight (default: the machine's) |
| `FEATHERSTAT_THREADS`, `FEATHERSTAT_MEMORY_MB` | DuckDB limits (default 4 threads, 3 GB). The server's own memory (open sessions, unique-visitor state) comes on top: see [CAPACITY.md](CAPACITY.md) |
| `FEATHERSTAT_FLUSH_MS` | how often buffered rows are written to the database (default 500; 50–10000). Under load a flush takes as long as it takes and the next one starts at once |
| `FEATHERSTAT_QUERY_PARALLEL` | how many widgets, of all the dashboards being loaded, are answered at the same time (default three quarters of the cores, between 4 and 16; `0` = no limit) |
| `FEATHERSTAT_SMTP_URL`, `FEATHERSTAT_SMTP_FROM` | mail server and sender for email alerts, e.g. `smtps://user:pass@smtp.example.com:465` and `Featherstat <alerts@example.com>` (unset = no email; Slack and webhooks need nothing) |
| `FEATHERSTAT_HEARTBEAT_URL` | a URL requested once a minute while the server is healthy, for a dead-man switch that runs somewhere else |
| `FEATHERSTAT_PUBLIC_URL` | where people open the dashboard (e.g. `https://stats.example.com`), for links in alert notifications |
| `FEATHERSTAT_ACK` | `durable` (default): ingest is answered once the rows are fsynced to the journal, a few ms. `fast`: answered at once; a crash can lose the last few milliseconds |
| `FEATHERSTAT_BACKUP_DIR` | where backups go (default `backups/` next to the database). Put it on another disk |
| `FEATHERSTAT_BACKUP_EVERY`, `FEATHERSTAT_BACKUP_KEEP` | take a backup this often (`30m`, `6h`, `1d`; unset = only on `POST /api/admin/backup`) and keep this many (default 7, `0` = all) |
| `FEATHERSTAT_TRUSTED_PROXIES` | comma-separated addresses / CIDR blocks whose `X-Forwarded-For`, `X-Real-IP`, `CF-Connecting-IP`, `Fly-Client-IP` and `CF-IP*` headers are believed (default: loopback and private ranges; `none` = nobody) |
| `FEATHERSTAT_BEACON_RATE_IP`, `FEATHERSTAT_BEACON_RATE_SITE` | beacons per second the tracker endpoint `/e` accepts from one address / for one site, as `rate` or `rate:burst` (default `50:200` and `2000:6000`; `0` = no limit). Over it: `429` with `Retry-After` |
| `FEATHERSTAT_MAX_ROWS_PER_S` | circuit breaker: rows per second over all ingest endpoints (default 50000; `0` = off). Over it, ingest answers `503` for a few seconds and `/api/health` says so |
| `FEATHERSTAT_INGEST_RATE_IP` | requests per second one address may send to `/api/ingest/*`, as `rate` or `rate:burst` (default `0` = no limit) |
| `FEATHERSTAT_KNOWN_SITES_ONLY` | `true`: drop beacons for sites that are not registered under Settings / `/api/admin/sites` (default `false`) |
| `FEATHERSTAT_SCRUB` | what is removed from logs, attributes, properties, paths and routes before they are stored: `off`, a list (`email,jwt,token,secret,card,ip`), or adjustments (`+ip`, `-card`). Default: everything but `ip` |
| `FEATHERSTAT_HONOR_GPC`, `FEATHERSTAT_HONOR_DNT` | do not record browsers that send `Sec-GPC: 1` (default `true`) / `DNT: 1` (default `false`) |
| `FEATHERSTAT_RAW_RETENTION_DAYS`, `FEATHERSTAT_RETENTION` | delete raw rows after this many days, for all datasets and / or per dataset (`logs=14,requests=30,events=400`). Rollups are kept. Default: keep everything |
| `FEATHERSTAT_CLUSTER_*` | three servers that take over from each other: [CLUSTER.md](CLUSTER.md) |
