# Changelog

Notable changes to Featherstat. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, a minor version may
change behaviour or the HTTP API: such changes are called out under
**Changed**).

## [Unreleased]

The first public release is being prepared. Until then everything is listed
here.

### Security

- **SQL page.** What a statement may do is now decided by DuckDB's own parser and
  lists of what is allowed. Before, the check read the text, and an editor could
  get around it with comments and quotes: to read password hashes and channel
  secrets, and to change or delete data.
- Uptime checks and webhooks never call link-local or cloud metadata addresses,
  also not through a redirect or a name. A failed test notification shows the
  status and no longer the text of the answer.
- CSV exports mark text that a spreadsheet would run as a formula.

### Fixed

- A clustered server that starts itself over waits for the system to release its own
  database file. On a very busy machine it could stop with "Could not set lock" and
  needed the service manager to start it again.

### Added

- **Traces.** Spans sent over OpenTelemetry are now stored, and the new Traces page
  lists the newest or slowest requests and opens each as a timeline of its steps,
  with the log lines written along the way. Log lines that belong to a trace have an
  "Open trace" button. Kept for 7 days by default (`retention.spans`);
  `ingest.trace_sample_pct` stores a share of them. `GET /api/traces`,
  `GET /api/traces/{id}`, dataset `spans`. See `docs/OTEL.md`.
- **Three servers that take over from each other.** Every server has a full
  copy; when the leading one stops, another one leads after about five seconds
  (one second when it is stopped on purpose) and nothing that was accepted is
  lost. `FEATHERSTAT_CLUSTER_ADDR`, `_PEERS`, `_SECRET`; Settings → Servers;
  metrics `featherstat.cluster.ready` and `.behind`; `cluster` in
  `/api/health`; `tools/clustertest.py`. See `docs/CLUSTER.md`.
- **Projects and sources.** One server is one team; a **project** is one
  product, a **source** one part of it that sends data (website, mobile app,
  backend service, database, other). Every row records its project (`site`)
  and its source (`origin`) across events, sessions, requests, logs and
  metrics (uptime checks: the project), with rollups for both. Projects and
  sources have UUIDs; `/api/projects*`, `/api/sources*`. See
  `docs/PROJECTS.md`.
- **A source's ingest key decides project and source** of everything sent
  with it (`/e?k=`, `/api/ingest/*`, OTLP); the tracker's `data-key` attribute
  sends it. Keys are shown once (creation, rotation); listing a source returns
  a snippet template and the key's first characters.
- **Scope on every reading route**: `?project=` and `?source=`; `project:` in
  filters (the same as `site:`), `origin:` for the source; `$project` /
  `$source` in SQL. Dashboards can be pinned to a project, alert rules and
  monitors can belong to one, the insights feed watches its standing series
  per project.
- **Moving a project**: `featherstat project export` / `project import`
  (Parquet + JSON, checksummed; ingest key hashes travel so senders keep
  working; `--as` when the slug is taken; rollups of the imported days are
  rebuilt).
- **Invitations** by link (single use, expiring, role attached), emailed when
  SMTP is configured.
- **`--demo`** (`FEATHERSTAT_DEMO`): an explicit open, loopback-only mode for
  the local demo.
- **CLI**: `featherstat project add|list|rename|remove|restore|export|import`,
  `featherstat source add|list|remove|rotate-key`, `user disable|enable`.
- `tools/projecttest.py`: setup gating, roles over every route, what keys
  decide, scoped answers against hand-written SQL, SQL escape attempts, the
  last admin, invitations, both migrations, export / import.
  `tools/verify.py` also asks its questions scoped to a project and a source.

- **One binary.** Built with `--features embed-ui`, the server carries the
  dashboard as well as the tracker; a `web/dist` directory, when present, is
  still used instead (`src/webui.rs`). `featherstat --version` says which kind
  of build it is, and for which target.
- **Docker.** A `Dockerfile` that builds the dashboard and the server and
  ships them with the DuckDB library in a `debian:bookworm-slim` image
  (non-root user, `/data` volume, healthcheck), and a `docker-compose.yml`
  example.
- **Deployment examples** in `deploy/`: a hardened systemd unit with an
  environment file, and a Caddyfile for HTTPS that passes the visitor's
  address the way `FEATHERSTAT_TRUSTED_PROXIES` expects.
- `tools/package.sh` builds a release archive (binary + DuckDB library +
  deployment examples) for the machine it runs on.
- **Continuous integration** (`.github/workflows/ci.yml`): server build and
  tests on Linux, the tracker in headless Chrome, rollups checked against raw
  rows on a seeded database, dashboard typecheck and build, tracker build and
  tests, and the Docker image with a smoke test.
- **A real-browser test of the tracker** (`tracker/test/browser.test.mjs`,
  `npm run test:browser`): headless Chrome over the DevTools protocol against
  a real server, covering pageviews, SPA navigation, custom events, clicks,
  engagement, identify, exclusion, opt-out, the retry path, the back/forward
  cache, and the absence of any cookie or stored state.
- A **"Demo: example SaaS" dashboard**, installed only together with the demo
  data (`featherstat seed`, `tools/simulate.mjs`).
- **Settings pages for ingest protection and privacy** (admins only; the
  endpoints of `docs/API.md` §13 had no screens until now), under a new
  "Data and privacy" group in Settings:
  - **Sites**: register sites with their allowed domains, daily quota,
    per-site opt-out handling and rate limit; accepted and dropped beacons
    per site with the reasons (counted since the server started); the tracker
    snippet for each site; and the server-wide switches and limits (only
    registered sites, Global Privacy Control / Do Not Track, bot filters, rate
    limits, circuit breaker), each with its default and "Reset to default".
  - **Data protection**: the scrubbing checks with a switch each, the list
    of dropped keys, extra address parameters, your own regular-expression
    rules (checked by the server when added), and a "Try it" box that shows
    what a sample would be stored as with the settings on screen.
  - **Retention**: days to keep individual rows per kind of data, what
    stays afterwards, "Run now" with its result, and the note about
    `featherstat compact`.
  - **Privacy requests**: check, export (JSON or NDJSON file) or erase what
    is stored for one user id, with a confirmation that says what is and is
    not removed, the erasure log, and the log attribute keys that carry a
    user id.
- Help has a "Protect your data" section; the audit log names the new
  actions (sites, server settings, exports, erasures, retention runs).
- Built-in "Events and engagement" dashboard: outbound links, downloads,
  JavaScript errors and web vitals from the tracker's own events.

- **The demo data is a neutral example product**: a small
  SaaS web app (marketing pages, blog and docs, sign-up, an app with
  projects, reports, team and billing), three services (`web`, `api`,
  `worker`), a payment provider, an email provider, object storage and a
  database as outbound calls, and visitors worldwide. `featherstat seed`
  writes site `demo`; `tools/simulate.mjs` defaults to `--site demo`.
- **Built-in dashboards work for any site.** They use only the tracker's
  standard events, the standard `requests` / `logs` / `metrics` fields (also
  as filled by OpenTelemetry) and the metric names of `featherstat agent`.
  "Product usage" became "Events and engagement"; "Infrastructure" lost its
  JVM and connection-pool charts and gained disk and 5-minute load. Built-in
  dashboards that were never edited are replaced on upgrade; edited ones are
  left alone.
- **The dashboard and `docs/API.md` no longer assume one product.** The funnel
  examples use only the tracker's standard events (page view, engage,
  outbound link, download), two templates with a path or event name to edit,
  and templates built from the event names this server has received;
  placeholders and documentation examples use `site:demo` and `example.com`.
- Help → "Privacy and how visitors are counted" now matches
  `docs/PRIVACY.md`: what goes into a visitor id, where the salt is kept,
  which parts of a page address are stored, location from CDN headers, and
  the opt-out signals.
- The dashboard's dev server reads `FEATHERSTAT_SERVER` for its proxy target
  (default unchanged: `http://localhost:7700`).
- The benchmark's question mix (`featherstat bench`) and `tools/verify.py`
  ask about the new demo vocabulary. Benchmark figures measured before this
  change were taken on the old data.

### Changed

- **No open mode.** Until an admin exists the server shows no data and accepts
  no events; "open on this machine while there are no accounts" is gone (use
  `--demo`). Setup creates the admin, the first project and its first source.
- **Ingest always needs a key** (outside demo mode). "Open until the first
  ingest key exists" is gone. An event that names another project than its
  key's is stored under the key's (it was rejected).
- **The last admin** cannot be removed, demoted or disabled (`409`), by any
  path.
- **Schema**: `origin` on events, sessions, requests, logs and metrics; `site`
  on requests, logs, metrics and checks. The acquisition field `source` keeps
  its key and is labelled "Traffic source"; `site` is labelled "Project". On
  the first start of this version the columns are added, old rows get their
  source from `platform` / `service`, existing `site` values become projects,
  and **the rollups are rebuilt once**.
- **SQL isolation.** The database is opened with DuckDB's
  `enable_external_access = false` and `lock_configuration = true`; `/api/sql`
  no longer runs `EXPLAIN ANALYZE` of a write. Backups verify their copy on a
  separate read-only connection instead of `ATTACH`.
- API: `/api/me`, `/api/setup`, `/api/login` have new shapes; a role change no
  longer signs the user out (`docs/PROJECTS.md`, "What changed since
  the multi-team build").
- Insights: every finding that opens in a scan gets its explanation (the
  strongest twelve at once, the rest when first opened); it was the strongest
  three, so a finding could open without one.

### Removed

- **The multi-team layer** of the previous development build: several
  teams on one server with a database each, the platform database
  (`<db>.platform/`), super admins, the platform console API
  (`/api/platform/*`), support sessions, per-team limits,
  `/api/orgs`, `/api/session/org`, `/api/org`, the `X-Featherstat-Org` header,
  `featherstat org` / `super`, `--org`, `--data-dir`. A server that ran on that
  build gets its accounts imported back into its database on the first start;
  the directory is left in place (`docs/PROJECTS.md`, "Migration"). Databases
  of other teams are not imported.

### Notes

