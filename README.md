# Featherstat

**Website analytics and light observability in one server, on your own machine. No cookies.**

See who visits, what they do, and how your services behave, on the same
dashboards. Featherstat is one program and one DuckDB database file. Every
widget shows how many milliseconds its answer took.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/dashboard-light.webp">
  <img src="docs/images/dashboard-dark.webp" alt="The Web overview dashboard: visitors, pageviews, a world map, top pages and traffic sources for the past 7 days">
</picture>

The pictures show the built-in demo data: a made-up product, 30 days at one
million events a day. An amber time means more than 10 ms: the laptop was busy
and new data was arriving.

## Quick start

There is no release yet, so you build it from a clone. With Docker:

```sh
git clone https://github.com/featherstat/featherstat && cd featherstat
docker compose up -d --build
docker compose logs featherstat     # shows the setup token
```

Open <http://localhost:7700>, enter the setup token and create your account.

To look around first, with made-up data and no account (Rust 1.88+ and Node 22):

```sh
cargo build --release
(cd web && npm ci && npm run build)
./target/release/featherstat serve --demo      # leave it running
node tools/simulate.mjs --backfill 6h          # in a second terminal
```

Then follow the [tutorials](docs/tutorials/README.md).

## What you get

### Website analytics

Add one script tag. Pageviews, engaged time, scroll depth, outbound links,
JavaScript errors and web vitals arrive without more code. The tracker is about
2.5 KB gzipped and stores nothing in the browser.
[Add the tracker](docs/tutorials/02-website.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/live-light.webp">
  <img src="docs/images/live-dark.webp" alt="The Live page: visitors online now, events per second and a map of where they are">
</picture>

### Funnels, retention and journeys

Send your own events, then ask how many people get from the first step to the
last, who comes back, and what they do next.
[Build a funnel](docs/tutorials/03-events-and-funnels.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/funnel-light.webp">
  <img src="docs/images/funnel-dark.webp" alt="A funnel in four steps, from sign-up to checkout, with the share of people who continue">
</picture>

### Requests, logs and metrics

Send them with plain HTTP, from an OpenTelemetry SDK, or with the small agent
that comes in the same program.
[Send backend data](docs/tutorials/04-backend.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/services-light.webp">
  <img src="docs/images/services-dark.webp" alt="The Services dashboard: request rate, error rate and latency for each service">
</picture>

### Dashboards you build in sentences

Ten kinds of widget on a grid. The editor asks the question as a sentence, and
there is a filter language and read-only SQL for the rest.
[Build a dashboard](docs/tutorials/05-dashboard.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/widget-light.webp">
  <img src="docs/images/widget-dark.webp" alt="The widget editor: a preview, ten widget types and a question written as a sentence">
</picture>

### Alerts and uptime

A rule watches any question you can chart. Messages go to Slack, a webhook or
email. Uptime checks run from the same server.
[Set up alerts](docs/tutorials/06-alerts-and-uptime.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/alert-light.webp">
  <img src="docs/images/alert-dark.webp" alt="An alert rule for p95 latency above 500 ms, with its history and the state of each service">
</picture>

### Explain a change

Ask why a number moved. Featherstat compares two periods in every dimension and
ranks what accounts for the difference. It is arithmetic on your own rows: no AI
model is involved. [How insights work](docs/FEATURES.md#insights)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/explain-light.webp">
  <img src="docs/images/explain-dark.webp" alt="Insights explains why visitors rose 13.6 percent this week">
</picture>

## Privacy

- No cookies and no local storage.
- The visitor id is made from the address, the browser's user agent and a secret
  that changes every day. The address and the user agent are not stored.
- Email addresses, tokens and card numbers are removed from logs and properties
  before anything is written to disk.
- You can export or erase everything stored for one user id.

[PRIVACY.md](docs/PRIVACY.md) lists exactly what is collected and what stays
your responsibility.

## Performance

Measured on 2026-12-26 on an 11-core Apple M3 Pro laptop with 30 days of data: 24.2 million events, 36.7 million requests, 5.1
million log lines and 9.1 million metric samples in a 3.1 GB file.

<!-- perf:readme -->
| what was measured | result |
| --- | --- |
| Dashboard questions answered in under 10 ms, while about 12 events a second arrive (a million a day), 3 runs | **87.5 to 97.9%** |
| The same at 200 events a second, 3 runs | 92.2 to 97.8% |
| The same with no data arriving, the full run | 96.9% |
| Half of all 2,094 answers came back within | 0.70 ms |
| Slowest answer (a 30 day scan of raw rows) | 268 ms |
| Acknowledged events lost after 6 times `kill -9` under load | 0 of 79,460 |
<!-- /perf -->

The answer times are from one laptop, three runs for each rate. [All the numbers](docs/PERFORMANCE.md), the slow ones too, with
the commands to repeat them.

## Running more than one server

With three servers, another one takes over when one stops, by itself. Every
server has a full copy, and an event is accepted when at least two have it on
disk.

| what happens | without an answer for |
| --- | ---: |
| The leading server crashes or loses its network | about 5 seconds |
| It is stopped for an upgrade | about 1 second |
| One of the other two stops | not at all |

In seven test runs with 41 failures, none of 182,842 accepted events was missing on any
server. It needs three machines on a private network and a load balancer. It
adds safety, not capacity. [Set up three servers](docs/CLUSTER.md)

## How it compares

<!-- compare -->
| | Featherstat | Google Analytics | Plausible | Umami | PostHog | Datadog |
| --- | --- | --- | --- | --- | --- | --- |
| On your own server | Yes | – | Yes | Yes | Yes, "officially unsupported" | No |
| Cookies on your site by default | None | Yes | None | None | Yes, can be turned off | Yes, with browser monitoring |
| Funnels | Yes | Yes | Yes, not in the self-hosted edition | Yes | Yes | Yes |
| Session replay | **No** | – | No | Yes | Yes | Yes |
| Logs | Yes | – | – | – | Yes | Yes |
| Trace view | Yes, for OpenTelemetry | – | – | – | Beta | Yes |
| Uptime checks | Yes | – | – | – | – | Yes |
| Links to ad networks | **No** | Yes | – | – | – | – |
<!-- /compare -->

Checked on the vendors' own pages on 2026-12-26. A dash means we did not confirm
it either way. [Sources and details](docs/COMPARISON.md)

## When to choose something else

- You need ad reports or a link to an ad network.
- You want to replay sessions on video.
- You want a map of your services drawn from traces, or a search in every
  attribute of every step. The trace view shows one request at a time.
- You have much more than about one million events a day. That is where one
  server is comfortable. [Capacity](docs/CAPACITY.md) shows what happens above it.
- You need software with a long history. Featherstat is new, and there is no
  release yet.

## Documentation

| | |
| --- | --- |
| [Tutorials](docs/tutorials/README.md) | seven steps, from an empty server to production |
| [Features in detail](docs/FEATURES.md) | data flow, alerts, insights, projects, people and roles |
| [Install and run](docs/OPERATIONS.md) | Docker, archive, source, backups, reverse proxy, protection |
| [Settings](docs/SETTINGS.md) | every environment variable |
| [Performance](docs/PERFORMANCE.md) | the numbers and how to repeat them |
| [How the answers stay fast](docs/HOW-IT-IS-FAST.md) | rollups, exact unique counts, the bucket cache |
| [Capacity](docs/CAPACITY.md) | how much one server takes |
| [Privacy](docs/PRIVACY.md) | what is collected, scrubbed, kept and erased |
| [HTTP API](docs/API.md) | every endpoint |
| [OpenTelemetry](docs/OTEL.md) | what maps to what, and what is not supported |
| [Projects, sources and keys](docs/PROJECTS.md) | the full reference |
| [The tracker](tracker/README.md) | script options and the JavaScript API |
| [Development](docs/DEVELOPMENT.md) | source layout and tests |
| [Changelog](CHANGELOG.md) | what changed |

## License

Open source under the [Apache License 2.0](LICENSE): use it, change it and host it
yourself, for free, also at work. It comes without any warranty. Found a security
problem? See [SECURITY.md](SECURITY.md).

This is the Featherstat of [featherstat.com](https://featherstat.com). It is not
connected with other projects that use the same or a similar name. The world map in the dashboard is derived from
Natural Earth (public domain).
