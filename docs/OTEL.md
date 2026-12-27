# OpenTelemetry (OTLP)

Featherstat accepts OTLP over HTTP on the standard paths. Point an
OpenTelemetry SDK or a Collector at it and logs, metrics, request statistics and
traces show up in the `logs`, `metrics`, `requests` and `spans` datasets, with no
code written against Featherstat.

The **Traces** page lists the newest or slowest requests and opens each as a
timeline of its steps. [What is not supported](#what-is-not-supported) has the
limits.

## Point an SDK at it

Every OpenTelemetry SDK reads the same environment variables:

```sh
export OTEL_EXPORTER_OTLP_ENDPOINT=http://featherstat.internal:7700
export OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf
export OTEL_EXPORTER_OTLP_HEADERS="Authorization=Bearer $FEATHERSTAT_INGEST_TOKEN"
export OTEL_SERVICE_NAME=checkout                       # → the `service` column
export OTEL_RESOURCE_ATTRIBUTES=host.name=$(hostname)   # → the `host` column
```

| variable | |
| --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Featherstat's base URL. The SDK appends `/v1/traces`, `/v1/metrics`, `/v1/logs` itself. (The per-signal variables, `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` and so on, are used as they are: they need the full path, e.g. `http://featherstat.internal:7700/v1/traces`.) |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` (the default in most SDKs) or `http/json`. Not `grpc`: see below. |
| `OTEL_EXPORTER_OTLP_HEADERS` | `key=value` pairs, comma separated. Always needed, except in demo mode: the key of a source (Projects page), or `FEATHERSTAT_INGEST_TOKEN`. It is the same bearer key `/api/ingest/*` takes (`docs/API.md` §12). |
| `OTEL_EXPORTER_OTLP_COMPRESSION` | `gzip` or `none`. Both work. |
| `OTEL_SERVICE_NAME`, `OTEL_RESOURCE_ATTRIBUTES` | Where `service` and `host` come from ([Resource](#resource)). Without `host.name` (or a resource detector that sets it) some SDKs only send a random `service.instance.id`, and that becomes the host. |
| `OTEL_METRIC_EXPORT_INTERVAL` | How often metrics are sent, in ms (SDK default 60000): the resolution of your metric charts. |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | `cumulative` (default) or `delta`. Either works ([Metrics](#metrics--metrics)). |

Featherstat listens on `127.0.0.1:7700` unless told otherwise
(`FEATHERSTAT_BIND`, `FEATHERSTAT_PORT`). The token travels in a header: over
anything but a private network, put TLS in front (a reverse proxy) and use an
`https://` endpoint.

## Point a Collector at it

```yaml
exporters:
  otlp_http:                      # named `otlphttp` in older Collectors (still accepted as an alias)
    endpoint: http://featherstat.internal:7700
    headers:
      Authorization: "Bearer ${env:FEATHERSTAT_INGEST_TOKEN}"
    # encoding: proto             # default; `json` works too
    # compression: gzip           # default; `none` works too

service:
  pipelines:
    traces:  { receivers: [otlp], exporters: [otlp_http] }
    metrics: { receivers: [otlp], exporters: [otlp_http] }
    logs:    { receivers: [otlp], exporters: [otlp_http] }
```

### gRPC

Featherstat does not speak OTLP/gRPC (port 4317). Services that can only export
gRPC send to a Collector, and the Collector forwards over HTTP with the exporter
above:

```yaml
receivers:
  otlp:
    protocols:
      grpc: { endpoint: 0.0.0.0:4317 }
      http: { endpoint: 0.0.0.0:4318 }
```

## The endpoints

| | |
| --- | --- |
| `POST /v1/logs` | `ExportLogsServiceRequest` |
| `POST /v1/metrics` | `ExportMetricsServiceRequest` |
| `POST /v1/traces` | `ExportTraceServiceRequest` |

- **Body**: `Content-Type: application/x-protobuf` (binary protobuf) or
  `application/json` (OTLP/JSON: trace and span ids as hex, 64-bit integers as
  strings or numbers, enum values as integers, lowerCamelCase keys, unknown
  fields ignored). `Content-Encoding: gzip` is accepted for both.
- **Limit**: 32 MB per request, before and after decompression (the limit of
  `/api/ingest/*`).
- **Auth**: `Authorization: Bearer <key>`, the ingest key of a source (Projects
  page) or `FEATHERSTAT_INGEST_TOKEN`. Only demo mode needs none.
- **Answer**: in the encoding of the request.

| status | when | body |
| --- | --- | --- |
| `200` | everything was accepted | an empty `Export…ServiceResponse` |
| `200` | some items could not be used | `partial_success` with `rejected_spans` / `rejected_data_points` / `rejected_log_records` and an `error_message` saying why. The rest was stored; exporters do not retry. |
| `400` | the body is not valid protobuf / JSON / gzip | `Status` with the parser's message. Not retried. |
| `401` | missing or wrong token | `Status`. Not retried. |
| `413` | larger than 32 MB | `Status` |
| `415` | another `Content-Type` or `Content-Encoding` | `Status` |
| `503` + `Retry-After: 5` | the rows cannot be made durable right now: the writer is too far behind, the journal cannot be written, or the server is shutting down | `Status`. Exporters retry this with backoff. |

A `200` is as good as the `202` of `/api/ingest`: the rows went through the same
entry point and are acknowledged under the same durability rule.

Items are *rejected* only when they are unusable: a span without a start time, a
data point whose value is missing, NaN or infinite, a metric without a name, a
histogram point with more than 1024 buckets, or a new cumulative series once
200 000 are being tracked. Things that are skipped
by design (traces left out by sampling, the first point of a counter that was
already running) are not rejections and are not reported.

## Mapping

Attribute names follow the current semantic conventions; the names they
replaced are read as a fallback (shown as *new* / *old*).

Keys of `attrs` and `tags` keep their OpenTelemetry names. A dot in a name is a
level, exactly as the filter language reads it: the attribute `http.route` is
stored as `{"http": {"route": …}}` and queried as `attrs.http.route:/checkout`
(or `tags.http.route` on metrics).

### Resource

| column | from |
| --- | --- |
| `service` | `service.name`; `unknown` if absent |
| `host` | `host.name`, else `k8s.pod.name`, else `container.id`, else `service.instance.id`, else empty |

Other resource attributes are not stored, except the handful copied into the
`attrs` of log rows (below). Scope name and version are not stored, except the
scope name of a log record.

### Logs → `logs`

| column | from |
| --- | --- |
| `ts` | `time_unix_nano`; if 0, `observed_time_unix_nano`; if that is 0 too, the time of arrival |
| `level` | `severity_number`: 1–8 (TRACE, DEBUG) → `debug`, 9–12 → `info`, 13–16 → `warn`, 17–24 (ERROR, FATAL) → `error`. Without a number, `severity_text` decides (`warning` → `warn`, `fatal`/`critical` → `error`, …; anything unknown → `info`). |
| `message` | the body. A string as it is; a number or boolean printed; a map or list as JSON text. With no body, the event name. Cut at 8192 bytes. |
| `attrs` | the record's attributes, plus: |
| `attrs.trace_id`, `attrs.span_id` | lowercase hex, when the record carries them: the same ids an `exception` log of that request has |
| `attrs.severity` | the original `severity_text`, when the level cannot say it (`FATAL`, `TRACE`, `CRITICAL`, …) |
| `attrs.event_name` | the record's event name |
| `attrs.scope` | the instrumentation scope's name (the logger's name in most SDKs) |
| resource | `service.namespace`, `service.version`, `deployment.environment.name` / `deployment.environment`, `k8s.namespace.name`, `k8s.pod.name` |

At most 64 attributes per record are kept, string values are cut at 4096 bytes,
and attributes whose key is longer than 128 bytes are dropped.
`flags`, `dropped_attributes_count` and schema URLs are dropped.

### Metrics → `metrics`

One row per stored value: `name`, `host`, `service`, `value`, and the data
point's attributes as `tags`. `ts` is the point's `time_unix_nano`. Unit,
description, exemplars and scope are dropped.

| OTLP data | rows |
| --- | --- |
| Gauge | `<name>` = the value, as it is |
| Sum, DELTA | `<name>` = the value, as it is |
| Sum, CUMULATIVE, monotonic (a counter) | `<name>` = **the increase since the previous point** of the same series |
| Sum, CUMULATIVE, not monotonic (an up-down counter) | `<name>` = the value, as it is: it is a level, like a gauge |
| Histogram | `<name>.count` and `<name>.sum` (increases, as for counters), and `<name>.p50`, `<name>.p95`, `<name>.p99` estimated from the buckets |
| ExponentialHistogram | `<name>.count` and `<name>.sum` only |
| Summary | `<name>.count` and `<name>.sum` (increases), and one row per quantile the sender computed: `<name>.p50`, `<name>.p99.9`, … (`.min` for quantile 0, `.max` for 1) |

**Counters are stored as increases** so that `sum` over any time range is the
increase in that range, and `sum` grouped by a tag adds up: what a "requests
per minute" chart needs. Use `sum` for counters and for `.count` / `.sum`;
use `avg`, `min`, `max` for gauges, up-down counters and percentiles. The mean
of a histogram over a range is the formula `sum(<name>.sum) / sum(<name>.count)`.

How cumulative values become increases:

- The last value of every series is kept in memory. A series is the resource,
  the scope, the metric name and the point's attributes.
- Each point stores `value − previous value`. A point that reports no change
  stores `0`.
- **Reset**: if the value went down, or the series' start time moved forward
  (the process restarted), the counter started again from zero and the whole
  value is stored as the increase.
- **First point** of a series whose start time is later than Featherstat's own
  start: the series was seen from its beginning, so the whole value is stored.
- **First point** of a series that was already running (or that carries no
  start time): only remembered as the baseline, nothing is stored. So after
  Featherstat restarts, the first export of every long-running counter stores
  nothing, and the increase of that one interval is not recorded.
- A point that is not newer than the previous one (an exporter retry) is
  ignored.
- Up to 200 000 cumulative series are tracked; series silent for 30 minutes
  make room for new ones. Beyond that new series are rejected (and reported in
  `partial_success`).
- With several Featherstat-bound exporters reporting the *same* series (same
  resource attributes, same point attributes) the values interleave and look
  like resets. Give each process its own `service.instance.id` or `host.name`.

**Histogram percentiles** describe the observations of that one point's
interval (for cumulative histograms: the buckets' increase since the previous
point), not the lifetime of the process. The estimate interpolates linearly
inside the bucket the rank falls in, as Prometheus' `histogram_quantile` does;
`min` and `max`, when the point has them, bound the first and last bucket.
Without them the first bucket starts at 0 and a rank in the last (unbounded)
bucket reports that bucket's lower bound. An interval with no observations has
`.count = 0`, `.sum = 0` and no percentile rows. These are estimates as coarse
as the sender's buckets, and a percentile row cannot be re-aggregated exactly:
`avg` of `<name>.p95` over an hour is the average of the per-interval p95s,
not the hour's p95. For exact latency percentiles of your own HTTP routes use
the `requests` dataset (below), which keeps real histograms.

Data points flagged "no recorded value" are skipped.

### Traces → `requests` (and exceptions → `logs`)

One row per SERVER, CONSUMER, CLIENT or PRODUCER span. `ts` is the span's start,
`duration_ms` its end − start.

| span kind | `kind` | `method` | `route` |
| --- | --- | --- | --- |
| SERVER, CONSUMER | `http` | `http.request.method` / `http.method`; else `messaging.operation.type` / `messaging.operation`; else `rpc.system.name` / `rpc.system`. Upper case. | `http.route`; else the span name without a leading method (`GET /users/{id}` → `/users/{id}`) |
| CLIENT, PRODUCER | `vendor` | the HTTP method; else `db.operation.name` / `db.operation`; else the messaging operation; else the RPC system. Upper case. | `<what was called>: <span name>`, e.g. `postgresql: SELECT shop.users`, `api.stripe.com: POST`, `kafka: orders publish` |
| INTERNAL, unspecified | no `requests` row | | |

- *What was called* is the first of: `peer.service`; `db.system.name` /
  `db.system`; `messaging.system`; `server.address` / `net.peer.name`; the host
  of `url.full` / `http.url`; `rpc.service`; else `unknown`.
- `status` is `http.response.status_code` / `http.status_code`; without one,
  `500` if the span's status is ERROR, else `200`. `status_class` follows.
- `bytes` is `http.response.body.size` / `http.response_content_length`, when
  present.
- `service` and `host` come from the resource: a vendor row's `service` is the
  service that made the call.
- `url.path` / `http.target` are deliberately **not** used as the route. A span
  without `http.route` is usually a request no route matched (a scanner
  probing `/wp-login.php`), and raw paths would add a new route per URL. Such
  spans get their span name, which is just the method. If all your routes show
  up as `GET`, the HTTP instrumentation in use does not set `http.route`.

**Exceptions.** Every span event named `exception` (on a span of any kind,
INTERNAL included) becomes an `error` row in `logs`: `message` is
`exception.message` (else `exception.type`), `ts` the event's time, and `attrs`
holds `exception.type`, `exception.stacktrace` (cut at 16 KB), any other
attribute of the event, the span's name as `span`, and `trace_id` / `span_id`.
A log record written during the same request carries the same `trace_id`:
`attrs.trace_id:<id>` on the `logs` dataset lists both.

### Traces → `spans`

Every span, of any kind, is also stored as it is, for the Traces page.

| column | from |
| --- | --- |
| `trace_id`, `span_id`, `parent_id` | the ids, in lowercase hex; `parent_id` is empty for the first span |
| `name`, `service`, `host` | the span and its resource |
| `kind` | `server`, `client`, `producer`, `consumer` or `internal` |
| `status` | `error` when the span's status is ERROR, or a server answered 5xx; else `ok` |
| `message` | the status message |
| `entry` | `root` when the span has no parent, `service` when it is where a trace entered another service, else empty |
| `ts`, `us`, `duration_ms` | the start in milliseconds, the microseconds past it, and the length |
| `attrs` | the span's attributes, scrubbed like log attributes |

- **How long.** 7 days by default: Settings, Retention, or
  `FEATHERSTAT_RETENTION=spans=14`. `0` keeps them for ever.
- **How fast.** With 1.9 million steps stored on a laptop, the newest requests came
  back in about 2 ms and one trace in 5 to 7 ms. "Slowest" over a day or more took
  about 11 ms, at worst 21.
- **How many.** All of them by default. Settings, Ingest rules, or
  `FEATHERSTAT_TRACE_SAMPLE=10` stores about 10 of every 100 traces. The choice
  is made from the trace id, so a trace is stored whole or not at all, on every
  server alike. `requests` rows and exception logs are made from every span
  either way: counts and response times do not change.
- **Asking.** `spans` is a dataset like the others: charts, filters, alerts and
  the SQL page can use it. `GET /api/traces` and `GET /api/traces/{id}` are in
  [API.md](API.md).

Dropped: links, events other than exceptions, trace state, scope attributes.

## What is not supported

- **A service map**, span links, and choosing which traces to keep by how they
  ended (tail sampling). A Collector can do the last before sending here.
- **OTLP/gRPC.** Use a Collector ([above](#grpc)).
- **Profiles** (`/v1development/profiles`).
- **Browser exporters.** The OTLP paths answer no CORS preflight. For pages,
  use the tracker (`tracker/README.md`).
- **Percentiles of exponential histograms**, exemplars, metric units and
  descriptions, scope attributes, schema URLs.
- **Persistent counter baselines.** They live in memory (see the first-point
  rule above).
- **Mapping to `events`.** Nothing sent over OTLP becomes a product-analytics
  event.

## Checking that it works

```sh
curl -s -X POST http://localhost:7700/v1/logs -H 'Content-Type: application/json' \
  -H "Authorization: Bearer $FEATHERSTAT_INGEST_TOKEN" -d '{
  "resourceLogs": [{"resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "hello"}}]},
    "scopeLogs": [{"logRecords": [{"severityNumber": 9, "body": {"stringValue": "it works"}}]}]}]}'
# → {}        and the Logs page shows the line under service:hello
```

- An exporter logging `401` has no (or the wrong) token in
  `OTEL_EXPORTER_OTLP_HEADERS`.
- An exporter logging `405` (or `404`) is usually posting to the wrong path: a
  per-signal endpoint variable without `/v1/traces`, or a base URL with a
  path already appended.
- `RUST_LOG=debug featherstat serve` logs one line per export: bytes in, rows
  out, items rejected, time spent.
- Decoding and mapping cost about 1.5 µs per span (10 000 spans of ten
  attributes in one 4.6 MB request: ≈ 15 ms in the handler, ≈ 20 ms round
  trip on a laptop).

Tested against the OpenTelemetry Python SDK 1.46 (`http/protobuf`, with and
without gzip), the OpenTelemetry JS SDK 2.12 / exporters 0.223 (OTLP/JSON), and
the OpenTelemetry Collector 0.167 (`otlp_http` exporter, `proto` and `json`
encodings, gzip, fed over both HTTP and gRPC).
