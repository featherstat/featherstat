# Featherstat HTTP API

The contract between the Rust server (`src/`) and everything that talks to it:
the dashboard (`web/`), the tracker (`tracker/`), agents and emitters.

- Base URL in development: `http://localhost:7700`
- All bodies are JSON. All timestamps are **milliseconds since the Unix epoch, UTC**.
- Errors: non-2xx with `{"error": "human readable message"}`. Refusals by the access check also carry `"code"`: `unauthenticated` (401), `bad_key` (401), `forbidden` (403), `csrf` (403), `locked` (429).
- Who may call what: §12. In short: a browser session cookie or `Authorization: Bearer <API key>`; state-changing requests from a browser session also need the header `X-Featherstat-CSRF: 1`.
- Every query response carries `ms` (server time spent, float): the UI shows it.

> **Projects and sources.** One server is one team; a *project* is one product and a *source* one part of it that sends data. Every row carries its project (`site`) and its source (`origin`), and every reading route below takes `?project=<UUID or slug>` and `?source=<UUID or slug>` to answer for one project / one source (default: all). Setup, sign-in (`/api/me`), members, invitations, projects, sources and their ingest keys, the scope parameters, pinned dashboards, moving a project and the audit log are described in [`PROJECTS.md`](PROJECTS.md), which is the reference wherever it and this page differ.

## 1. Datasets

Everything is stored in five raw datasets plus one derived one. `GET /api/schema`
returns this list at runtime (the UI must read it from there, not hard-code it).

| dataset | one row is | fields (dimension unless noted) |
| --- | --- | --- |
| `events` | something a visitor did | `site` (the project; `project` in filters), `origin` (the source that sent it), `name` (`pageview`, `engage`, or any custom name), `visitor_id`\*, `session_id`\*, `user_id`, `platform` (web/ios/android/server), `hostname`, `path`, `referrer_host`, `source` (the traffic source: Google, Direct, …), `channel` (direct, organic, social, referral, paid, email), `utm_source`, `utm_medium`, `utm_campaign`, `country` (ISO-2), `region`, `city`, `device` (desktop/mobile/tablet/bot), `browser`, `os`, `lang`, measures `value`, `duration_ms`, `scroll`, and free-form `props.<key>` |
| `sessions` | one visit (derived from events) | `site`, `origin`, `visitor_id`\*, `user_id`, `entry_path`, `exit_path`, `source`, `channel`, `referrer_host`, `utm_source`, `utm_medium`, `utm_campaign`, `country`, `region`, `city`, `device`, `browser`, `os`, `platform`, measures `duration_ms`, `pageviews`, `events`, `bounce` (0/1) |
| `requests` | one HTTP request or vendor call handled by a service | `site`, `origin`, `service`, `host`, `kind` (http/vendor), `method`, `route`, `status` (number), `status_class` (2xx…5xx), measures `duration_ms`, `bytes` |
| `logs` | one log line | `site`, `origin`, `service`, `host`, `level` (debug/info/warn/error), `message` (text), `attrs.<key>` |
| `metrics` | one sample of a numeric series | `site`, `origin`, `name` (e.g. `system.cpu.user`), `host`, `service`, `tags.<key>`, measure `value` |
| `checks` | one uptime probe | `site` (the monitor's project), `monitor`, `url`, `ok` (0/1), `status`, measure `latency_ms`, `error` |

\* id fields: only useful with the `uniq` aggregation.

### `GET /api/schema`

```json
{
  "datasets": [
    {
      "name": "events",
      "label": "Events",
      "description": "…",
      "default_uniq": "visitor_id",
      "text_field": "name",
      "json_field": "props",
      "fields": [
        {"name": "country", "type": "string", "role": "dimension", "label": "Country"},
        {"name": "value", "type": "number", "role": "measure", "label": "Value"},
        {"name": "visitor_id", "type": "id", "role": "id", "label": "Visitor"}
      ]
    }
  ],
  "aggs": ["count", "uniq", "sum", "avg", "min", "max", "p50", "p75", "p90", "p95", "p99", "rate"]
}
```

`type` is `string | number | id | text`. `role` is `dimension | measure | id`.
`json_field` (may be null) names the prefix for free-form keys: `props.plan`, `attrs.trace_id`, `tags.region`.

### `GET /api/values?dataset=events&field=country&q=in&from=…&to=…&limit=20`

Autocomplete for filter values, most frequent first. `q`, `from`, `to`, `limit` optional.

```json
{"values": [{"value": "IN", "count": 81234}, {"value": "ID", "count": 310}], "ms": 1.2}
```

`GET /api/values?dataset=events&field=props` (the json prefix itself) returns the known keys under it.

## 2. The filter language

One string, Datadog-style. Empty string = no filter.

```
name:pageview country:IN                 space = AND
country:(IN OR AE)                        alternatives
-device:bot      NOT device:bot           negation
path:/blog/*     path:*checkout*          wildcards
status:>=500  duration_ms:>250            comparisons (> >= < <=) on numbers
city:"New York"                           quoted values
props.plan:pro                            free-form keys
name:signup OR name:login                 OR and ( ) grouping; AND binds tighter
timeout                                   bare word: substring match on the dataset's text field
user_id:*      -user_id:*                 field is set / is not set
```

Free-form keys (`props.<key>`, `attrs.<key>`, `tags.<key>`) work anywhere a field does,
including `group_by`. Grouping by one only looks at rows that have the key. On `events`, a
question that involves a single property: `name:search` grouped by `props.area`,
`props.plan:pro` over time: is answered from a rollup like any built-in dimension;
properties combined with other dimensions, negated, or compared as numbers read raw rows.

## 3. `POST /api/query`: the one endpoint every widget uses

A batch: each entry of `queries` is answered independently and in parallel.

```json
{
  "from": 1766534400000,
  "to": 1766620800000,
  "interval": "auto",
  "tz_offset_min": 330,
  "queries": [
    {
      "id": "w1",
      "shape": "timeseries",
      "series": [
        {"key": "a", "dataset": "events", "agg": "uniq", "field": "visitor_id", "filter": "name:pageview", "label": "Visitors"},
        {"key": "b", "dataset": "events", "agg": "count", "filter": "name:pageview"}
      ],
      "formulas": [{"expr": "b / a", "label": "Views per visitor"}],
      "filter": "site:demo",
      "group_by": ["country"],
      "limit": 10,
      "order": "desc",
      "compare": "previous"
    }
  ]
}
```

Top level:

| field | |
| --- | --- |
| `from`, `to` | required, ms. `to` is exclusive. A live dashboard sends `to = Date.now()` on each refresh. |
| `interval` | `"auto"` (default; the server picks a bucket size giving ≈60–300 points) or a number of ms. Only timeseries use it. |
| `tz_offset_min` | minutes east of UTC, used to align day/hour buckets. Default 0. |
| `queries` | 1–64 queries. |
| `debug` | `true` adds `meta.statements`: every SQL statement the answer needed, with its time and source. |
| `raw_only` | `true` answers from raw rows only, skipping rollups and caches (what `tools/verify.py` compares against). |

Each query may override `from`, `to`, `interval` for itself (a widget with its own time range).

Query:

| field | |
| --- | --- |
| `id` | echoed back. |
| `shape` | `timeseries` \| `scalar` \| `table`. (A top list is a `table` with `group_by` and `limit`.) |
| `series` | 1–8 series. `key` is a short letter used in formulas. `agg` from `/api/schema`. `field` is required for sum/avg/min/max/pXX, optional for `uniq` (defaults to the dataset's `default_uniq`), ignored for `count` and `rate`. `filter` and `label` optional. |
| `formulas` | optional. Arithmetic over series keys: `+ - * /`, parentheses, numbers. Division by zero gives `null`. When present, **only the formulas are returned** unless a series sets `"show": true`. |
| `filter` | optional, ANDed onto every series' own filter (template variables go here). |
| `group_by` | 0–3 field names, shared by all series. |
| `limit` | max groups (default 10 for timeseries, 50 for table; max 1000). Groups are ranked by the first output column/series. |
| `order` | `desc` (default) \| `asc`. |
| `compare` | `"previous"` to also get the same query over the immediately preceding window of equal length. |

Response:

```json
{
  "ms": 2.41,
  "results": [
    {
      "id": "w1",
      "shape": "timeseries",
      "interval": 300000,
      "times": [1766534400000, 1766534700000],
      "series": [
        {"key": "f0", "label": "Views per visitor", "group": {"country": "IN"}, "values": [2.1, 2.4], "total": 2.25},
        {"key": "f0", "label": "Views per visitor", "group": {"country": "AE"}, "values": [1.0, null], "total": 1.0}
      ],
      "compare": {"times": [1766448000000, 1766448300000], "series": [ … same order as above … ]},
      "meta": {"ms": 1.9, "source": "cache+tail", "rows": 1440}
    }
  ]
}
```

- `timeseries`: `times` are bucket starts, aligned to `tz_offset_min`; every series has one value per time (`null` = no data; count, uniq, sum and rate are filled with `0`). `total` is the aggregate over the whole window (for legends; it can be `null`). `group` is `{}` when there is no `group_by`. Output keys are the series keys, or `f0`, `f1`… for formulas. With `"interval": "auto"` the bucket is 1 s (ranges up to 5 min), 5 s (15 min), 20 s (1 h), 1 min (6 h), 15 min (3 d), 1 h (14 d), else 1 day.
- `scalar`: `{"id","shape":"scalar","values":[{"key":"a","label":"Visitors","value":1234,"prev":1100}],"meta":{…}}`: `prev` only with `compare`.
- `table`: `{"id","shape":"table","columns":[{"name":"country","kind":"group"},{"name":"a","label":"Visitors","kind":"value"}],"rows":[["IN",1234],["AE",88]],"compare_rows":[…],"meta":{…}}`: rows sorted by the first value column. `compare_rows` only with `compare`, same row order, value columns only.
- `scalar` and `table` answers are rounded out to whole buckets, the way a chart rounds its range out. The start of the range is floored: to the minute (ranges of 30 min and up), to 15 minutes (2 h and up) or to the hour (3 days and up). The end is taken up to the end of its bucket: the second (ranges under 30 min), the minute (30 min and up) or the quarter-hour (2 h and up). An end that this puts at now or later means "up to now": everything stored so far counts. So the same `from`/`to` gives the same answer whether `to` is this instant or a few seconds old (a paused dashboard, a link with absolute times) (it is never cut back to an earlier bucket) and a `to` in the past includes at most the rest of its minute or quarter-hour. With `compare: "previous"` the previous window ends exactly where the aligned current one starts.
- Late rows: a row is counted by every answer whatever its `ts`. Rows that arrive for a bucket that has already been folded into the rollups (older than about a minute) show in rollup answers after the next rollup pass (within about a minute); `count`, `sum`, `avg`, `min`, `max` and percentiles are then exact. Unique visitors of a day that was already over when the events arrived (imports, backlogs, a beacon retried across midnight) are recounted from the raw rows about half a minute after the last such event (at the latest ten minutes after the first when they keep coming); until then they are approximate (a late visitor the day had already seen may count twice, and ranges that start or end inside that day miss the late visitors). `/api/health` → `writer.late_day_recounts` counts these recounts.
- `pXX` is nearest-rank. From rollups it is read off 5%-wide log-scale histogram bins (so within ±2.5% of the true value).
- `uniq` of the visitor id is exact. Visitor ids change every day (at the server's home-timezone midnight), so over several days it is the sum of daily visitors: the same definition Plausible and Fathom use.
- `uniq` of `user_id` (signed-in users) is exact too, and means something else over several days: user ids are stable, so it is the number of distinct users in the whole range: someone active on five of seven days counts once, not five times. It is answered from a per-user rollup (`meta.source` `rollup:user/…`), not from raw events. In a time series each bucket counts the users active in that bucket and `total` is the distinct users of the window, so the buckets do not add up to the total. The same holds for `uniq` of any other text field that a rollup keeps as a dimension (`path`, `route`, `country` …): distinct values across the range. Grouped by another field, or filtered on one the per-user rollup does not have (anything but `site` and `user_id`), it is still exact but read from raw events (`meta.source` `raw`).
- A query that fails does not fail the batch: its result is `{"id","error":"…"}`.
- `meta.source` says how it was answered: `cache`, `cache+tail` (cached buckets plus a fresh scan of the newest ones), `rollup:<name>/<coarsest level>` (optionally `+raw` when the ragged edges of the range were read from raw rows), `rollup:<name>/uniq`, or `raw`. `meta.ms` is that query alone; `meta.rows` is how many rows the database returned.

## 4. Rows, SQL

### `POST /api/rows`: raw rows for the event / log / request explorers

```json
{"dataset": "logs", "from": 0, "to": 0, "filter": "level:error", "limit": 100, "before": null, "columns": null}
```

Newest first. `before` is the `next` cursor of the previous page. `columns` null = all.

```json
{"columns": ["ts", "service", "level", "message", "attrs"], "rows": [[1766534400123, "backend", "error", "boom", {"k": "v"}]], "next": "1766534400123:88", "ms": 0.9}
```

JSON columns (`props`, `attrs`, `tags`) come back as objects. `ts` is always first.

### `POST /api/sql`: read-only DuckDB SQL

```json
{"sql": "select country, count(*) n from events where ts >= $from and ts < $to group by 1 order by 2 desc", "from": 0, "to": 0, "limit": 5000}
```

`$from` / `$to` are replaced by the given ms values (optional). One statement; only `SELECT`/`WITH`/`DESCRIBE`/`SHOW`/`EXPLAIN`/`SUMMARIZE`.
In SQL, `ts` is a BIGINT of epoch ms (`epoch_ms(ts)` turns it into a TIMESTAMP).

```json
{"columns": [{"name": "country", "type": "VARCHAR"}, {"name": "n", "type": "BIGINT"}], "rows": [["IN", 123]], "truncated": false, "ms": 3.2}
```

## 5. Product analyses

### `POST /api/funnel`

```json
{
  "from": 0, "to": 0,
  "steps": [
    {"label": "Searched", "filter": "name:search"},
    {"label": "Viewed a report", "filter": "name:report_viewed"},
    {"label": "Exported", "filter": "name:export"}
  ],
  "window_ms": 86400000,
  "actor": "visitor",
  "filter": "site:demo",
  "group_by": null
}
```

`actor`: `visitor` \| `user` \| `session`. Steps must happen in order within `window_ms` of the first.
`group_by`: optional single events field; then `groups` is returned as well (top 8 by entrants).

```json
{
  "steps": [
    {"label": "Searched", "count": 1000, "conv_first": 1.0, "conv_prev": 1.0, "median_ms": null},
    {"label": "Viewed a report", "count": 420, "conv_first": 0.42, "conv_prev": 0.42, "median_ms": 38000}
  ],
  "groups": [{"group": "mobile", "counts": [600, 200, 30]}],
  "ms": 7.1
}
```

### `POST /api/retention`

```json
{"from": 0, "to": 0, "start_filter": "name:pageview", "return_filter": "", "unit": "day", "periods": 8, "actor": "user", "filter": ""}
```

`unit`: `day` \| `week`. `actor`: `user` (stable; needs `identify`) \| `visitor` (cookieless ids rotate daily, so only same-day is meaningful). Optional `tz_offset_min` says where days start (default: the server's home timezone).

```json
{"unit": "day", "cohorts": [{"start": 1766534400000, "size": 120, "values": [120, 40, 31, null]}], "ms": 8.0}
```

`values[i]` = actors of the cohort seen again in period `i` (`values[0]` = size); `null` = period not reached yet.

### `POST /api/flow`: what people do next (or did before)

```json
{"from": 0, "to": 0, "anchor": "/", "direction": "after", "depth": 4, "filter": "", "limit": 6, "by": "path"}
```

`by`: `path` (pageviews) or `name` (event names). `direction`: `after` \| `before`. `anchor` null = session entry.

```json
{"nodes": [{"id": "0:/", "step": 0, "label": "/", "count": 900}], "links": [{"source": "0:/", "target": "1:/search", "count": 400}], "ms": 9.0}
```

Each step also has a `(exit)` node (`"label": "(exit)"`) and may have `(other)`.

### `GET /api/sessions?from=&to=&filter=&limit=50&before=`

Newest first; `filter` is over the `sessions` dataset.

```json
{"sessions": [{"session_id": "1234", "visitor_id": "99", "user_id": null, "site": "demo", "start": 0, "end": 0, "duration_ms": 0, "pageviews": 3, "events": 7, "bounce": 0, "entry_path": "/", "exit_path": "/x", "source": "Google", "channel": "organic", "referrer_host": "google.com", "country": "IN", "region": "Kerala", "city": "Kochi", "device": "mobile", "browser": "Chrome", "os": "Android", "platform": "web"}], "next": null, "ms": 1.0}
```

Ids are strings (they are 64-bit). `GET /api/sessions/{session_id}/events` → `{"events":[{"ts","name","path","value","duration_ms","props"}], "ms"}` oldest first.

### `GET /api/traces?from=&to=&filter=&sort=newest&limit=50&before=`

Requests into a service: the start of each trace, and every place where it entered another service. `filter` is over the `spans` dataset; `sort` is `newest` or `slowest` (one page, no `next`); `limit` at most 500.

```json
{"traces": [{"ts": 0, "us": 120, "trace_id": "4bf9…", "span_id": "00f0…", "parent_id": "", "service": "web", "host": "web-1", "name": "POST /checkout", "kind": "server", "entry": "root", "status": "error", "message": "payment failed", "duration_ms": 840.0, "site": "shop"}], "next": null, "ms": 1.0}
```

`GET /api/traces/{trace_id}?at=<ms>` → `{"trace_id", "spans": [the same fields plus "origin" and "attrs"], "logs": [{"ts", "service", "level", "message", "span_id"}], "truncated", "ms"}`, oldest first, at most 5000 spans and 500 log lines. `at` is any moment within the trace: it makes the search shorter and can be left out. `404` when nothing of the trace is stored.

## 6. Dashboards

A dashboard is a JSON document the server stores as-is (it sets `id`, `updated_at`,
and defaults for a missing `title` and `widgets`). Shape used by the UI:

```json
{
  "id": "web-overview",
  "title": "Web overview",
  "description": "",
  "tags": ["web"],
  "time": {"range": "24h"},
  "refresh_ms": 10000,
  "variables": [{"name": "site", "dataset": "events", "field": "site", "value": "*"}],
  "widgets": [
    {
      "id": "w1",
      "type": "timeseries",
      "title": "Visitors",
      "layout": {"x": 0, "y": 0, "w": 6, "h": 3},
      "query": { … a Query from §3 … },
      "display": {"style": "line", "unit": "", "stacked": false}
    }
  ],
  "updated_at": 0
}
```

Widget `type`s: `timeseries`, `value`, `toplist`, `table`, `pie`, `geomap`, `funnel`, `note`, `stream`, `uptime`.
`funnel` widgets carry the §5 funnel body (minus from/to) in `query`; `note` has `display.text`; `stream` has `query: {"dataset","filter"}`.
In filters, `$name` is replaced client-side by the variable's value before the request is sent.
The grid is 12 columns wide.

| | |
| --- | --- |
| `GET /api/dashboards` | `{"dashboards":[{"id","title","description","tags","updated_at","widget_count"}]}` |
| `GET /api/dashboards/{id}` | the document |
| `POST /api/dashboards` | body = document (id optional → generated). Returns the stored document. |
| `PUT /api/dashboards/{id}` | replace. Returns the stored document. |
| `DELETE /api/dashboards/{id}` | `{"ok":true}` |

Built-in dashboards (`web-overview`, `product`, `services`, `infrastructure`, `featherstat`) are created on first start and are ordinary, editable documents.

## 7. Uptime monitors

| | |
| --- | --- |
| `GET /api/monitors` | `{"monitors":[Monitor]}` |
| `POST /api/monitors` | `{"name","url","interval_s":30,"timeout_ms":5000,"expect_status":200,"enabled":true,"notify":null}` → Monitor |
| `PUT /api/monitors/{id}` · `DELETE /api/monitors/{id}` | |

Monitor (status included):

```json
{"id": "m1", "name": "API", "url": "https://…/health", "interval_s": 30, "timeout_ms": 5000, "expect_status": 200, "enabled": true,
 "status": "up", "last_checked": 0, "last_latency_ms": 41.0, "last_error": null,
 "uptime_24h": 0.9993, "uptime_7d": 0.9999, "uptime_30d": 1.0, "avg_latency_24h": 38.2,
 "bars": [1, 1, 0.5, null]}
```

`status`: `up` \| `down` \| `unknown`. `bars`: 48 values for the last 24h in 30-min slots, each the fraction of successful probes (`null` = no data).
Out-of-range settings are clamped rather than rejected: `interval_s` 5–3600, `timeout_ms` 200–60000, `expect_status` 100–599. A missing name or a URL that is not http(s) is a 400.
Probe results are also the `checks` dataset, so they can be charted like anything else.

`notify` makes a monitor tell someone when it is down: `{"channels": ["c1a2b3c4"], "after_failures": 2, "renotify_min": 0}` (channel ids from §11; `after_failures` 1–20, default 2; `renotify_min` 0 = notify once), or `null` for nobody. A monitor with `notify` owns an ordinary alert rule with the id `monitor-<monitor id>`: it shows on the Alerts page, has state and history like any rule, and can be muted there; it is rewritten whenever the monitor is saved and removed with it. The rule fires when the last `after_failures` checks all failed and resolves on the first check that passes.

## 8. Live: `GET /api/live` (WebSocket)

Client → server (JSON text frames):

```json
{"op": "sub", "ch": "stats", "site": null}
{"op": "sub", "ch": "tail", "dataset": "events", "filter": "name:pageview"}
{"op": "unsub", "ch": "tail", "dataset": "events"}
{"op": "unsub", "ch": "stats"}
```

One socket holds at most one tail per dataset (a new `sub` replaces the filter).

Server → client:

```json
{"ch": "stats", "t": 0, "eps": 12.4, "rps": 3.1, "lps": 0.4,
 "visitors": 31, "sessions": 35,
 "per_sec": [3, 4, 0, 9],
 "pages": [{"path": "/", "visitors": 12}],
 "countries": [{"country": "IN", "visitors": 20}],
 "sources": [{"source": "Google", "visitors": 9}],
 "devices": [{"device": "mobile", "visitors": 18}],
 "points": [{"lat": 9.9, "lng": 76.3, "city": "Kochi", "country": "IN", "n": 4}]}
```

Sent once a second. `visitors`/`sessions` = active in the last 5 minutes; `eps`/`rps`/`lps` = events / requests / log lines per second (10 s average); `per_sec` = events in each of the last 60 seconds (oldest first).

```json
{"ch": "tail", "dataset": "events", "items": [{"ts": 0, "name": "pageview", "path": "/", "country": "IN", "city": "Kochi", "device": "mobile", "browser": "Chrome", "source": "Google", "visitor_id": "99", "session_id": "12", "props": {}}]}
```

Sent at most 4×/s, only rows matching the filter; at most 50 rows per frame (the rest are dropped, it is a tail, not a log). Items have the same fields as `/api/rows` objects for that dataset, keyed by name.

## 9. Ingest

**A key is always needed** (except in demo mode, `serve --demo`): it decides the project and the source the rows are stored under: a `site` / `project` / `origin` the sender names is replaced by the key's. `/api/ingest/*` and `/v1/*` take `Authorization: Bearer <ingest or admin key>`; the beacon `/e` takes the source's public key as `?k=<key>` (the tracker sends it when the script tag has `data-key`). Without a valid key: `401`. Before setup is done: `503`. A key whose source or project was removed: `403`. A sender without a source key (`FEATHERSTAT_INGEST_TOKEN`, a key without a source, demo mode) names its project in the row (`site`; requests, logs and metrics also `project`) and its source is the row's `platform` / `service`. See [`PROJECTS.md`](PROJECTS.md#the-key-decides).

All ingest endpoints answer `202 {"accepted": n}`: by default only after the rows are fsynced to the ingest journal, so a `202` survives a crash (`FEATHERSTAT_ACK=fast` answers before the fsync). They answer `503 {"error"}` when the rows could not be made durable (the journal's disk is full or failing, or the writer is far behind): nothing was acknowledged, send the request again later. A request that is sent again after a `503`, a timeout or a crash is stored **once** when it carries an `Idempotency-Key` header or its rows carry an `id` (see *Retries* below; the beacon has `i`, OTLP is de-duplicated by its body). They answer `429` with `Retry-After` when a rate limit or a site's daily quota is hit, and `503` with `Retry-After` while the circuit breaker is open (see *Limits* below). Without a key, `/api/ingest/*` and `/v1/*` answer `401 {"error": "bad ingest token: …"}`.

### `POST /e`: the browser tracker beacon (`text/plain` or JSON body, CORS open)

```json
{"s": "demo", "n": "pageview", "u": "https://example.com/pricing?utm_source=x", "r": "https://google.com/", "t": "Asia/Kolkata", "l": "en-IN", "w": 390, "v": 12.5, "d": 5300, "sc": 80, "uid": "u-ab12", "p": {"plan": "pro"}}
```

`s` site, `n` name, `u` url, `r` referrer, `t` IANA timezone, `l` language, `w` viewport width, `v` value, `d` duration_ms, `sc` scroll %, `uid` hashed account id, `p` props. Only `n` and `u` are required.

Two more fields make retries safe; the tracker sends them. `a` is the beacon's age in milliseconds when it is sent (present on retries): the event is stored at `now − a`, so an event that waited out a short outage keeps its time. Ages are believed up to one hour (larger values count as one hour, negative ones as zero). `i` is a random id for the beacon (up to 40 characters): a beacon whose `i` was already stored for the same visitor in the last hour (for as long as the tracker keeps retrying) is acknowledged but not stored again. The ids are journaled and committed with the events, so this holds across a restart and a crash. (A retry that crosses midnight in the home timezone gets a new visitor id and is not recognised.)

The visitor's address is the TCP peer's, unless the peer is in `FEATHERSTAT_TRUSTED_PROXIES` (default: loopback and private ranges): then `CF-Connecting-IP`, `Fly-Client-IP`, `X-Real-IP`, or the right-most `X-Forwarded-For` hop that is not itself trusted, in that order, and the `CF-IPCountry` / `CF-Region` / `CF-IPCity` / `CF-IPLatitude` / `CF-IPLongitude` location headers. The server derives the visitor from IP + User-Agent + a salt that rotates daily; nothing is stored in the browser.

`GET /t.js` serves the tracker script.

**What `/e` checks, in this order**: each beacon that is not stored is counted by reason (`GET /api/admin/ingest-stats`, §13):

| check | answer when it fails | reason |
| --- | --- | --- |
| per-address rate limit (default 50/s, burst 200; IPv6 per /64) | `429` + `Retry-After` | `rate_limited_ip` |
| body at most 16 kB, valid JSON object with `n` and `u` | `202 {"accepted":0,"dropped":…}` | `too_large`, `malformed` |
| event name: 1–120 bytes, no control characters, none of `< > " \` or a backtick; `s` at most 64 bytes | `202`, dropped | `bad_name`, `malformed` |
| page URL at most 2048 bytes, a plausible host | `202`, dropped | `bad_url` |
| the site is registered, when *known sites only* is on (§13) | `202`, dropped | `unknown_site` |
| the site's allowlist of page domains (§13): the host of `u` **and** the `Origin` header (else `Referer`) must match | `202`, dropped | `origin_not_allowed` |
| `Sec-GPC: 1` (honoured by default) / `DNT: 1` (not by default); per site or global | `202`, dropped | `opt_out` |
| user agent of a crawler, link previewer, uptime probe, HTTP library or headless browser (a short local list), or longer than 512 bytes | `202`, dropped | `bot` |
| a header by which automated clients announce themselves: `From`, `CF-Worker`, `X-Datadog-Origin`, `X-Newrelic-Synthetics`, `X-Appengine-Cron`, `X-Pingdom-Check`, `X-Vercel-Cron`, `Sec-Purpose` / `Purpose` / `X-Purpose` / `X-Moz` with `prefetch`, `prerender` or `preview`, `Sec-CH-UA` naming `Headless…` | `202`, dropped | `datacenter` |
| referrer host on the built-in spam list or in `ingest.blocked_referrers` | `202`, dropped | `referrer_spam` |
| per-site rate limit (default 2000/s, burst 6000; a site can have its own) | `429` + `Retry-After` | `rate_limited_site` |
| the site's daily quota, if it has one | `429` + `Retry-After` (seconds to midnight) | `quota` |
| circuit breaker | `503` + `Retry-After` | `circuit_breaker` |

A dropped beacon is still answered `202` (the page has nothing to do about it) with `dropped` naming the reason, which helps when setting a site up. The tracker retries only `5xx` and network errors, not `429`. Numbers are bounded: `d` 0…86 400 000, `sc` 0…100 (others are ignored); `NaN` / infinite values are ignored; `l` is kept only if it looks like a language tag; `p` keeps at most 64 keys of at most 128 bytes, strings are cut to 2048 bytes, nested values over 4 kB are dropped. Of the page URL only the host, the path and `utm_source` / `utm_medium` / `utm_campaign` / `ref` are kept: the rest of the query string and the fragment are never stored. Every stored value then goes through the scrubber (§13, `docs/PRIVACY.md`).

A forged beacon (anyone can `curl` one with any `Origin`) passes the allowlist; the allowlist stops *other people's pages* from reporting into your site, and the limits bound what a script can add.

### Retries: `Idempotency-Key` and row `id`

- **`Idempotency-Key: <1–200 visible ASCII characters>`** on `POST /api/ingest/{kind}`: the first request with a key is stored; a later one with the same key (same endpoint, same credential) stores nothing and answers `202 {"accepted": <what the first stored>, "rejected": 0, "duplicate": true}`. Use one key per batch and resend the same batch with it until you get a `2xx`.
- **`"id"` on a row** (string up to 200 bytes, or a number) of any `/api/ingest/{kind}` body: a row whose id was already stored for that dataset is skipped and counted in `"duplicates"`; the rest of the batch is stored. Useful when the same record can arrive in different batches (a queue consumer). The `id` itself is not stored.
- Keys and ids are remembered for `ingest.idempotency_window_s` (default 24 hours; `0` turns both off). They are written to the journal in the same record as the rows and to the database in the same transaction, so a retry is recognised after a restart or a `kill -9` too, including the case where the first attempt got a `503` *after* its rows were buffered. At most 2 million keys are remembered; beyond that the ones closest to expiry are forgotten first.
- **OTLP** needs nothing: an export is remembered by a hash of its body for `ingest.otlp_dedupe_window_s` (default one hour), per dataset: a trace export whose `requests` rows were stored and whose error `logs` were refused is completed by the retry, not doubled.

### Limits

- **Rows**: an event's `name` must be valid (as above) and `site` at most 64 bytes, or the row is rejected. String fields are cut to their column's limit (`path` 512, `hostname` 253, `utm_*` / `region` / `city` / `source` 128, `route` 256, `message` 8192 …). `lat` / `lng` outside ±90 / ±180 and non-finite numbers are dropped. `props` / `attrs` / `tags` keep at most 64 keys of at most 128 bytes; strings are cut to 2048 / 8192 / 512 bytes; nested values over 4 kB are dropped. A `ts` more than five minutes in the future becomes now; rows older than `ingest.max_event_age_days` (default 730; `0` = any age) are rejected. Rejected rows are counted in `"rejected"`.
- **Rate**: `ingest.api_ip_rate` requests per second per client address on `/api/ingest/*` (default `0` = none: these endpoints are meant to be protected by ingest keys).
- **Quota**: events for a registered site with a `daily_quota` count against it here too; rows over it are rejected.
- **Circuit breaker**: when more than `ingest.max_rows_per_s` rows per second (default 50 000, averaged over `breaker_window_s` = 10 s) arrive over all ingest endpoints together, external ingest is refused for `breaker_cooldown_s` (5 s) with `503` and `Retry-After`; `GET /api/health` → `ingest_protect.breaker` shows `state` (`closed` / `open` / `disabled`), `trips`, `last_trip_at`, `refused_requests`, `refused_rows`. The server's own rows (uptime checks, self-metrics, the bridge) are not subject to it. It sits in front of the existing backlog guard (503 when two million rows wait for the writer).

### `POST /api/ingest/events`

`{"events":[…]}` or NDJSON. Each: `{"ts"?, "site"?, "name", "visitor"?, "user_id"?, "session"?, "platform"?, "hostname"?, "path"?, "referrer"?, "country"?, "region"?, "city"?, "lat"?, "lng"?, "device"?, "browser"?, "os"?, "lang"?, "utm_source"?, "utm_medium"?, "utm_campaign"?, "value"?, "duration_ms"?, "scroll"?, "props"?, "ip"?, "ua"?}`. `visitor` is any stable string for the actor (it is hashed, together with the day); if absent, `ip`+`ua` or `user_id` is used. `referrer` may be a full URL or a host; `source`/`channel` are derived from it and the `utm_*` fields unless given. `ts` may be seconds or milliseconds. Every ingest endpoint also accepts a bare JSON array or NDJSON, answers `{"accepted", "rejected"}` (plus `"duplicates"` when rows with an already-stored `id` were skipped), and skips rows it cannot use. `engage` events carry `duration_ms` as the time since the previous `engage` of the same pageview (sum them).

### `POST /api/ingest/requests`

`{"requests":[{"ts"?, "service", "host"?, "kind"?, "method", "route", "status", "duration_ms", "bytes"?}]}`

### `POST /api/ingest/logs`

`{"logs":[{"ts"?, "service", "host"?, "level", "message", "attrs"?}]}`

### `POST /api/ingest/metrics`

`{"metrics":[{"ts"?, "name", "host"?, "service"?, "tags"?, "value"}]}`

### OpenTelemetry: `POST /v1/logs`, `/v1/metrics`, `/v1/traces`

OTLP/HTTP on its standard paths, so an OpenTelemetry SDK or Collector can send here with no custom code (`OTEL_EXPORTER_OTLP_ENDPOINT=http://<this server>`). Bodies are `application/x-protobuf` or `application/json` (OTLP/JSON), optionally `Content-Encoding: gzip`, at most 32 MB; the key is the one above (§12). These endpoints follow the OTLP specification rather than the rules at the top of this file: they answer `200` with an `Export…ServiceResponse` in the request's encoding (`partial_success` when some items were rejected), and errors are a `Status` message: `400` undecodable, `401` bad token, `413`, `415`, and `503` (retryable) when rows cannot be taken right now. No gRPC.

Log records become `logs` rows, metric points `metrics` rows (cumulative counters and histograms as per-interval increases, histograms as `<name>.count/.sum/.p50/.p95/.p99`), SERVER/CONSUMER spans `requests` rows with `kind=http`, CLIENT/PRODUCER spans `kind=vendor`, and `exception` span events error `logs`. Every span is also stored in `spans` (`GET /api/traces`). Setup, the full mapping and what is dropped: `docs/OTEL.md`.

## 10. Misc

| | |
| --- | --- |
| `GET /api/health` | Without credentials: `{"ok":true,"version","rebuilding"}`: enough for a load balancer or a container health check, and nothing about what the server holds. Signed in (or with a key): `{"ok":true,"version","uptime_s","rows":{"events":0,…},"db_bytes":0,"ingested":0,"tz_offset_min":330,"watermarks":[…],"cache":{…},"bridge":null,"journal":{…},"backup":{…},"rebuilding":false}`: `journal` is `{"enabled","ack":"durable","lsn","durable_lsn","applied_lsn","bytes","backlog_rows","error"}`: `lsn` the last record accepted, `durable_lsn` the last one fsynced, `applied_lsn` the last one in the database, `error` non-null while the journal cannot be written (ingest answers 503); `backup` is `{"dir","every_s","keep","last_at","last_file","last_bytes","last_ms","last_method","last_error","last_error_at","next_at"}` (times in unix ms, null when there is none); `rebuilding` is true while rollups are being rebuilt (answers can be incomplete until it is false); `bridge` is `{"connected","forwarded","last_event_at","last_error"}` when the optional bridge is configured |
| `GET /api/health` → `cluster` | on one of several servers ([CLUSTER.md](CLUSTER.md)), signed in: `{"id","addr","state":"leader","leader","term","leading_for_s","expected":3,"last_index","applied_index","log_bytes","nodes":[{"id","addr","this","voter","leader","up","behind","seen_ms"}]}`; null on a single server. Whichever server is asked, the leader answers. While there is no leader every route answers `503 {"error":"no_leader"}` with `Retry-After`. A change of settings that a majority did not confirm answers `503 {"error":"not_confirmed"}`: it may or may not have been kept |
| `GET /api/perf` | `{"count","p50","p95","p99","under_10ms":0.981,"by_source":[{"source","count","p50","p95"}],"slow":[{"at","ms","source","summary"}],"hist":[{"le":1,"count":10},…]}`: latency of `/api/query` answers since start. `hist` buckets are not cumulative: each counts the answers above the previous `le` and up to its own; the last has `"le": null` (no upper bound). |
| `DELETE /api/perf` | forget the latency statistics |
| `POST /api/admin/clear-cache` | drop the query caches (and the latency statistics) |
| `POST /api/admin/rebuild` | rebuild every rollup from the raw rows, in the background |
| `POST /api/admin/backup` | write a consistent copy of the database to the backup directory now, without stopping ingest or queries; answers when it is done: `{"ok":true,"file","bytes","method":"clone"\|"copy","ms","copy_ms","pruned","journal_lsn"}` (`ms` is how long the writer was paused; `pruned` the old backups deleted to honour `FEATHERSTAT_BACKUP_KEEP`), or `500 {"ok":false,"error"}`. Restore with `featherstat --db <file> restore --from <backup> [--force]` while the server is stopped |
| `GET /api/me`, `POST /api/login`, … | sign-in and accounts: §12 |

## 11. Alerts and notifications

An alert rule is a query, a condition and a list of channels to tell. Rules are evaluated
in the server, each on its own interval, through the same executor as `/api/query` (the
evaluations are not counted in `/api/perf`). Every group of the query has its own state:

```
ok ──breach──▶ pending ──still breaching after for_s──▶ firing ──no breach──▶ ok   ("resolved")
                  └────────── no breach ──────────▶ ok
```

A notification is sent when a group starts firing and when it is resolved (and, with
`renotify_min`, again every so often while it fires). States and history are stored: a
restart does not repeat the notification of an alert that was already firing.

### Rules

```json
{
  "id": "a1b2c3d4",
  "name": "Error rate above 5%",
  "query": {
    "series": [
      {"key": "a", "dataset": "requests", "agg": "count"},
      {"key": "b", "dataset": "requests", "agg": "count", "filter": "status_class:5xx"}
    ],
    "formulas": [{"expr": "b / a * 100"}],
    "filter": "",
    "group_by": ["service"]
  },
  "condition": {"op": "above", "threshold": 5, "warning": 2},
  "window_s": 300,
  "interval_s": 60,
  "for_s": 120,
  "no_data": "ok",
  "severity": "critical",
  "channels": ["c9f8e7d6"],
  "enabled": true,
  "muted_until": null,
  "renotify_min": 0,
  "message": "{{group.service}} is failing {{value}}% of its requests.",
  "monitor_id": null,
  "created_at": 0, "updated_at": 0,
  "status": {"state": "firing", "level": "critical", "value": 7.2, "group": {"service": "api"}, "since": 0, "muted": false,
             "groups": 3, "firing": 1, "pending": 0, "last_eval": 0, "eval_ms": 1.4, "error": null}
}
```

| field | |
| --- | --- |
| `query` | The `series`, `formulas`, `filter` and `group_by` of a §3 query. One number is compared: the first formula if there is one, otherwise the first series. It is computed over the last `window_s` seconds as a `scalar` would be; with `group_by` (up to 3 fields, up to 500 groups) each group is evaluated and alerts on its own. Groups come from the first series, so put the series that always has rows first (`a` = all requests, `b` = errors). |
| `condition.op` | `above` \| `above_or_equal` \| `below` \| `below_or_equal` \| `equals` \| `not_equals`: the value compared with `threshold`. |
| `condition.warning` | optional second threshold on the safe side of `threshold` (lower for `above`, higher for `below`). Crossing it fires at the `warning` level; crossing `threshold` afterwards notifies again. |
| `window_s` | 10 – 604800, default 300. |
| `interval_s` | how often it is evaluated: 5 – 86400, default 60. A rule is never evaluated more often than this. |
| `for_s` | how long the breach must last, without a break, before the alert fires: default 0 (at once). Until then the state is `pending` and nobody is told. |
| `no_data` | what an empty answer means: `ok` (default; a firing alert resolves), `alert` (a breach, subject to `for_s`), `keep` (nothing changes). `count`, `sum`, `uniq` and `rate` answer 0, not "no data", when there are no rows. A group that was there before and is missing from the answer has no data. |
| `severity` | `critical` (default) \| `warning` \| `info`: a label carried in notifications. |
| `channels` | ids of notification channels. Empty = the alert is only shown in the dashboard. |
| `muted_until` | ms, or null. While muted the rule is evaluated and its state changes are recorded, but nothing is sent. Set with the mute endpoints. |
| `renotify_min` | repeat the "firing" notification every N minutes while firing; 0 (default) = once. |
| `message` | optional text for the "firing" notification. `{{value}}`, `{{threshold}}`, `{{condition}}`, `{{window}}`, `{{name}}`, `{{severity}}`, `{{group}}` and `{{group.<field>}}` are filled in. Empty = a sentence with the value and the threshold. |
| `monitor_id` | set on the rule behind an uptime monitor's `notify` (§7); change those through the monitor. |
| `status` | read-only. `state`: `ok` \| `pending` \| `firing` \| `no_data` \| `unknown` (not evaluated yet) \| `paused` (not enabled): the worst of its groups, with that group's `value`, `group`, `level` and `since`. `error` is why the last evaluation failed, if it did. |

Out-of-range numbers are clamped. A rule without a name, with a query that cannot be answered, or with a warning threshold on the wrong side is a 400.

| | |
| --- | --- |
| `GET /api/alerts` | `{"alerts":[Rule]}` |
| `POST /api/alerts` | Rule without `id` / `status` → Rule |
| `GET /api/alerts/{id}` | Rule plus `"groups": [State]` |
| `PUT /api/alerts/{id}` | any subset of the fields; the rest are kept. Changing `query`, or pausing the rule (`enabled: false`), clears its state without sending a "resolved" notification. → Rule |
| `DELETE /api/alerts/{id}` | `{"ok":true}` (history is kept) |
| `POST /api/alerts/{id}/mute` | `{"minutes": 60}`, `{"until": ms}`, or `{}` to mute until unmuted → Rule |
| `POST /api/alerts/{id}/unmute` | → Rule |
| `GET /api/alerts/state` | `{"states":[State]}`: every group of every enabled rule |
| `GET /api/alerts/summary` | `{"firing":2,"pending":0,"rules_firing":1,"rules":6,"muted":0,"heartbeat":{"configured":true,"url":"https://hc.example/…","healthy":true,"last_ok":0,"last_error":null}}`: answered from memory; the dashboard polls it for the badge on the Alerts item. `firing` / `pending` count groups, `rules_firing` rules; muted rules are left out. |
| `GET /api/alerts/history?rule=&kind=&limit=100&before=` | `{"history":[Entry],"next":"…"}` newest first; `kind` is `transition` or `notification`; `before` is the previous page's `next`. Kept for 90 days. |
| `POST /api/alerts/preview` | what a rule would have done over a past range (below) |

State:

```json
{"rule_id": "a1b2c3d4", "rule_name": "Error rate above 5%", "severity": "critical", "group_key": "api", "group": {"service": "api"},
 "state": "firing", "level": "critical", "value": 7.2, "since": 0, "started_at": 0, "notified": true, "muted": false, "monitor_id": null}
```

`state`: `ok` \| `pending` \| `firing` \| `no_data`. `level` (while pending or firing) is `warning` when only the warning threshold is crossed, otherwise the rule's severity. `started_at` is when the current breach began.

History entries:

```json
{"id": "…", "ts": 0, "kind": "transition", "rule_id": "a1b2c3d4", "rule_name": "…", "group": {"service": "api"}, "group_key": "api",
 "from": "pending", "to": "firing", "level": "critical", "value": 7.2, "threshold": 5}
{"id": "…", "ts": 0, "kind": "notification", "rule_id": "a1b2c3d4", "rule_name": "…", "group": {"service": "api"}, "group_key": "api",
 "event": "firing", "value": 7.2, "channel_id": "c9f8e7d6", "channel_name": "Ops", "channel_type": "slack", "ok": false, "error": "the server answered 500 Internal Server Error", "attempts": 4}
```

Transitions between `ok` and `no_data` are not recorded. A notification entry is written when its delivery has succeeded or been given up on; `event` is `firing` \| `resolved` \| `reminder` \| `test`.

### `POST /api/alerts/preview`

```json
{"rule": {"query": {…}, "condition": {"op": "above", "threshold": 5}, "window_s": 300, "interval_s": 60, "for_s": 120}, "from": 0, "to": 0}
```

The rule's question is asked as it would have been at up to ~240 moments across the range (each over the rule's own window) and the answers are run through the same state machine as the live rule. `rule` needs no name.

```json
{"from": 0, "to": 0, "step_ms": 120000, "times": [0, 120000],
 "series": [{"group_key": "api", "group": {"service": "api"}, "values": [1.2, 7.4], "fired": 1,
             "pending": [[0, 120000]], "warning": [], "firing": [[120000, 240000]]}],
 "groups": 3, "groups_fired": 1, "notifications": 1,
 "condition": {"op": "above", "threshold": 5, "warning": null}, "window_s": 300, "for_s": 120, "ms": 31.0}
```

`values[i]` is the value at `times[i]`. `pending` / `warning` / `firing` are the `[from, to)` spans the group would have spent pending, firing at the warning level, and firing past the threshold; `fired` is how often it would have started firing, `notifications` the total "firing" notices over all groups. At most 8 series are returned (those that fired first); `groups` says how many there were. `step_ms` is never smaller than the rule's `interval_s`; when it is larger (long ranges), a breach shorter than one step can be missed and `for_s` is judged on the sampled moments.

### Channels

```json
{"id": "c9f8e7d6", "name": "Ops", "type": "webhook", "enabled": true,
 "url": "https://example.com/…a1b2", "headers": {"Authorization": "…9f3c"},
 "created_at": 0, "updated_at": 0,
 "last_delivery": {"at": 0, "ok": true, "error": null, "event": "firing", "rule_name": "Error rate above 5%"}}
```

| `type` | fields | what is sent |
| --- | --- | --- |
| `webhook` | `url` (not a link-local or cloud metadata address), optional `headers` (sent with every request, e.g. a bearer token) | `POST url` with the JSON payload below |
| `slack` | `url` (a Slack incoming-webhook URL) | a formatted message: status, rule, value, condition, severity, start time |
| `email` | `to`: `["a@example.com"]` (or one comma-separated string) | a plain-text email through the server's SMTP settings (`FEATHERSTAT_SMTP_URL`, `FEATHERSTAT_SMTP_FROM`) |

Secrets are never returned in full: a `url` comes back as its origin plus the last 4 characters of the rest, header values as `…` plus their last 4 characters. Sending a masked value back unchanged in a `PUT` keeps the stored one.

| | |
| --- | --- |
| `GET /api/channels` | `{"channels":[Channel],"smtp_configured":true}` |
| `POST /api/channels` | `{"name","type","url"\|"to",…}` → Channel |
| `PUT /api/channels/{id}` | any subset (the type cannot change) → Channel |
| `DELETE /api/channels/{id}` | `{"ok":true}` |
| `POST /api/channels/{id}/test` | sends a test notification now, one attempt: `{"ok":false,"error":"could not connect","ms":0.4}` |

Delivery: a notification that fails is tried again after 2 s, 10 s and 30 s (four attempts), then recorded in the history with its error; `last_delivery` on the channel shows the most recent outcome. Anything but a 2xx answer is a failure. Retries are not carried across a restart.

Webhook payload:

```json
{
  "source": "featherstat", "version": 1,
  "event": "firing",
  "reminder": false, "escalated": false,
  "title": "Firing: Error rate above 5% (service: api)",
  "message": "api is failing 7.2% of its requests.",
  "rule": {"id": "a1b2c3d4", "name": "Error rate above 5%", "severity": "critical"},
  "level": "critical",
  "group": {"service": "api"}, "group_key": "api",
  "value": 7.2, "condition": "above", "threshold": 5, "window_s": 300,
  "started_at": 1766534400000, "at": 1766534520000,
  "url": "https://stats.example.com/alerts/a1b2c3d4"
}
```

`event`: `firing` \| `resolved` \| `test`. `reminder` marks a repeat of an earlier `firing`; `escalated` one sent because a warning-level alert crossed the threshold. `value` is null when the alert is about missing data. `started_at` is when the breach began (also on `resolved`). `url` is null unless `FEATHERSTAT_PUBLIC_URL` is set.

### Heartbeat (dead-man switch)

With `FEATHERSTAT_HEARTBEAT_URL` set, the server sends `GET <url>` once a minute for as long as it is healthy: the writer thread is running, something was written in the last 90 seconds (the server records its own metrics every 10 s, so there always is something), and the database answers a read. When it is not healthy the request is withheld, so a service on another machine that expects the ping (a hosted cron monitor, or anything that alerts on silence) notices both a dead server and a stuck one. `GET /api/alerts/summary` reports the last ping.

## 12. Accounts and access

> One server is one team: a person has one role, and everyone signed in sees every project. The model and every route about accounts, projects and sources are in [`PROJECTS.md`](PROJECTS.md).

Who is asking is decided in one place (`src/auth.rs`): the route table `POLICY` says who may call each route, and one middleware in front of every route enforces it. A route that is missing from the table is admin-only, and both a unit test and `tools/authtest.py` fail until it is listed.

### Credentials

| | |
| --- | --- |
| Session cookie | `fs_session`, set by `POST /api/login` / `POST /api/setup`. `HttpOnly; SameSite=Lax; Path=/`, and `Secure` when the request came over HTTPS (`X-Forwarded-Proto: https` from a trusted proxy (`FEATHERSTAT_TRUSTED_PROXIES`) or an `https://` `FEATHERSTAT_PUBLIC_URL`). The cookie holds a random 256-bit token; the server stores only its SHA-256. |
| API key | `Authorization: Bearer fs_<scope>_<64 hex>`. Stored as a SHA-256, shown once when created. A bearer token that is not a valid key is a `401` (`code: bad_key`), never a fallback to the cookie. |
| Nothing | Only in demo mode (`featherstat serve --demo`, loopback only): a request that comes straight from the machine itself (loopback peer, no `X-Forwarded-*` / `Forwarded` / `X-Real-IP` headers, `Host` is `localhost` / `127.0.0.1` / `[::1]`) is let in as admin. Without `--demo` there is no open mode: until an admin exists nothing is served, and after that everyone signs in. |

**CSRF.** A request that changes state (every `PUT`, `DELETE` and the `POST`s marked ✎ below) and is not authenticated by an API key must carry the header `X-Featherstat-CSRF` (any value) and is refused when the browser says it is cross-site (`Sec-Fetch-Site: cross-site`): `403`, `code: csrf`. A page on another origin cannot add the header without a CORS preflight, which `/api/*` never grants. The WebSocket (`/api/live`) is refused for cross-site pages too. Read-only `POST`s (`/api/query`, `/api/rows`, `/api/sql`, …) need no header.

### Roles and scopes

| role | may |
| --- | --- |
| `viewer` | read: dashboards, the query API, rows, funnels / retention / flows, sessions, alerts and channels (secrets masked), monitors, the live socket, `/api/perf` |
| `editor` | + create / change / delete dashboards, alerts, channels and monitors; mute alerts; send test notifications; run SQL |
| `admin` | + people and invitations, projects, sources and their ingest keys, API keys, everyone's sessions, the audit log, backups, rebuild, cache and latency-statistics resets, settings / privacy endpoints |

Raw SQL (`POST /api/sql`) needs the role in `FEATHERSTAT_SQL_ROLE` (default `editor`; `viewer` opens it to everyone signed in, `admin` closes it to editors). For every role DuckDB's own parser decides what a statement is before it runs. Refused with `403`: anything that writes, the tables that hold accounts, sessions, keys, the audit log, channel secrets or server settings, DuckDB's system catalogs (use `SHOW TABLES` and `DESCRIBE`), functions that read files or take a table name or a query as text, and table functions other than `range`, `generate_series`, `unnest`, `json_each`, `json_tree` and `repeat_row`.

| key scope | may |
| --- | --- |
| `ingest` | `POST /api/ingest/*`, `POST /v1/*`. Nothing else. Optional `site`: events only for that site. |
| `read` | what a `viewer` may |
| `admin` | what an `admin` may, and ingest |

Keys never reach the "my account" routes (those are for a person's own session). Browser sessions never count as ingest keys.

### Route → minimum access

The routes for setup status, invitations, projects and sources (`GET /api/setup`, `/api/invitations*`, `/api/projects*`, `/api/sources*`) are listed in [`PROJECTS.md`](PROJECTS.md): reading projects and sources needs `viewer`, changing them and seeing keys `admin`.

`public` = no credentials looked at. `anyone` = never refused; the caller is identified when possible. `person` = a signed-in account (not a key, not the shared password). ✎ = changes state (CSRF header for browser sessions; recorded in the audit log).

| route | access |
| --- | --- |
| `POST /e`, `OPTIONS /e`, `GET /t.js`, `OPTIONS /api/ingest/{kind}`, the dashboard's own files | public |
| `POST /api/ingest/{kind}`, `POST /v1/logs`, `/v1/metrics`, `/v1/traces` | ingest key (`ingest` or `admin` scope) once one exists; public until then |
| `GET /api/health`, `GET /api/me`, `POST /api/login` ✎, `POST /api/logout` ✎, `POST /api/setup` ✎ | anyone |
| `GET /api/schema`, `GET /api/values`, `POST /api/query`, `POST /api/rows`, `POST /api/funnel`, `POST /api/retention`, `POST /api/flow`, `GET /api/sessions`, `GET /api/sessions/{id}/events`, `GET /api/traces`, `GET /api/traces/{id}` | viewer |
| `GET /api/live` (WebSocket), `GET /api/perf` | viewer |
| `POST /api/sql` | `FEATHERSTAT_SQL_ROLE` (editor); the statement is recorded in the audit log |
| `GET /api/dashboards`, `GET /api/dashboards/{id}` | viewer |
| `POST /api/dashboards` ✎, `PUT` ✎ / `DELETE` ✎ `/api/dashboards/{id}` | editor |
| `GET /api/monitors` | viewer |
| `POST /api/monitors` ✎, `PUT` ✎ / `DELETE` ✎ `/api/monitors/{id}` | editor |
| `GET /api/alerts`, `/api/alerts/state`, `/api/alerts/summary`, `/api/alerts/history`, `GET /api/alerts/{id}`, `POST /api/alerts/preview` | viewer |
| `POST /api/alerts` ✎, `PUT` ✎ / `DELETE` ✎ `/api/alerts/{id}`, `POST /api/alerts/{id}/mute` ✎, `/unmute` ✎ | editor |
| `GET /api/channels` | viewer |
| `POST /api/channels` ✎, `PUT` ✎ / `DELETE` ✎ `/api/channels/{id}`, `POST /api/channels/{id}/test` ✎ | editor |
| `DELETE /api/perf` ✎, `POST /api/admin/rebuild` ✎, `POST /api/admin/backup` ✎, `POST /api/admin/clear-cache` ✎ | admin |
| `GET` / `POST` ✎ `/api/admin/sites`, `GET` / `PUT` ✎ / `DELETE` ✎ `/api/admin/sites/{id}`, `GET` / `PUT` ✎ `/api/admin/settings`, `GET /api/admin/ingest-stats`, `POST /api/admin/scrub/test` | admin |
| `POST /api/admin/privacy/export` ✎, `POST /api/admin/privacy/erase` ✎, `GET /api/admin/privacy/erasures`, `GET /api/admin/retention`, `POST /api/admin/retention/run` ✎ | admin |
| `GET` / `PUT` ✎ `/api/account`, `POST /api/account/password` ✎, `DELETE /api/account/sessions/{id}` ✎, `POST /api/account/sign-out-everywhere` ✎ | person |
| `GET` / `POST` ✎ `/api/users`, `PUT` ✎ / `DELETE` ✎ `/api/users/{id}`, `DELETE /api/users/{id}/sessions` ✎, `GET /api/auth/sessions`, `DELETE /api/auth/sessions/{id}` ✎ | admin |
| `GET` / `POST` ✎ `/api/keys`, `DELETE /api/keys/{id}` ✎, `GET /api/audit` | admin |
| `POST /api/insights/explain`, `POST /api/insights/impact`, `GET /api/insights/examples`, `GET /api/insights/findings`, `GET /api/insights/findings/{id}`, `GET /api/insights/findings/{id}/alert`, `GET /api/insights/settings` | viewer |
| `POST /api/insights/findings/{id}/dismiss` ✎, `PUT /api/insights/settings` ✎, `POST /api/insights/scan` ✎ | editor |
| any other path under `/api/` or `/v1/` | `404` |

### Signing in

`GET /api/me`: always answers; its shape (the user with its role, setup status) is in [`PROJECTS.md`](PROJECTS.md#sign-in-and-who-am-i). `mode` is `setup` (no admin yet), `accounts`, or `demo`.

| | |
| --- | --- |
| `POST /api/login` | `{"email","password"}` → `200 {"ok":true,"user","role"}` and the cookie; `{"password"}` alone is the shared-password login. `401` on a wrong email or password or a disabled login (the same answer for all). `429` with `Retry-After` and `{"code":"locked","retry_after_s"}` while locked: after 5 failures for one account from one address, 20 for one account, or 30 from one address, each further failure doubles the wait (30 s … 15 min). |
| `POST /api/logout` | ends the session, clears the cookie |
| `POST /api/setup` | `{"email","name","password","token","project":{"name"},"source":{"name","type","domains"}}` → creates the first admin, the first project and its first source (with its key and snippet), and signs in. Only while there is no admin (`409` afterwards). `token` is the setup token (`FEATHERSTAT_SETUP_TOKEN`, or a random one printed in the log at every start while setup is open) and is not needed when the request comes straight from the server's own machine. See [`PROJECTS.md`](PROJECTS.md#setup). |

Passwords: at least 10 characters, at most 256 bytes; stored as Argon2id (PHC string, random salt). Sessions: stored in the database (they survive a restart), end after `FEATHERSTAT_SESSION_DAYS` (default 14) without a request and at the latest 90 days after sign-in; a new password or role ends all of that user's sessions.

### My account

| | |
| --- | --- |
| `GET /api/account` | `{"user": User, "sessions": [Session], "session_days": 14}` |
| `PUT /api/account` | `{"name"}` → `{"user"}` |
| `POST /api/account/password` | `{"current","new"}` → `{"ok":true}`; every other session of the account is ended. `403` when `current` is wrong. |
| `DELETE /api/account/sessions/{id}` | end one of my sessions |
| `POST /api/account/sign-out-everywhere` | end all of them, this one included |

```json
{"id": "9f2c4e1a7b3d5f60", "user_id": "u1a2b3c4d5e6", "created_at": 0, "last_seen": 0, "expires_at": 0, "user_agent": "Mozilla/5.0 …", "ip": "203.0.113.9", "current": true}
```

`last_seen` is kept in memory and written to the database about every 5 s when it moved by more than a minute.

### Users (admin)

Everyone with a login; request and response details are in [`PROJECTS.md`](PROJECTS.md#members-admin).

| | |
| --- | --- |
| `GET /api/users` | `{"users":[{"id","email","name","role","disabled":false,"created_at","updated_at","sessions":1,"last_seen":0}],"shared_password":null,"min_password":10,"roles":[…]}` |
| `POST /api/users` | `{"email","name","role","password"}` → the user. No email is sent: pass the password on yourself, or use an invitation link. |
| `PUT /api/users/{id}` | any of `name`, `email`, `role` (applies at once; nobody is signed out), `password`, `disabled`. The last admin who can sign in cannot be demoted or disabled (`409`). |
| `DELETE /api/users/{id}` | delete the login; the last admin cannot be removed (`409`) |
| `DELETE /api/users/{id}/sessions` | sign the user out everywhere → `{"ok":true,"signed_out":2}` |
| `GET /api/auth/sessions` | `{"sessions":[Session + "email","name"]}`: everyone's |
| `DELETE /api/auth/sessions/{id}` | end any one session |

### API keys (admin)

| | |
| --- | --- |
| `GET /api/keys` | `{"keys":[Key],"ingest_open":false}`: every key, the sources' ingest keys included; `ingest_open` is true only in demo mode (ingest then needs no key) |
| `POST /api/keys` | `{"name","scope":"ingest"\|"read"\|"admin","project"?}` → Key plus `"token"`: the only time the key itself is returned. For data from one part of a project make a source instead (`POST /api/projects/{id}/sources`): its key decides project and source. |
| `DELETE /api/keys/{id}` | revoke: refused from the next request on. The key stays listed (with `revoked_at`). |

```json
{"id": "k1a2b3c4d5e6", "name": "Backend servers", "scope": "ingest", "project": "shop", "site": "shop", "source": null, "prefix": "fs_ingest_a66117",
 "created_at": 0, "created_by": "ada@example.com", "last_used": 0, "revoked_at": null, "builtin": false}
```

`FEATHERSTAT_INGEST_TOKEN`, when set, is listed as a built-in ingest key (`"id":"env","builtin":true`) and cannot be revoked here. Keys are looked up in memory (one SHA-256 and one hash-map lookup per request, no database access); `last_used` is kept in memory and written out like `last_seen`.

### Audit log (admin)

One log for everything: sign-ins and their failures, "my account" events, changes to people, projects, sources and keys, and everything the command line did: see [`PROJECTS.md`](PROJECTS.md#audit-log-admin).

`GET /api/audit?action=&actor=&q=&limit=100&before=` → `{"entries":[Entry],"next":"…","retention_days":365}`, newest first. `action` matches an action or its family (`login` also gives `login.failed`; `user` gives `user.create`, `user.role` …), `actor` and `q` are substring searches, `before` is the previous page's `next`.

```json
{"id": "1766534400123001", "ts": 0, "actor": "ada@example.com", "kind": "user", "action": "dashboard.update", "target": "web-overview", "ip": "203.0.113.9", "detail": {"title": "Web overview"}}
```

`kind`: `user` \| `key` (actor `key:<name>`) \| `shared` \| `local` \| `cli` \| `anonymous`. Actions: `setup`, `setup.failed`, `login`, `login.failed`, `login.blocked`, `logout`, `password.change`, `password.change_failed`, `account.update`, `session.revoke`, `session.revoke_all`, `user.create` / `.update` / `.role` / `.password` / `.delete`, `key.create` / `.revoke`, `dashboard.` / `alert.` / `channel.` / `monitor.` + `create` / `update` / `delete`, `alert.mute` / `.unmute`, `channel.test`, `site.create` / `.update` / `.delete`, `settings.update`, `privacy.export`, `privacy.erase`, `retention.run`, `admin.backup`, `admin.rebuild`, `admin.clear_cache`, `perf.reset`, `sql.run` (with `detail.sql`, the statement, up to 4000 characters, and `detail.status`), `sql.refused`, and `access.denied` (a state-changing request that was refused: `target` is the method and path). Passwords, keys, tokens and channel secrets are never written. Entries are queued in memory and written every 5 s (and before the log is read); they are kept for `FEATHERSTAT_AUDIT_DAYS` (default 365, `0` = forever).

### Dashboards: owner

The server sets `owner`, `created_by` (both `{"id","name"}`), `created_at` when a dashboard is created, keeps them on every later save whatever the body says, and sets `updated_by` to whoever saves. Built-in dashboards have none until someone edits them (`updated_by` then says who). The list (`GET /api/dashboards`) carries `owner` and `updated_by`. Any editor may change any dashboard.

### `featherstat user`, `org`, `super` (server stopped)

```sh
featherstat --db data/featherstat.duckdb user add --email you@example.com --role admin        # the first admin; asks for the password (or --password / FEATHERSTAT_USER_PASSWORD / standard input)
featherstat --db data/featherstat.duckdb user list
featherstat --db data/featherstat.duckdb user passwd --email ada@example.com                  # also signs the login out everywhere
featherstat --db data/featherstat.duckdb user role --email ada@example.com --role editor
featherstat --db data/featherstat.duckdb user disable|enable|remove --email ada@example.com
featherstat --db data/featherstat.duckdb project add|list|rename|remove|restore|export|import …
featherstat --db data/featherstat.duckdb source add|list|remove|rotate-key …
```

They work on the database file, for a server nobody can reach yet and for getting back in when locked out. While the server runs it holds the file: the command then says so and changes nothing. Changes are recorded in the audit log with the actor `cli`. The full list is in [`PROJECTS.md`](PROJECTS.md#command-line-server-stopped).

### Settings

| | |
| --- | --- |
| `FEATHERSTAT_SETUP_TOKEN` | the token `POST /api/setup` asks for from another machine (default: random, printed in the log while there are no accounts) |
| `FEATHERSTAT_SESSION_DAYS` | days without a request before a session ends (default 14, at most 90) |
| `FEATHERSTAT_SQL_ROLE` | lowest role that may run SQL: `admin`, `editor` (default), `viewer` |
| `FEATHERSTAT_AUDIT_DAYS` | audit log retention in days (default 365, `0` = forever) |
| `FEATHERSTAT_INGEST_TOKEN` | a built-in ingest key without a project (kept for existing setups) |
| `FEATHERSTAT_PASSWORD`, `FEATHERSTAT_PASSWORD_ROLE` | **deprecated.** One shared login (`POST /api/login {"password"}`) acting with the given role (default `admin`, as before). It keeps existing servers working after an upgrade; it has no account, so the audit log shows it as `shared password`. Create accounts and unset it. Its sessions stop working when the setting is removed. |

### Scripts and tools

`featherstat bench --token <admin key>` (or `FEATHERSTAT_TOKEN`), `tools/verify.py --token <read key>`, `tools/stress.py --token <read key>`, `featherstat agent --token <ingest key>` (or `FEATHERSTAT_INGEST_TOKEN`). None is needed against a server without accounts on its own machine, which is how `tools/bench.sh`, `tools/crashtest.py` and `tools/authtest.py` run theirs. `tools/authtest.py` starts a server of its own and checks every route against the table above with each role, each key scope and no credentials.

## 13. Ingest protection, scrubbing, privacy and retention (admin)

All under `/api/admin/…`, admin only (§12). `docs/PRIVACY.md` is the operator's guide to what these do and why the defaults are what they are. Settings and sites are stored in the database (`meta_settings`, `meta_sites`) and take effect at once, without a restart.

### Sites

A site is the value the tracker sends as `s` (`data-site`) and the `site` field of events. Registering one is optional; it lets you say which pages may report into it.

```json
{"id": "shop", "name": "Shop", "domains": ["shop.example", "*.shop.example"], "daily_quota": 2000000,
 "honor_gpc": null, "honor_dnt": null, "beacon_rate": null, "beacon_burst": null,
 "created_at": 0, "updated_at": 0, "events_today": 1234, "counters": {"accepted": 0, "duplicate": 0, "rate_limited": 0, "rejected": 0, "by_reason": {}}}
```

| | |
| --- | --- |
| `GET /api/admin/sites` | `{"sites": [site…], "known_sites_only": false}` |
| `POST /api/admin/sites` | create (`id` required: the project's slug; `409` if it exists) → the site. These are a project's ingest rules; its ingest keys belong to its sources ([`PROJECTS.md`](PROJECTS.md#sources-and-their-keys)) |
| `GET /api/admin/sites/{id}` | the site, `404` if unknown |
| `PUT /api/admin/sites/{id}` | replace its settings (creates it if missing) → the site |
| `DELETE /api/admin/sites/{id}` | forget the settings; stored events are not touched |

- `id`: 1–64 characters, no `/ ? #`. `name`: a label (defaults to the id).
- `domains`: the allowlist of page hosts. `example.com` is that host (`www.` is ignored, as everywhere); `*.example.com` is the domain **and** every subdomain; scheme, port and path are stripped if given (`https://app.example.com:8443/` → `app.example.com`); `localhost` and IP literals work. Empty = any page. At most 200 entries. When set, a beacon for this site is stored only if the host of its `u` matches and the request's `Origin` header matches (when the browser sends none or `null`: its `Referer`; when neither: `u` alone).
- `daily_quota`: events accepted per day (home timezone) through `/e` and `/api/ingest/events`; `null` = no limit. `events_today` is the count so far (null until the quota has been consulted since the last start).
- `honor_gpc`, `honor_dnt`: `true` / `false` override the global setting for this site, `null` follows it.
- `beacon_rate`, `beacon_burst`: this site's own per-site beacon limit, `null` follows `ingest.beacon_site_rate` / `…_burst`.
- `counters`: this site's beacon counters since the server started (read-only).

`ingest.known_sites_only` (below) drops beacons for sites that are not registered. It applies to `/e` only; a backend's events are governed by its ingest key (§12).

### Settings

`GET /api/admin/settings` → `{"settings": {…effective…}, "saved": {…only what was set through this API…}, "defaults": {…built-ins with this server's flags / environment applied…}}`.

`PUT /api/admin/settings` takes a partial document (`{"ingest": {"honor_dnt": true}, "retention": {"logs": 14}}`) changes only the keys given (a `null` value removes the saved value, back to the default), validates the whole result (`400` with the reason, nothing changed) and answers like `GET`. A value saved here wins over the corresponding flag or environment variable.

| key | default | flag / environment | |
| --- | --- | --- | --- |
| `ingest.beacon_ip_rate`, `ingest.beacon_ip_burst` | 50, 200 | `FEATHERSTAT_BEACON_RATE_IP=rate[:burst]` | beacons per second one client address may send to `/e` (token bucket; `0` = no limit). One page sends a handful per view; the default leaves room for a few hundred people behind one office or carrier address |
| `ingest.beacon_site_rate`, `ingest.beacon_site_burst` | 2000, 6000 | `FEATHERSTAT_BEACON_RATE_SITE` | beacons per second per site |
| `ingest.api_ip_rate`, `ingest.api_ip_burst` | 0, 0 | `FEATHERSTAT_INGEST_RATE_IP` | requests per second per client address on `/api/ingest/*` |
| `ingest.max_rows_per_s`, `ingest.breaker_window_s`, `ingest.breaker_cooldown_s` | 50000, 10, 5 | `FEATHERSTAT_MAX_ROWS_PER_S` | the circuit breaker (§9); `0` = off |
| `ingest.known_sites_only` | false | `FEATHERSTAT_KNOWN_SITES_ONLY` | |
| `ingest.filter_bots`, `ingest.filter_referrer_spam`, `ingest.filter_datacenter` | true | | the three beacon filters of §9 |
| `ingest.blocked_referrers` | `[]` | | more referrer hosts to drop beacons from (a host also covers its subdomains) |
| `ingest.honor_gpc`, `ingest.honor_dnt` | true, false | `FEATHERSTAT_HONOR_GPC`, `FEATHERSTAT_HONOR_DNT` | do not record browsers that send `Sec-GPC: 1` / `DNT: 1` |
| `ingest.max_event_age_days` | 730 | | rows with an older `ts` are rejected (`0` = any age) |
| `ingest.trace_sample_pct` | 100 | `FEATHERSTAT_TRACE_SAMPLE` | share of traces whose spans are stored, 0 to 100. Chosen by trace id: whole traces, the same ones on every server. `requests` and `logs` are not affected |
| `ingest.idempotency_window_s`, `ingest.otlp_dedupe_window_s` | 86400, 3600 | | §9 *Retries* (at most 30 days / one day) |
| `scrub.enabled` | true | `FEATHERSTAT_SCRUB=off` | master switch |
| `scrub.email`, `scrub.jwt`, `scrub.token`, `scrub.secret`, `scrub.card` | true | `FEATHERSTAT_SCRUB=email,jwt,…` (only these) or `+ip,-card` (adjust) | the built-in detectors → `[email]`, `[jwt]`, `[token]`, `[redacted]`, `[card]` |
| `scrub.ip` | false | `FEATHERSTAT_SCRUB=+ip` | IPv4 / IPv6 addresses → `[ip]` |
| `scrub.hash_user_id` | true | | a `user_id` that is an email address is stored as `u-<hash>` |
| `scrub.deny_keys` | 20 names (`password`, `token`, `authorization`, `cookie`, `card_number`, …) | | keys of props / attrs / tags that are dropped (case-insensitive, `-` = `_`, any depth). Setting it replaces the list |
| `scrub.url_params` | `[]` | | more URL query parameters whose value becomes `[redacted]` (besides `token`, `key`, `code`, `password`, `secret`, `signature`, …: the list is in `docs/PRIVACY.md`) |
| `scrub.rules` | `[]` | | `[{"name": "nhs", "pattern": "\\b\\d{3} \\d{3} \\d{4}\\b", "replacement": null}]`: regular expressions (Rust `regex` syntax, at most 50, 1000 characters each, must not match the empty string) applied after the built-ins; a match becomes `[<name>]` or `replacement` (`$1` refers to a group) |
| `privacy.user_attr_keys` | `["user_id", "user.id", "enduser.id"]` | | attribute keys of `logs.attrs` that carry a user id, for export and erase |
| `retention.default_days` | none | `FEATHERSTAT_RAW_RETENTION_DAYS` | raw rows of every dataset are deleted after this many days |
| `retention.events`, `.sessions`, `.requests`, `.logs`, `.metrics`, `.checks`, `.spans` | none; `.spans` 7 | `FEATHERSTAT_RETENTION=logs=14,events=400,…` | per dataset; `0` = keep for ever whatever the default; unset = the default. `sessions` follow `events` unless set; `spans` are kept 7 days, or fewer when `default_days` is smaller |

Scrubbing is applied to every row of every source before it is journaled: log messages and attributes, event names, paths, UTM values, properties and user ids, request routes, metric tags, uptime URLs and errors. Changing a setting affects rows that arrive afterwards.

`POST /api/admin/scrub/test` `{"text"?: "…", "json"?: {…}, "scrub"?: {…partial scrub settings to try instead of the saved ones…}}` → `{"text": "…as it would be stored…", "json": {…}}`. Nothing is stored.

### `GET /api/admin/ingest-stats`

Counters since the server started (`since`, unix ms):

```json
{"since": 0,
 "beacons": {"total": {"accepted": 0, "duplicate": 0, "rate_limited": 0, "rejected": 0, "by_reason": {"bot": 0}},
             "sites": {"shop": {"accepted": 0, "duplicate": 0, "rate_limited": 0, "rejected": 0, "by_reason": {"origin_not_allowed": 0}}}},
 "api": {"events": {"requests": 0, "accepted_rows": 0, "rejected_rows": 0, "duplicate_rows": 0, "duplicate_requests": 0, "rate_limited": 0, "circuit_breaker": 0, "unavailable": 0}, "requests": {}, "logs": {}, "metrics": {}, "otlp_logs": {}, "otlp_metrics": {}, "otlp_traces": {}},
 "breaker": {"state": "closed", "max_rows_per_s": 50000, "open_until": null, "trips": 0, "last_trip_at": null, "refused_requests": 0, "refused_rows": 0},
 "scrubbed": {"email": 0, "jwt": 0, "token": 0, "secret": 0, "card": 0, "ip": 0, "rule": 0, "denied_key": 0, "user_id_hashed": 0},
 "limiter_keys": {"beacon_ip": 0, "beacon_site": 0, "api_ip": 0}, "idempotency_keys": 0}
```

`by_reason` uses the reasons of §9 (plus `unavailable`: the journal could not take the row); `rate_limited` is the sum of the rate-limit, quota and circuit-breaker reasons, `rejected` of the others. Beacons refused before their body was read (per-address limit, too large, not JSON) are under the site `(not read)`; at most 500 site names are tracked, the rest share `(other sites)`. `GET /api/health` (signed in) carries a short version as `ingest_protect`: `{"breaker": {…}, "beacons": {…totals…}, "scrubbing": true}`.

### Privacy: export and erase

`POST /api/admin/privacy/export` `{"user_id": "u-ab12", "visitor_id"?: "…", "format"?: "json" | "ndjson"}` → everything stored about that user:

```json
{"subject": {"user_id": "u-ab12", "matched_user_ids": ["u-ab12"], "visitor_id": null, "log_attribute_keys": ["user_id", "user.id", "enduser.id"]},
 "generated_at": 0, "counts": {"events": 70, "sessions": 6, "logs": 2}, "truncated": [],
 "data": {"events": [{"ts": 0, "site": "…", "name": "…", "…": "…"}], "sessions": [], "logs": []},
 "not_included": ["…"]}
```

`data` holds the events that carry the user id **and all other events of the same sessions**, the sessions, and the log lines whose attributes carry the id under one of `privacy.user_attr_keys`. A `user_id` that is an email address is also looked up under the `u-<hash>` it is stored as. `visitor_id` (the number shown in the events table; meaningful for one day only) can be given instead of or with `user_id`. With `"format": "ndjson"` the answer is `application/x-ndjson`: a first line `{"export": {…everything but data…}}`, then one `{"dataset", "row"}` per line. At most 500 000 rows per dataset (`truncated` names the datasets that were cut). The answer takes a few seconds: it waits for the writer to put down what just arrived.

`POST /api/admin/privacy/erase` `{"user_id": "u-ab12", "visitor_id"?: "…", "dry_run"?: false}` deletes exactly those rows, rebuilds the rollups of the affected days from what is left (so answers from rollups and from raw rows keep agreeing), removes the rows from the ingest journal, and logs the request:

```json
{"ok": true, "dry_run": false, "subject": {"id_hash": "84c4…", "matched_user_ids": 1},
 "deleted": {"events": 70, "sessions": 6, "logs": 2},
 "rollups": {"closed_days_rebuilt": 2, "today_rebuilt": true},
 "journal": {"rotated": true, "segments_before": 1, "segments_after": 0, "note": "…"},
 "remains": {"aggregates": "…", "backups": {"dir": "…", "files": 3, "oldest_at": 0, "keep": 7, "every_s": 21600, "note": "…"}, "elsewhere": "…", "new_data": "…"},
 "ms": 8289}
```

With `"dry_run": true` nothing changes and `would_delete` has the counts. The request is answered when the erasure is complete (seconds; it grows with the number of affected days and today's event count); meanwhile `GET /api/health` says `"rebuilding": true`. `remains` says in plain words what the erasure does not reach: rollups of days whose raw rows had already expired, backups taken earlier (with this server's backup schedule and retention), rows that mention the person only in free text, and anything that arrives afterwards. `500 {"error"}` if it failed; rollups are then rebuilt in full if they were left half-done.

`GET /api/admin/privacy/erasures` → `{"erasures": [{"ts", "actor", "id_hash", "kind": "erase", "detail": {"deleted": {…}, "matched_user_ids": 1, "visitor": false}}]}`, newest first: who asked (account email or `key:<name>`), when, and a hash of the id: never the id.

### Retention

`GET /api/admin/retention` → `{"datasets": [{"dataset": "logs", "days": 14, "rows": 0, "oldest_ts": 0, "newest_ts": 0}], "settings": {…retention settings…}, "last_run": {"at": 0, "datasets": {"logs": {"days": 14, "cutoff": 0, "deleted": 0}}} | null, "db_bytes": 0, "note": "…"}` (`days: null` = kept for ever).

`POST /api/admin/retention/run` expires now instead of at the next start of day → the `last_run` object plus `db_bytes_before` / `db_bytes_after`. Raw rows older than a dataset's days (whole days, home timezone) are deleted; rollups stay. The file does not shrink by itself: DuckDB reuses the freed blocks. `featherstat --db <file> compact` (server stopped) rewrites the database without them and keeps the old file as `*.before-compact-<time>`.

## 14. Insights

Three analyses that are more than one aggregation (`src/insights.rs`). They read the same data as everything else; nothing leaves the server and no model is involved: the sentences are templates filled with numbers. `POST` here only reads.

| | | access |
| --- | --- | --- |
| `POST /api/insights/explain` | why a number moved between two windows | viewer |
| `POST /api/insights/impact` | does an outcome differ between those who did / met something and those who did not | viewer |
| `GET /api/insights/findings?status=&severity=&from=&to=&limit=` | the feed of unusual things | viewer |
| `GET /api/insights/findings/{id}` | one finding | viewer |
| `GET /api/insights/findings/{id}/alert` | the body of an alert rule that would catch this finding (nothing is created) | viewer |
| `POST /api/insights/findings/{id}/dismiss` ✎ | dismiss | editor |
| `GET` / `PUT` ✎ `/api/insights/settings` | what the feed watches | viewer / editor |
| `POST /api/insights/scan` ✎ | look now, or (`dry_run`) report what a scan at another time would have said | editor |
| `GET /api/insights/examples` | what this installation has (its events, services, monitors, join keys), for the page's example questions | viewer |

### `POST /api/insights/explain`

```json
{
  "series": {"dataset": "events", "agg": "count", "filter": "name:pageview"},
  "denominator": null,
  "filter": "site:demo",
  "from": 1766534400000, "to": 1766620800000,
  "compare": "previous",
  "limit": 8, "values": 8, "depth": 0
}
```

| field | |
| --- | --- |
| `series` | one §3 series (`dataset`, `agg`, `field`, `filter`, optional `label`). |
| `denominator` | optional second series on the same dataset: `series / denominator` is explained instead (an error rate, a conversion rate). Both must be `count`, `sum` or `uniq`. |
| `filter` | optional, ANDed onto both. |
| `from`, `to` | the current window. It is snapped to whole rollup buckets (to the hour from 3 days, to 15 minutes from 30 minutes, to the minute below) and never includes the bucket in progress; the windows actually used come back in `current` and `previous`. |
| `compare` | `"previous"` (default: the window of equal length just before), `"day"` / `"week"` (the same window that much earlier), or `{"from", "to"}`. |
| `dimensions` | optional list of fields to look at instead of the default ones for the dataset (events: country, source, channel, device, browser, os, path, name, referrer_host, utm_campaign, plus the three most used properties of the event when `name` is fixed; sessions: entry_path, exit_path, source, channel, country, device, browser, os, referrer_host, utm_campaign; requests: service, route, status_class, status, host, method, kind; logs: service, host, level; metrics: host, service, name; checks: monitor). Fields the filter already fixes to one value are skipped. |
| `limit` | findings to return (default 8; fewer when fewer stand out, never less than three if there are three). |
| `values` | values per dimension in `dimensions[]` (default 8, at most 400). |
| `depth` | `0` (default): stay on rollups: a dimension, or a look inside a finding, that would need raw rows is skipped and named in `meta`. `1`: single dimensions only. `2`: everything, raw rows included. |

For every dimension the series is grouped for both windows (one small statement per dimension and window through the planner, in parallel) and each value gets its part in the change:

- **`count`, `sum`, `uniq`, `rate`** (`mode: "additive"`): `contribution = current − previous`, `share = contribution / total change`. For unique visitors over a dimension where one visitor can be under several values (pages), the parts add up to more than the total: `dimensions[].coverage` is above 1.
- **`avg`, and any `series / denominator`** (`mode: "mix"`): each value has a weight `w` (its share of the rows / of the denominator) and its own value `a`; with `A0` the overall value before, `contribution = w1·(a1 − A0) − w0·(a0 − A0)`. The contributions of a dimension add up to the change exactly. (An `avg` over rows where the field is sometimes missing cannot be split this way and is treated like a percentile.)
- **percentiles, `min`, `max`** (`mode: "movers"`): there are no parts that add up. `limitation` says so, and the findings are the values whose own value moved most, weighted by the square root of their share of rows; values with fewer than 30 rows in either window are left out.

**Ranking.** Had a value simply moved with the total it would be at `previous × total_now / total_before`; the distance from there is its `surprise`. `score = √(|surprise| × |contribution|) / |total change|` (×0.6 for a value that moved against the total; a total that hardly moved is given a scale of 2% of itself). So the big country that fell like everything else scores zero, as does the value that stood still while the rest fell, and of two slices that account for the same change the narrower one scores higher. For the strongest one-dimension findings the other dimensions are grouped again inside them, and a two-dimension slice that carries most of its parent's change replaces it (`also[].relation = "contains"` lists what was folded in). Two findings of the same size whose intersection holds at least 85% of the smaller one in both windows are one finding (`relation = "same_rows"`, e.g. `source:Google` and `channel:organic`); the check is skipped, and both stay, when it would need raw rows. Counts that changed by less than `2·√(previous + current)` are left out as noise, and `within_noise` says when that is true of the total.

```json
{
  "metric": {"label": "Pageviews", "noun": "pageviews", "series": {…}, "denominator": null, "filter": "site:demo", "unit": "plain", "mode": "additive"},
  "current": {"from": 0, "to": 0, "value": 2994}, "previous": {"from": 0, "to": 0, "value": 3332},
  "compare": "previous", "compared_with": "the 2 hours before",
  "change": {"abs": -338, "pct": -10.1, "direction": "down"},
  "headline": "Pageviews fell 10.1%: 3,332 → 2,994.", "within_noise": false,
  "summary": "Most of the drop comes from pageviews on mobile from Google: 350 → 12.",
  "limitation": null,
  "findings": [{
    "rank": 1,
    "terms": [{"dim": "device", "label": "Device", "value": "mobile"}, {"dim": "source", "label": "Source", "value": "Google"}],
    "filter": "device:mobile source:Google",
    "explore_filter": "name:pageview site:demo device:mobile source:Google",
    "previous": 350, "current": 12, "weight_previous": null, "weight_current": null,
    "contribution": -338, "share": 1.0, "relative_change": -0.966, "score": 0.955,
    "sentence": "Most of the drop comes from pageviews on mobile from Google: 350 → 12.",
    "also": [{"terms": [{"dim": "device", "label": "Device", "value": "mobile"}], "filter": "device:mobile", "relation": "contains", "verified": true, "note": "Pageviews on mobile as a whole moved mainly because of this."}]
  }],
  "dimensions": [{"dim": "device", "label": "Device", "source": "rollup", "truncated": false, "coverage": 1.0,
    "values": [{"value": "mobile", "filter": "device:mobile", "previous": 1000, "current": 662, "weight_previous": null, "weight_current": null, "contribution": -338, "share": 1.0, "score": 0.82}]}],
  "meta": {"ms": 26.0, "statements": 43, "sources": {"rollup": 40, "rollup_and_raw": 3, "raw": 0}, "rollup_backed": true,
           "looked_inside": ["device:mobile", "source:Google"], "skipped_raw": false, "skipped_dimensions": []},
  "ms": 26.1
}
```

`filter` isolates a finding (`field:value` terms, quoted where needed); `explore_filter` is the same ANDed with the series' own filter, ready for §3. `unit` is `plain` \| `ratio` (0–1, shown as %) \| `percent` \| `ms` \| `seconds`. In `mix` mode `previous` / `current` are the value's own rate or average and `weight_*` its denominator. Only the top 400 values of a dimension are read per window (`truncated`); a value in one window's list and not the other's is then asked for by name, so its numbers are exact.

### `POST /api/insights/impact`

```json
{
  "from": 0, "to": 0,
  "actor": "session",
  "exposure": {"dataset": "events", "filter": "name:js_error", "label": "hit a JavaScript error"},
  "outcome": {"filter": "name:signup", "label": "signed up"},
  "filter": "country:US",
  "breakdown": "device",
  "order": "any"
}
```

| field | |
| --- | --- |
| `actor` | `session` (default), `visitor` (one person on one day: visitor ids change at midnight) or `user` (signed-in, `user_id` set). |
| `exposure` | who is in the first group. One of: **an event filter** (`dataset: "events"`, the default): the actor has a matching event; **a session filter** (`dataset: "sessions"`, session actor): `device:mobile`, `entry_path:/pricing`; **log lines** (`dataset: "logs"`, with `key` = the attribute that holds the id, default `attrs.user.id`, and `join` = `"user"` or `"session"`): the actor's id appears in a matching line; or **time-based** (`series`, optional `denominator`, `op` = `above` \| `below` …, `threshold`, `min_count`): sessions that started in a bucket where the series was past the threshold. `label` is the words used after "sessions that …". |
| `outcome` | `{"filter"}`: the actor has a matching event (a rate): or `{"measure"}`: `bounce` (a rate), `duration` (seconds), `pageviews`, `events` (means; session actor only). |
| `filter` | narrows who is looked at: a filter on `sessions` for the session actor, on `events` otherwise. |
| `breakdown` | optional dimension to split the comparison by (`breakdown.groups`, up to 12 values). |
| `order` | `"after"`: with an event exposure and an event outcome, count the outcome only when it came after the first exposure. Default `"any"`. |

**What links the two sides of the house.** Events and sessions share `session_id`, `visitor_id` and `user_id`, so any event or session condition works per actor. `requests` rows carry no visitor, session or user, so a backend condition is **time-based**: the series is evaluated per bucket (1 minute up to 33 hours of range, then 5 minutes, 15 minutes, an hour), buckets with fewer than `min_count` (5) rows behind them are not judged, and sessions are split by whether they started in a bucket past the threshold. Because busy afternoons differ from quiet nights, the answer that counts for the verdict is the one **within the same hours of the week** (`same_hours`). Log lines can be linked to people when their attributes carry a user or session id (OTLP `user.id`, or anything the sender puts there); `GET /api/insights/examples` → `joins.logs` lists the keys seen recently.

```json
{
  "actor": "session", "noun": "sessions", "kind": "events",
  "exposure": {"label": "hit a JavaScript error", "filter": "name:js_error", "dataset": "events"},
  "outcome": {"label": "signed up", "filter": "name:signup", "measure": null, "type": "rate", "unit": "ratio"},
  "exposed": {"n": 400, "outcome": 8, "value": 0.02, "lo": 0.0102, "hi": 0.0389},
  "control": {"n": 1600, "outcome": 160, "value": 0.1, "lo": 0.0863, "hi": 0.1157},
  "difference": {"abs": -0.08, "lo": -0.0986, "hi": -0.0571, "p": 2.5e-7, "enough": true},
  "same_hours": null,
  "relative": -0.8,
  "verdict": "different",
  "sentence": "2% of sessions that hit a JavaScript error signed up, against 10% of the others: 8 points lower.",
  "detail": "The 95% interval for the difference is −9.9 to −5.7 points. A gap this size would be unusual if there were no real difference (p < 0.001).",
  "caveat": "This is a correlation, not proof. Sessions that hit a JavaScript error can differ from the others in ways that also change the outcome: their device, country, or where they came from. The comparison is repeated below with each of those held constant.",
  "confounders": [{"dim": "device", "label": "Device", "imbalance": 0.4,
    "adjusted": {"abs": -0.081, "lo": -0.103, "hi": -0.059, "p": 1e-12, "enough": true}, "coverage": 1.0,
    "summary": "With device held constant the difference is −8.1 points (−10.3 to −5.9 points); it was −8 points before.",
    "note": "The groups differ here: mobile is 70% of those that hit a JavaScript error and 30% of the others.",
    "groups": [{"value": "mobile", "exposed": {…}, "control": {…}, "difference": {…}}]}],
  "breakdown": {…same shape as one confounder, with up to 12 groups…},
  "notes": [],
  "ms": 5.1
}
```

- **Rates**: each group's `lo` / `hi` is the Wilson score interval; the difference's is Newcombe's interval built from the two (method 10); `p` is the pooled two-proportion z test. **Means**: mean ± 1.96 standard errors per group, Welch's interval for the difference with the normal approximation. All 95%.
- `verdict`: `different` (the interval excludes zero), `no_clear_difference` (it includes zero), `not_enough_data` (a group has fewer than 30 actors, or (for a rate) fewer than 5 expected on either side of the outcome in a group; also when one group is empty), `no_exposure` (time-based: no bucket was past the threshold). `enough` is false in the not-enough case; the intervals are still given.
- `confounders`: the same comparison with device, country, source, channel and browser (and, time-based, the hour of the week) held constant in turn: the differences inside each value, averaged with weights `n1·n2/(n1+n2)`. `imbalance` (0–1) is how differently the two groups are spread over the dimension; `coverage` the share of actors in values that have both groups. The `note` says when the gap shrinks by more than half or changes direction.
- This is a comparison of groups, not an experiment: the response says so in `caveat`, and never uses the word "causes". Time-based answers add that sessions starting in the same minute are not independent, which makes the interval too narrow.

### The feed: `GET /api/insights/findings`

A background job looks once an hour, two minutes after the hour closes (and after a start, a change of settings, or `POST /api/insights/scan`). It reads a handful of grouped hourly time series through the §3 executor: one query each for the website numbers, the 20 most frequent events, services, error logs, uptime monitors and hosts, plus one per pinned series; about seven statements an hour, and they are not counted in `/api/perf`. Watched by default: visitors, pageviews, sessions, bounce rate; the count of each custom event and of `js_error`; requests, error rate (5xx) and p95 latency per service; error log lines per service; availability and response time per uptime monitor; CPU and memory per host (`system.cpu.user`, `system.mem.used_pct`, or the OpenTelemetry `system.cpu.utilization` / `system.memory.utilization`); and a forecast for each disk (`system.disk.used_pct`, `system.filesystem.utilization`).

- **Baseline.** The last complete hour is compared with the same hour of the week over the previous `weeks` weeks (default 6); with less than three weeks of history, with the same hour on up to 14 earlier days; with less than three points, nothing is said. The expected range is `median ± k × spread`, where the spread is 1.4826 × the median absolute deviation, never less than 10% of the median nor (for counts) than √median. So that a count which is steadily growing or shrinking is not for ever above or below its own past, each earlier value of a count is first scaled by how the series' level has moved since (the total of the week (or day) before now over the total of the week or day before that value), limited to 0.75–1.5: a slow trend is followed, a collapse is not explained away. `k` is 3.5 (`sensitivity: "medium"`), 4.5 (`low`) or 2.5 (`high`).
- **Volume guards.** A count is judged by the hour only when it or its usual value is at least `min_volume` (20); a rate or percentile only with that many rows behind it. Counts and rates too small for that are judged by the day instead (the last complete day against the same weekday of earlier weeks, or earlier days), if that reaches the minimum. Unique visitors and percentiles cannot be added up over hours and are judged by the hour only.
- **Kinds.** `anomaly` (above or below the range), `stopped` (nothing arrived where at least `min_volume` normally does), `new` (a count series that began in the last day, on an installation with at least three days of data), `forecast` (a disk that grows steadily (a Theil–Sen line through 14 days of hourly values, at least 70% of point pairs rising) and will reach 100% within `disk_days`, default 30).
- **One finding per episode.** A new finding opens only when the value is at least 15% of the range's half-width beyond its edge (a value that just crosses the edge is usually back the next hour). While a series stays out of range its finding is updated (`buckets` counts the hours or days, `severity` keeps the worst seen); back in range it becomes `resolved`. A series is not raised again within 6 hours of being resolved or dismissed, and one dismissed while still out of range stays quiet until it has been back in range. Findings are kept for 90 days.
- **Severity.** `info`, `warning` (1.75 × the half-width of the range or more) or `critical` (3 × or more). Movement in the direction that is good news for the series (fewer errors, more visitors) is `info`. `stopped` is `critical` when the usual value is at least five times `min_volume`. A forecast is `warning` from 14 days left and `critical` from 3.
- **Where.** For up to three findings per scan that open at `warning` or above, the Explain analysis of the bucket against the same one a week (or a day) earlier is attached as `explain`.

```json
{
  "findings": [{
    "id": "f1a2b3c4d5e6", "series_key": "event:signup", "family": "level", "kind": "anomaly",
    "status": "open", "severity": "warning", "direction": "below",
    "label": "signup events", "group": "events",
    "sentence": "signup events are 63% below a normal Tuesday 2 pm: 9 vs 21–27 expected.",
    "value": 9, "expected": {"low": 21, "high": 27, "median": 24}, "unit": "plain",
    "grain": "hour", "basis": "hour_of_week", "bucket": 0, "bucket_end": 0,
    "started_at": 0, "updated_at": 0, "resolved_at": null, "dismissed_at": null,
    "buckets": 1, "strength": 2.1,
    "series": {"dataset": "events", "agg": "count", "filter": "name:signup"}, "denominator": null,
    "spark": {"step": 3600000, "times": [0], "values": [9], "low": [21], "high": [27]},
    "explain": {"compared_with": "the same hour a week earlier", "headline": "…", "summary": "…", "findings": [{"sentence": "…", "filter": "device:mobile", "explore_filter": "name:signup device:mobile", "terms": […], "previous": 12, "current": 1, "contribution": -11, "share": 0.73}]},
    "forecast": null
  }],
  "counts": {"open": 1, "resolved": 0, "dismissed": 0, "critical": 0, "warning": 1},
  "status": {"enabled": true, "last_scan": 0, "next_scan": 0, "last_bucket": 0, "scan_ms": 46.9, "queries": 6, "watched": 44, "learning": false, "errors": []}
}
```

`status` (the query parameter) is `open` (default), `resolved`, `dismissed` or `all`; `severity` the lowest to include; `from` / `to` select findings active in that range. `status.learning` is true while there are fewer than three days of data. `spark` holds the last 72 hours (or 28 days) with the range expected at each point. A `forecast` finding has `forecast: {"current": 81, "per_day": 1.2, "days_left": 15.8, "limit": 100, "steadiness": 1}` instead of `expected`.

`GET /api/insights/findings/{id}/alert` → `{"rule": {…}, "note": "…", "from_finding": "…"}`: `rule` is a complete body for `POST /api/alerts` (§11): the finding's series (as `a / b * 100` for a rate), `below` the lower or `above` the upper edge of the expected range, over an hour or a day, with no channels. The `note` says what a fixed threshold cannot do that the feed does. Nothing is created by this call.

`POST /api/insights/scan` with `{}` looks now and stores what it finds → `{"dry_run": false, "bucket": 0, "watched": 44, "queries": 6, "learning": false, "out_of_range": [Finding…], "changes": [{"id": "…", "change": "opened" | "updated" | "resolved"}], "ms": 46.9}`. With `{"at": ms, "dry_run": true}` it judges as of that moment and only reports (a scan of the past must be a dry run).

### Settings: `GET` / `PUT /api/insights/settings`

```json
{"settings": {"enabled": true, "sensitivity": "medium", "min_volume": 20, "weeks": 6,
  "web": true, "events": true, "services": true, "logs": true, "uptime": true, "hosts": true,
  "muted": ["event:heartbeat"],
  "pinned": [{"id": "p1a2b3c4", "label": "Checkout rate", "series": {"dataset": "events", "agg": "count", "filter": "name:checkout"}, "denominator": {"dataset": "sessions", "agg": "count"}, "bad": "down"}],
  "disk_days": 30},
 "series": [{"key": "web:visitors", "label": "Visitors", "group": "web"}],
 "status": {…}}
```

`PUT` takes any subset (the rest are kept) and triggers a scan. `muted` holds `series_key`s that are not watched; `pinned` any §3 series (optionally with a `denominator` for a rate) to watch as well, at most 20, with `bad` = `up` \| `down` \| `both` saying which direction is bad news. `weeks` 3–8. Stored in `meta_kv`; findings in `meta_insight_findings`.

`tools/insightstest.py --url <server>` compares what Explain and Impact say with hand-written SQL on the raw rows; with `--plant` it also writes known signals into a throwaway server and checks that each of the three finds them.
