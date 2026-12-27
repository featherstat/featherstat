# Send requests, logs, metrics and OpenTelemetry

## Make a source for the backend

Open **Projects**, press **Add source**, choose **Backend service** and call it
`api`. Press **Add source and show its key**. Keep this key on the server.

```sh
export FS_URL=http://localhost:7700
export FS_KEY=fs_ingest_...
```

The key decides which project and source the data belongs to, so the rows do not
have to say it.

## Requests

```sh
curl -X POST $FS_URL/api/ingest/requests \
  -H "Authorization: Bearer $FS_KEY" -H 'Content-Type: application/json' \
  -d '{"requests": [
        {"service": "api", "method": "GET",  "route": "/orders/:id", "status": 200, "duration_ms": 12.4},
        {"service": "api", "method": "POST", "route": "/orders",     "status": 500, "duration_ms": 830}]}'
```

Send the route pattern (`/orders/:id`), not the real path (`/orders/81`). Then all
orders are one line in a chart.

The answer is `202 {"accepted": 2, ...}`. It comes after the rows are safe on
disk.

## Logs

```sh
curl -X POST $FS_URL/api/ingest/logs \
  -H "Authorization: Bearer $FS_KEY" -H 'Content-Type: application/json' \
  -d '{"logs": [{"service": "api", "level": "error", "message": "payment provider timed out",
                 "attrs": {"order": "o_81", "email": "ada@example.com"}}]}'
```

Look at it in **Logs**. The email address was stored as `[email]`: addresses,
tokens and card numbers are removed before a row is written.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="../images/logs-light.webp">
  <img src="../images/logs-dark.webp" alt="The Logs page with errors over time, facets and the newest lines">
</picture>

## Metrics

```sh
curl -X POST $FS_URL/api/ingest/metrics \
  -H "Authorization: Bearer $FS_KEY" -H 'Content-Type: application/json' \
  -d '{"metrics": [{"name": "queue.depth", "service": "worker", "value": 42}]}'
```

## Events that happen on the server

Some events are safer to send from the backend, for example a paid invoice. Add
an `Idempotency-Key`, and you can send the same request again after a timeout. It
is stored once:

```sh
curl -X POST $FS_URL/api/ingest/events \
  -H "Authorization: Bearer $FS_KEY" -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: invoice-1001' \
  -d '{"events": [{"name": "invoice_paid", "user_id": "u_9f2c41", "value": 49, "props": {"plan": "pro"}}]}'
```

The second answer says `"duplicate": true`.

## In your code

Collect rows for a second or a few hundred rows, then send them in one request.
Do not let your own request wait for it. On `429` or `503`, wait and send the same
batch again with the same `Idempotency-Key`.

## OpenTelemetry

If your service already uses an OpenTelemetry SDK, set three variables and change
no code:

```sh
export OTEL_EXPORTER_OTLP_ENDPOINT=$FS_URL
export OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf
export OTEL_EXPORTER_OTLP_HEADERS="Authorization=Bearer $FS_KEY"
```

Some SDKs want the space in the header written as `%20`.

You can test the endpoint without an SDK:

```sh
curl -X POST $FS_URL/v1/logs \
  -H "Authorization: Bearer $FS_KEY" -H 'Content-Type: application/json' \
  -d '{"resourceLogs": [{"resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "hello"}}]},
       "scopeLogs": [{"logRecords": [{"severityNumber": 9, "body": {"stringValue": "it works"}}]}]}]}'
```

Log records become logs, metric points become metrics, and spans become request
rows. Open **Traces** to follow one request through your services, step by step;
steps are kept for 7 days unless you change that. OTLP over HTTP works, gRPC does
not. [OTEL.md](../OTEL.md) has the full mapping and a
Collector example.

## CPU, memory, disk and log files

The same program has a small agent. Run it on the machine you want to watch:

```sh
FEATHERSTAT_INGEST_TOKEN=$FS_KEY ./target/release/featherstat agent \
  --url $FS_URL --log api=/var/log/api.log
```

It sends a sample every 10 seconds and follows the log file. The
**Infrastructure** dashboard shows the result.

Next: [build a dashboard](05-dashboard.md)
