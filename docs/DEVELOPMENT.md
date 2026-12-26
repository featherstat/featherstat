# Development

## Layout

```
src/
  main.rs        CLI: serve, seed, rebuild, restore, bench, agent, user, project, source
  projects.rs    projects and their sources, what an ingest key decides, the project / source scope of reading routes, /api/projects*, /api/sources*
  transfer.rs    project export / import        legacy.rs    databases of earlier versions
  auth.rs        who is asking and what they may do: accounts, the route table, sessions, API keys, the gate
  accounts.rs    sign-in, setup, members, invitations, keys and audit endpoints; `featherstat user …`        audit.rs    the audit log
  schema.rs      datasets, fields and rollup definitions: everything else is driven from here
  ingest.rs      payloads → rows, sessions, first-seen flags, the writer thread, crash recovery
  journal.rs     the ingest write-ahead log (group commit, replay)
  backup.rs      online backup, restore        trust.rs    trusted proxies
  webui.rs       the dashboard's files: from --web-dir, or embedded (--features embed-ui)
  rollup.rs      delta tables, the 1m → 15m → 1h → 1d job, rebuild
  query/         plan.rs (series → SQL), cache.rs, formula.rs, perf.rs, mod.rs (the /api/query executor)
  analysis.rs    funnels, retention, flows, sessions
  insights.rs    explain a change; insights/impact.rs (two groups compared), feed.rs (what is unusual), stats.rs (intervals, baselines, forecast)
  filter.rs      the filter language
  enrich.rs      user agent, referrer and timezone → dimensions; the visitor id; bot and referrer-spam lists
  protect.rs     rate limits, site allowlists, circuit breaker, ingest counters; sites and settings (storage + admin API)
  scrub.rs       scrubbing at ingest: the detectors, deny-listed keys, operator rules
  privacy.rs     export / erase for a user, retention endpoints, `featherstat compact`
  live.rs        per-second counters, active visitors, tail (WebSocket)
  monitors.rs    uptime probes        sqlguard.rs what SQL may do
  outbound.rs    addresses never called
  alerts.rs      alert rules, the state machine, the evaluation loop
  notify.rs      channels (webhook, Slack, email), delivery, heartbeat
  meta.rs        dashboards           defaults.rs built-in dashboards
  seed.rs        synthetic history of the example product (+ demo_dashboard.json)    bench.rs    the benchmark and self-metrics
  agent.rs       host agent           otlp.rs     OTLP/HTTP receiver (logs, metrics, traces → rows)
web/             the dashboard (React + Vite + TypeScript, uPlot)
tracker/         the browser script (2.5 KB gzipped)
tools/           simulate.mjs, bench.sh, verify.py, crashtest.py, authtest.py, projecttest.py, package.sh, dev.sh, q.sh, sql.sh
deploy/          featherstat.service (systemd), featherstat.env.example, Caddyfile (HTTPS reverse proxy)
Dockerfile, docker-compose.yml, .github/workflows/ci.yml, CHANGELOG.md
docs/            the documentation, listed in docs/README.md; docs/tutorials/ step by step; docs/performance.json the measured numbers
site/            the generator that builds the website from README.md and docs/ (`npm ci && npm run build`, then `npm run serve`)
```

## Tests and tools

```sh
cargo test                 # unit tests
tools/authtest.py          # every route × every role and key scope, on a server of its own
tools/projecttest.py --port 7771 --dir <scratch>   # projects, sources and keys, scoped answers against raw SQL, migrations, export / import
tools/insightstest.py --url http://127.0.0.1:7700   # Insights against hand-written SQL on raw rows (--plant: also plant known signals, on a throwaway server)
(cd tracker && npm test)   # the tracker against a fake DOM
node tracker/test/browser.test.mjs   # the tracker in headless Chrome against a real server
tools/dev.sh               # build and (re)start a dev server on data/dev.duckdb
tools/verify.py            # fast paths vs raw rows
tools/crashtest.py         # kill -9 mid-ingest, restart, check nothing acknowledged is lost or doubled
tools/bench.sh             # latency benchmark on data/bench.duckdb
```
