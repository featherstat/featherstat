# Features in detail

## What it covers

- **Web and product analytics**: visitors, pageviews, sources, campaigns,
  countries, devices, entry pages, bounce rate, custom events with properties,
  funnels, retention cohorts, flows and a session explorer. A visitor is a hash
  of address, user agent and a salt that is thrown away every day.
- **Observability**: request rate, error rate and latency percentiles per route,
  calls to other services, logs with search and live tail, host metrics, uptime
  monitors.
- **Alerts**: rules on any query (error rate per service, p95 latency, disk per
  host, "no events for 10 minutes"), with a preview of when each would have fired.
  Slack, webhook or email when an alert starts and when it is over.
- **Live**: who is on the site right now, on a map, with events streaming in.

The design goal is that answers come back in under 10 ms.
[Performance](PERFORMANCE.md) says how often that is true.

## How data flows

```
browser ── t.js ──▶ POST /e ┐
backend / app ──▶ POST /api/ingest/{events,requests,logs,metrics} ┤     ┌─ raw tables (events, sessions, requests, logs, metrics, checks)
OpenTelemetry SDK / Collector ──▶ POST /v1/{logs,metrics,traces} ┤──▶ writer ─┤
featherstat agent (host metrics, log files) ┘     └─ rollups: 1m → 15m → 1h → 1d, histograms, first/last-seen
                                                          ▲
dashboard ──▶ POST /api/query ──▶ planner: bucket cache → rollup → raw rows
```

The browser script is one tag. Pageviews (with single-page navigation), engaged
time, scroll depth, outbound links, JavaScript errors and web vitals are
automatic, and `featherstat.track("save", {itemId})` records anything else. See
[the tracker](../tracker/README.md). For everything else there is
`POST /api/ingest/{events,requests,logs,metrics}` ([HTTP API](API.md#9-ingest)),
or `featherstat agent` on a host for CPU, memory, disk, network and log files.

## Dashboards

A 12-column grid of widgets that you drag and resize: time series, big numbers,
top lists, tables, pies, a world map, funnels, streams and uptime. There is a
visual query builder, template variables, a global time picker with drag to
zoom, live refresh down to one second, and a SQL editor for anything the builder
cannot say.

## OpenTelemetry

Services that already carry an OpenTelemetry SDK (or sit behind a Collector)
need no Featherstat code at all. Point the OTLP exporter here:

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=http://featherstat.internal:7700
OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf
OTEL_EXPORTER_OTLP_HEADERS="Authorization=Bearer $FEATHERSTAT_INGEST_TOKEN"   # the ingest key of a source
```

Log records land in `logs`, metric points in `metrics` (counters as
per-interval increases, histograms as count / sum / p50 / p95 / p99), server
spans in `requests` and client spans as vendor calls; exceptions recorded on
spans become error logs. The spans themselves are kept for 7 days (a setting) and
open on the **Traces** page: the newest or slowest requests, and each one as a
timeline of its steps with the log lines written along the way. OTLP over HTTP
only (protobuf or JSON, gzip); for gRPC put a Collector in between.
[OTEL.md](OTEL.md) has the Collector snippet, the mapping and its limits.

## Alerts

An alert rule is a query, a threshold and somewhere to send a message
([API.md](API.md) §11; the Alerts page builds them with the same visual query
builder as dashboards, and previews each rule against your own history before
you save it).

- **Rules** are evaluated in the server on their own interval: the same
  rollup-backed questions dashboards ask, so a rule costs about a millisecond
  per evaluation, and they are kept out of the latency statistics. With a
  group-by, every service / host / monitor is judged and notified separately.
  A rule can require the breach to last (`for`), warn at an earlier threshold,
  say what missing data means, be muted, and repeat its notification while
  firing.
- **State survives restarts.** Each rule/group moves `ok → pending → firing →
  ok`; states and a 90-day history of changes and deliveries are stored in the
  database, so a restart does not re-announce an alert that was already firing.
- **Channels**: Slack incoming webhook, generic webhook (JSON `POST`, optional
  auth header), email over SMTP. Deliveries are retried with backoff and
  failures are shown next to the channel and in the rule's history. Secrets
  are stored but never shown again in full.
- **Uptime monitors** have a "Notify when this monitor is down" switch: pick
  channels and how many checks must fail in a row. Behind it is an ordinary
  rule, so it has the same state, history and mute.
- **Who watches the watcher.** A monitoring tool on the same machine as what it
  monitors dies with it. Set `FEATHERSTAT_HEARTBEAT_URL` to a check-in URL at
  a service that runs elsewhere (a hosted cron/heartbeat monitor): Featherstat
  requests it every minute while its writer is alive and flushing, and stays
  silent when it is not.

## Insights

Because product analytics and observability sit in one database, some
questions can be asked here that neither kind of tool answers alone
([API.md](API.md) §14; the Insights page). No model is involved: the answers are
arithmetic on your own rows, and the sentences are templates.

- **What is unusual.** Once an hour the server compares the key series (visitors, pageviews, bounce rate, each of your events, requests, error rate
  and p95 latency per service, error logs, uptime monitors, host CPU and
  memory) with the same hour of the week over the previous weeks (median and
  median absolute deviation, so one odd week does not move the baseline), and
  keeps a feed: "signup events are 63% below a normal Tuesday 2 pm: 9 vs 21–27
  expected", with where the change is, a link into Explore, and a button that
  fills in an alert rule. Small series are judged by the day, data that stops
  arriving is its own finding, and a disk that keeps filling gets a forecast
  ("81% full and growing 1.2 points a day: about 16 days left"). It costs about
  seven rollup-backed questions an hour.
- **Explain a change.** Pick any number and two windows; every dimension of
  the dataset is grouped for both (from rollups, in parallel, typically
  10–50 ms) and the values that account for the change are ranked: a slice
  that fell like everything else explains nothing, a narrow slice that
  accounts for the whole drop comes first ("most of the drop comes from
  pageviews on mobile from Google: 4,210 → 1,150"). Averages and rates are
  split into parts that add up exactly; for percentiles, which cannot be, it
  says so and shows the biggest movers.
- **Impact.** "Do visits that hit a JavaScript error sign up less?", "do
  mobile visitors bounce more?", "do visits bounce more while the API is
  slow?" Two groups, their rates with 95% intervals, the difference, and the
  same comparison with device, country, source, channel and browser held
  constant in turn. It says "not enough data" when that is the case, and that
  a correlation is not proof, every time. Requests carry no visitor id, so a
  backend condition is compared by time: visits that started in minutes over
  the line against the others, within the same hours of the week; log lines
  can be linked to people when they carry a user or session id.

[`tools/insightstest.py`](../tools/insightstest.py) checks Explain and Impact against hand-written SQL on
the raw rows and, on a throwaway server, plants known signals for all three
to find.

## Projects, sources and people

One server is one team. A **project** is one product (a web shop, a mobile app …); a
**source** is one part of it that sends data (the website, the Android app, a
backend service, a database) with a type and its own ingest key. Every row
records its project and its source, so anything can be filtered and split by
either, across events, sessions, requests, logs and metrics. Another
team runs a server of its own. [PROJECTS.md](PROJECTS.md) is the
full description and the HTTP reference; [`tools/projecttest.py`](../tools/projecttest.py) and
[`tools/authtest.py`](../tools/authtest.py) test it.

- **Roles.** `admin` (people and invitations, projects, sources and ingest
  keys, API keys, retention, privacy, backups, the audit log), `editor`
  (creates and changes dashboards, alerts, channels and monitors, and runs
  SQL), `viewer` (reads). Everyone who is signed in sees every project.
  Viewers cannot use the SQL page unless `FEATHERSTAT_SQL_ROLE=viewer`. The
  server always keeps one admin who can sign in: the last one cannot be
  removed, demoted or disabled.
- **The key decides.** A source's ingest key is public and write-only, and it
  decides which project and source the data is stored under: the browser
  beacon (`data-key` in the snippet), `/api/ingest/*` and the OpenTelemetry
  endpoints alike. A sender cannot file data under another project or source:
  what it names is replaced by the key's. Listing a source never shows a key;
  a key is shown once, when it is made or rotated. `read` and `admin` keys
  are for scripts. `FEATHERSTAT_INGEST_TOKEN` is a built-in ingest key without
  a project (the rows say which).
- **Scope.** Every reading route takes `?project=` and `?source=`; a dashboard
  is pinned to a project or follows the one the viewer has chosen; alert rules
  and monitors can belong to a project; the insights feed judges each
  project's series against its own history. In filters the fields are
  `project:` (the same as `site:`) and `origin:`; `source:` is still where a
  visit came from, now labelled "Traffic source".
- **Removing** a project or a source stops it accepting data and deletes
  nothing: data is deleted with the privacy and retention tools.
- **Moving a project.** `featherstat project export <project> --out <dir>`
  writes everything that belongs to one project (its rows as Parquet, its
  sources with their ingest key hashes, pinned dashboards, alert rules,
  monitors) and `featherstat project import <dir>` takes it into another
  Featherstat (`--as <slug>` when the name is taken there). Projects and
  sources are identified by UUIDs, so they stay themselves after a move.
- **First start.** Until an admin exists the server shows no data and accepts
  no events. Open it from the same machine and the setup page works directly;
  from anywhere else it asks for the setup token printed in the log
  (`FEATHERSTAT_SETUP_TOKEN` to choose it). Setup creates the admin, the first
  project and its first source, with the key and the snippet. Or from a
  shell: `featherstat --db <file> user add --email you@example.com --role admin`.
- **Demo mode.** `featherstat serve --demo` is open to the machine it runs on,
  without sign-in or ingest key, for the local demo and [`tools/simulate.mjs`](../tools/simulate.mjs).
  It only listens on loopback and says so in the log.
- **Invitations.** Admins invite by link (single use, expiring, with a role);
  the link is also emailed when SMTP is configured.
- **Sessions** are in the database: a restart signs nobody out. They end
  after 14 days without use, on sign-out, on "sign out everywhere", when an
  admin ends them, and when the password changes. The cookie is `HttpOnly`,
  `SameSite=Lax`, and `Secure` behind an HTTPS proxy that sends
  `X-Forwarded-Proto`. State-changing requests need a header a foreign page
  cannot send (CSRF). Passwords are hashed with Argon2id; repeated wrong
  passwords lock sign-in for that account and address with growing waits.
- **SQL stays inside.** The database is opened with external access disabled
  and its configuration locked: no `ATTACH`, no file or HTTP readers, no
  `COPY` to files, no extensions, for the SQL page too. The account tables,
  the audit log and channel secrets cannot be read with SQL.
- **One audit log**: sign-ins and their failures, changes to people, projects,
  sources, keys, dashboards, alerts, channels and monitors, backups, erasures,
  the text of every SQL statement, and everything the command line did. Kept
  for a year by default.
- **Locked out?** Stop the server, `featherstat --db <file> user passwd
  --email you@example.com` (or `user add`, `user list`), start it again.
- **Upgrading.** Automatic on the first start, and nothing is deleted
  ([PROJECTS.md](PROJECTS.md), "Migration"). Existing `site` values become projects
  and what rows say about their sender (`platform`, `service`) becomes their
  source; the rollups are rebuilt once (the server answers from raw rows
  meanwhile). A server that ran on the short-lived build with several teams on one server
  gets its accounts back from the `<db>.platform/` directory, which is left in
  place. A server without accounts asks for setup; start it with `--demo` to
  keep it open on this machine.

## Help inside the product

The dashboard has a **Help** page (`/help`) with the full tutorial: installing
the tracker, sending data from a backend, building dashboards, the filter
language, privacy, and running in production. Its snippets carry your server's
own address.
