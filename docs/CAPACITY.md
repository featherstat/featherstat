# How much one node takes

Featherstat is one process and one DuckDB file. A second server adds safety
([CLUSTER.md](CLUSTER.md)), not capacity, so this page says, with measurements, how far one goes, what gives first, and
which knobs move the limits. Every number here comes from a run on the machine
described below (the newest answer times are in [PERFORMANCE.md](PERFORMANCE.md)); the command is next to it. Nothing is extrapolated without
saying so.

## The machine, and a warning about it

Apple M3 Pro (11 cores: 5 performance + 6 efficiency), 18 GB RAM, internal SSD
(APFS), macOS (Darwin 27.2). Server defaults unless stated: 4 DuckDB threads,
3 GB DuckDB memory limit, durable acks, 500 ms flush interval.

The machine was shared while these runs were made: other builds and services
kept the load average between 3 and 25. The load average at the time is given
with every table. Where a run was repeated the spread is shown, it is often
as large as the effect being measured, and the text says so where that is the
case. The load generator (`tools/loadtest.py`, Python) ran on the same machine
and needs several cores at the higher rates; "under ingest" query numbers
therefore understate what a server with the machine to itself would do.

## Summary

| | events per day | what to expect |
| --- | --- | --- |
| Comfortable | up to ~1 million (≈ 12 events/s average, bursts of thousands) | Dashboard questions under 10 ms 99.5% of the time (98.4% first time asked), whole built-in dashboards in 13–18 ms. About 160 MB of disk per million events including the requests, logs and metrics that come with them. A few hundred MB of memory on top of DuckDB's. Restart in 2 s. |
| Works, with care | 5–10 million (≈ 60–120 events/s average) | Measured at 64 million events in 12 days with ten times the vocabulary (40,000 pages, 60,000 users, 3,200 cities). Dashboard questions: 96% under 10 ms, 88% first time asked; whole dashboards cold: 70% of widgets under 10 ms, p95 30 ms, the whole dashboard in 17–30 ms (p95 60–80 ms). Ad-hoc questions that scan raw rows take 50–700 ms over 7 days. Budget 2–3 GB of memory for the server itself besides DuckDB's 3 GB, 20 s for a restart, about half a minute of writer pause per day that receives late events, six minutes for a rollup rebuild. |
| Not on one node | sustained tens of thousands of events per second | The write path accepts 20,000 events/s (62,000 rows/s of the mixed load below) for as long as memory lasts, and falls behind somewhere before 40,000 events/s (124,000 rows/s). But that is 1.7–3.5 billion events a day: the in-memory unique-visitor state grows by about 240 MB per million events of a day, the file by 50–160 MB per million events, and raw-row questions over such days take seconds. The practical ceiling is the daily volume the memory and the disk hold, not the ingest rate. |

## Ingest

`tools/loadtest.py` starts a server on an empty database with the rate limits
and the rows-per-second circuit breaker off (they are protections: by default
50 beacons/s per client address, 2,000/s per site, 50,000 rows/s over all
endpoints: the last one is below what the engine takes, see below), ramps the
rate and reports what happened. "Mixed" is: 20% of events as single browser
beacons to `/e` (own client address, user agent and beacon id each), 80% as
batches of 100 to `/api/ingest/events`, plus 1.5 requests, 0.2 log lines and
0.4 metric samples per event in batches of 200–500: 3.1 rows per event; 400
paths, 300 cities, every visitor new after 2–14 events (the worst case for the
unique-visitor state). Acks are durable: answered after the journal fsync.

    tools/loadtest.py --start --rates 5000,10000,20000,40000 --step 30 --procs 5 --no-stop

Before the changes of this round (load averages 6.4–7.5):

| target events/s | accepted events/s (rows/s) | beacon ack p50 / p99 ms | writer flush avg (rows per flush) | most rows waiting | dashboard widgets under 10 ms during the load |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 5,000 | 5,000 (15,500) | 4.9 / 16.4 | 206 ms (8,200) | 7,900 | 50% |
| 10,000 | 10,000 (31,000) | 4.6 / 19.4 | 302 ms (17,000) | 26,600 | 39% |
| 20,000 | 20,000 (62,000) | 5.0 / 35.3 | 1,141 ms (82,000) | 198,000 | 23% |
| 40,000 | 40,000 (124,000) | 5.3 / 48.4 | 3,441 ms (393,000) | 905,000 | 46% |

After (three runs; load averages 4.4–12.8, 7.6–16.1 and 7.7–25.1):

| target events/s | accepted | beacon ack p50 / p99 ms | writer flush avg, the three runs | most rows waiting | widgets under 10 ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 5,000 | all | 3.6 / 8.0 | 116, 179, 132 ms | 8,000 | 85%, 65%, 64% |
| 10,000 | all | 4.2 / 11.9 | 182, 220, 263 ms | 16,000–36,000 | 57%, 56%, 51% |
| 20,000 | all (98% in the busiest run) | 4.9 / 31.4 | 419, 789, 1,605 ms | 66,000–483,000 | 43%, 42%, 35% |
| 40,000 | all, all, 79% | 6.1 / 57.1 | 2,638, 3,484, 8,088 ms | 941,000 – 2,000,000 | 49%, 57%, 69% |

(Ack latencies are from the first, quietest run.)

What this says:

- **Acks stay at a few milliseconds whatever the rate**, because an ack is a
  journal append and one group fsync. 12,000 single beacons per second on 240
  connections were acknowledged with p50 4.4 ms, p99 18.7 ms, none refused
  (`tools/loadtest.py --start --mix beacons --rates 1000,2000,4000,8000,12000 --step 20 --procs 6`,
  load averages 6.5–9.3); the generator was not the limit and the run was not
  pushed further.
- **What gives is the writer thread.** It applies the buffered rows to DuckDB
  in one transaction per flush; under load a flush takes longer than the 500 ms
  interval, the next one starts at once with everything that arrived meanwhile,
  and data shows up in answers later (by the flush time). When rows arrive
  faster than about 100,000–125,000 per second (less when the machine is busy:
  the third run), the backlog reaches its cap of 2,000,000 rows and ingest
  answers `503` until it drains. In the 40,000 events/s step the writer's time
  went to first-seen flagging (about 40%), DuckDB statements (30%), staging
  (20%), with checkpoints taking another fifth of the wall clock
  (`sample <pid>` during the run).
- **The changes of this round did not move that ceiling**: the three "after"
  runs at 40,000 events/s bracket the "before" run. They made the ordinary
  range cheaper: at 5,000–20,000 events/s a flush took 0.4–0.9 times what it
  did in the two runs at comparable load (in the run on the busiest machine it
  was slower at 20,000: 1,605 against 1,141 ms), and the statement time
  of a flush at 10,000 events/s went from 5.8 s to 3.6–4.0 s per 20 flushes in
  the writer's own profile (`FEATHERSTAT_WRITER_PROFILE=1`), mostly because
  staged rows are no longer written to DuckDB's write-ahead log a second time.
  The commit itself (DuckDB logging the new raw and rollup rows) is still
  the largest single item, about 40% of a flush's statement time.
- **A rate that is realistic for one node** (2,000 events/s for five minutes,
  which is 173 million events a day) runs flat: flushes of 75–79 ms, 0.3–0.4
  cores, no backlog, rollup watermark never more than 70 s behind the clock
  (10–70 s is its normal range)
  (`tools/loadtest.py --start --rates 2000,2000,2000,2000 --step 75 --procs 3 --no-stop --restart`,
  load averages 3.0–3.8).
- With the default protections on, the circuit breaker (50,000 rows/s) trips
  before the writer falls behind. That is the right order; raise
  `FEATHERSTAT_MAX_ROWS_PER_S` only on hardware measured to take more.

The writer's state is in `/api/health` under `writer` (flush times by phase,
rows waiting, rollup job time, open sessions, first-seen entries, late-day
recounts) and in the load test's report.

## Memory

DuckDB's own memory is capped by `FEATHERSTAT_MEMORY_MB` (default 3 GB). The
server keeps, on top of that:

- **Unique-visitor state**: one 64-bit entry per (rollup, visitor, dimension
  values) for the current day, the last two hours, quarter-hours and minutes.
  Measured on the 64-million-event database: 61.6 million entries after
  loading a day that had 4.08 million events so far, i.e. about 15 entries per
  event at 8 events per visitor. An entry costs 10–20 bytes (a hash set of
  64-bit values at its usual fill), so **about 150–300 MB per million events
  in the current day**. Yesterday's set is let go two hours into today; before
  this round up to four days' sets stayed in memory.
- **Open sessions** (visitors seen in the last 35 minutes) and the live view:
  the beacon run above ended with 213,000 open sessions, 31 million first-seen
  entries and 540,000 beacon ids in memory at 1.8 GB resident, which puts an
  open session at a few kB.
- **Rows waiting for the writer**: at most 2,000,000, normally a few thousand.
- **Retried-beacon and idempotency memory**: capped at 2,000,000 keys.

Resident size under macOS excludes memory the system has compressed, so the
figures above are counts times bytes, not `ps`; the load test prints both.

## Disk

| database | events | with them | file | per million events |
| --- | ---: | --- | ---: | ---: |
| `data/bench.duckdb` (`tools/bench.sh seed`) | 24.5 M in 30 days | 37 M requests, 5 M logs, 9 M metrics | 3.9 GB | 159 MB |
| 10× test database (below) | 63.8 M in 12 days | 19 M requests, 2.7 M logs, 3.6 M metrics; ten times the vocabulary | 5.1 GB | 80 MB |

An earlier, smaller seed of the second kind (41.0 M events in 10 days) was
2.5 GB before its rollups were built and 3.2 GB after: about 61 MB per million
events for the raw rows and what comes with them, and the rollups a fifth of
the file even with the wide vocabulary. The journal next
to the database holds what is not yet checkpointed: normally under 64 MB,
up to 220 MB in the 30,000 events/s runs.

Raw rows can be expired per dataset (`FEATHERSTAT_RETENTION`,
`FEATHERSTAT_RAW_RETENTION_DAYS`); rollups stay, so dashboard questions keep
working and the file stops growing at the raw rows' share.

## Answers at the design load

`tools/bench.sh` on `data/bench.duckdb` (30 days: 24.5 M events, 37 M requests,
5 M logs, 9 M metrics), load averages 4.7–4.9. "Before" is the previous
benchmark of the same database as recorded when this work started (its load
average was not recorded).

| | before | now |
| --- | ---: | ---: |
| Dashboard questions, one at a time: under 10 ms | 99.3% | 99.5% (first time asked 98.4%, refresh 100%) |
| Ad-hoc questions on raw rows: under 10 ms | 91.5% | 92.6% (first time asked 77.8%) |
| Built-in dashboards, all widgets in one request, cold: widgets under 10 ms | 61% (p95 19 ms) | 91.9% (p95 12.1 ms) |
| … the whole dashboard, cold | ~62 ms | p50 13–18 ms, p95 19–26 ms |
| … on refresh | 100% | 100% (whole dashboard p95 3.7 ms) |
| "Signed-in users" (number), 7 / 30 days, cold | 55–140 ms (raw rows) | 6.3 / 4.3 ms (raw: 50.7 / 55.6 ms measured the same minute) |
| "Signed-in users" over time, 30 days, cold | (raw rows) 159 ms | 10.0 ms |

Three things changed these lines:

1. **Signed-in users** are answered from a per-user rollup (one row per site,
   user and bucket) instead of every event. It is exact and it is the number
   of distinct users of the whole range: see docs/API.md §3. This widget was
   also what set the old whole-dashboard time.
2. **Widgets are answered a few at a time** (`FEATHERSTAT_QUERY_PARALLEL`,
   default three quarters of the cores, here 8) instead of all twenty at once.
   Measured on the three longer ranges, three rounds each, load averages 6.7–7.6
   (`FEATHERSTAT_QUERY_PARALLEL=<n> tools/bench.sh up; tools/bench-boards.py --rounds 3 --ranges 24h,7d,30d`):

   | widgets at once | widgets under 10 ms, cold (two runs) | widget p50 | whole dashboard p50 / p95 |
   | --- | ---: | ---: | ---: |
   | no limit | 66%, 61% | 7.9–8.7 ms | 16–17 / 22–24 ms |
   | 8 (default here) | 84%, 80% | 5.5–5.7 ms | 17–18 / 24–26 ms |
   | 4 | 94%, 93% | 3.8–4.0 ms | 19–20 / 30–34 ms |

   This is queueing, not less work: each answer is computed in its own time
   instead of taking turns on the cores, and the whole dashboard arrives when
   it did before (8) or a few milliseconds later (4). The time a widget shows
   is its own computation, not its wait for a slot.
3. Widgets of one dashboard that run the same statement share one execution.
   A cold load of all six built-in dashboards runs 180 statements over 24 hours,
   13 of them repeats (`tools/bench-boards.py --debug`); switching the sharing
   off (`FEATHERSTAT_SHARE_STATEMENTS=0`) made no difference that could be told
   from the noise.

Warming the cache of built-in dashboards on a timer was considered and not
built: a cold dashboard now takes 13–26 ms end to end.

**Under ingest.** Every flush with rows for a dataset invalidates the cached
results for it, so an open dashboard recomputes from rollups on each refresh.
A ten-widget dashboard asked every two seconds while the load test ran, on a
database a few minutes old:

| ingest | widgets under 10 ms | widget p95 | whole dashboard p50 / p95 | load averages |
| --- | ---: | ---: | ---: | --- |
| 1,000 events/s mixed, 4 at once | 99.5%, 98.0% | 7.3–8.0 ms | 13–14 / 18–19 ms | 6.0–6.5 |
| 1,000 events/s mixed, 8 at once | 91.0%, 93.0% | 10–11 ms | 12–13 / 17–20 ms | 6.1–6.9 |
| 1,000 events/s mixed, no limit | 94.5% | 10.4 ms | 10.5 / 17 ms | 6.8 |
| 2,000 events/s mixed, five minutes | 84% falling to 67% | 17–24 ms | 13–25 / 23–31 ms | 3.0–3.8 |
| 5,000 events/s mixed | 85%, 65%, 64% | 12–23 ms | 14–17 / 19–40 ms | 4.4–12.7 |

(`tools/loadtest.py --start --rates 1000 --step 40 --procs 3 --env FEATHERSTAT_QUERY_PARALLEL=4`, and the runs above.)
The decline in the five-minute run is the current day growing: the
in-progress buckets are read from minute tables and deltas.

**Access control, audit, alerts.** A cached query on one connection, 4,000
times, best of three (`tools/bench-overhead.py`, two runs, load averages 9–12):
41–50 µs round trip without accounts, 41–49 µs with an API key, 48–56 µs with
a session cookie; with 30 alert rules evaluated every 5 s on top, 50–51 µs in
four readings (a first reading of 82 µs did not repeat), and the idle server
with those rules used 0.5–0.9% of one core. Nothing measurable per query.

## Ten times the design load

    FEATHERSTAT_SEED_CARDINALITY=10 FEATHERSTAT_SEED_SERVICES=0.2 \
      featherstat --db data/t-scale-big.duckdb seed --days 12 --events-per-day 6500000
    FEATHERSTAT_DB=data/t-scale-big.duckdb featherstat serve --port 7764
    featherstat bench --url http://localhost:7764 --rounds 2

63.8 million events in 12 days (about 4 to 9 million a day), 40,000 report pages,
60,000 signed-in users, 3,200 cities, 3,000 referring sites; requests and logs
at a fifth of their usual ratio to fit a disk budget. Seeding took 114 s.
Load averages 4.8–4.9 during the benchmark. Ranges up to 7 days (the benchmark
skips ranges much longer than the history).

| | under 10 ms | p50 | p95 | max |
| --- | ---: | ---: | ---: | ---: |
| Dashboard questions, first time asked | 88.1% | 2.9 ms | 22.6 ms | 263 ms |
| Dashboard questions, refresh | 100% | 0.08 ms | 1.7 ms | 9.7 ms |
| Ad-hoc questions on raw rows, first time asked | 59.3% | 7.9 ms | 130 ms | 710 ms |
| Ad-hoc, refresh | 93.5% | 0.10 ms | 11.3 ms | 186 ms |
| Built-in dashboards cold, per widget | 70.0% (66% in `bench-boards.py`) | 5.7–6.8 ms | 30–31 ms | 65–83 ms |
| … whole dashboard cold | | 17–30 ms | 57–81 ms | 94 ms |
| Built-in dashboards on refresh | 100% | 0.11 ms | 1.4 ms | 9.9 ms |
| Ten-widget dashboard while 150 events/s arrive | 51–56% | 9–10 ms | 30–34 ms | 48–63 ms |

What stays fast: anything a rollup answers over whole buckets, at any range:
counts, sums, averages, percentiles, unique visitors by one dimension over
whole days, and every refresh of an open dashboard.

What degrades, and why:

- **Raw-row questions grow with the rows in the range.** Unique visitors by
  two dimensions at once ("city + browser"): 130 ms over 24 hours, 710 ms over
  7 days. Unique visitors filtered on two dimensions ("US on desktop"): 263 ms
  over 7 days. Percentiles of an event measure by page, log text search,
  percentiles of filtered requests: 36–150 ms over 7 days. These are the
  questions no rollup was built for; they cost what a scan of the range costs
  (roughly 5–15 ms per million events here).
- **Unique visitors over a slice inside one day** (the last 1 or 4 hours, by
  page, source, city …) are counted from raw rows: first-seen counts answer
  "since midnight", not "since 10:00". 12–62 ms cold here, against up to 30 ms
  at the design load.
- **High-cardinality rollups are big but not out of proportion.** Largest
  after 12 days: events by city at 15 minutes 9.5 M rows (and 8.9 M in its
  first/last-seen table), request-latency histograms by route per minute
  8.3 M, events by source per minute 7.1 M, sessions by city per minute 7.0 M,
  the two-dimension cube per hour 6.1 M, pages at 15 minutes 3.9 M, users at
  15 minutes 3.1 M: against 63.8 M events. No rollup exceeded 15% of the event
  count, so no top-N-plus-"other" guard was added: it would make the tail
  groups inexact, and `tools/verify.py` (0 of 246 disagreements on this
  database, also with `--live`) would no longer hold. The existing guard
  stands: a free-form property with more than 50,000 distinct values a day
  stops being rolled up and is answered from raw rows.
- **"Signed-in users" over time** with 60,000 users: 60–83 ms cold for the
  7-day chart (one distinct count per hour over 2.4 M rollup rows), 17–28 ms
  for 24 hours; refreshes come from the bucket cache. The number over a range
  stays cheap.
- **The first hour, at one-hour range**: charts use 20-second buckets, finer
  than the finest rollup, so they read the last hour's raw rows the first time.

Operations at this size:

| | measured |
| --- | --- |
| Start to first answer | 18.6 s, 22.7 s (4.1 M events today to load into the unique-visitor state); clean stop 0.5 s. At the design load: 2.2 s. After a crash, add the journal replay: 0.4–1.2 s for a few thousand rows in `tools/crashtest.py` |
| Rebuilding every rollup (`featherstat rebuild`, or automatically after an upgrade that changes the rollup layout) | 357 s. Before this round it ran in one transaction and **failed with out-of-memory at the 3 GB limit** half-way through; it now works one day at a time and restarts by itself if interrupted. For reference: 24.5 M events took 179 s, 41 M took 522 s, both in the old single transaction |
| A closed day receiving late events (import, backlog) | recounted from raw rows in 20–39 s per day, during which the writer does not flush (ingest is still acknowledged from the journal; answers lag by that long). At a few thousand events a day: 0.2–0.3 s |
| A late event for an earlier hour of today whose in-memory set was let go (more than two hours old) | that hour's rows are read back once: 26 s for six such hours in one batch here |
| Day close | first/last-seen tables for the day and a rewrite of the day's raw rows in clustered order; not measured separately at this size |

## Knobs

| setting | default | what it trades |
| --- | --- | --- |
| `FEATHERSTAT_THREADS` | 4 | DuckDB worker threads. More helps raw-row scans and big flushes; small rollup statements do not use them. Leave cores for the HTTP side and the writer |
| `FEATHERSTAT_MEMORY_MB` | 3072 | DuckDB's limit only. Raise it for databases past ~50 M events (rebuilds, day close, wide raw scans). The server's own state (above) is extra |
| `FEATHERSTAT_FLUSH_MS` | 500 | How soon rows show in answers when idle. Lower = fresher and more small transactions (a flush has a fixed cost of 40–60 ms: about 85 small statements); under load the writer runs back to back regardless |
| `FEATHERSTAT_ACK` | `durable` | `fast` answers before the fsync: a crash can lose the last milliseconds. Acks are 3–6 ms in durable mode at every rate measured, so there is little to gain |
| `FEATHERSTAT_QUERY_PARALLEL` | ¾ of the cores, 4–16 | Widgets answered at once. Lower = each widget faster, whole dashboard a little later (table above). `0` = no limit |
| `FEATHERSTAT_RETENTION`, `FEATHERSTAT_RAW_RETENTION_DAYS` | keep everything | Expire raw rows per dataset; rollups stay. The lever for disk, restart time and raw-scan time |
| `FEATHERSTAT_MAX_ROWS_PER_S`, `FEATHERSTAT_BEACON_RATE_IP`, `FEATHERSTAT_BEACON_RATE_SITE` | 50,000; 50:200; 2000:6000 | Protections. The first sits below the writer's limit on this machine on purpose |
| `FEATHERSTAT_WRITER_PROFILE=1` | off | Logs where each 20 flushes spent their time, statement by statement (slower; for diagnosis) |

## Before the answer is "more nodes"

There is no more-nodes answer in Featherstat. In order of effect:

1. **Expire raw rows you do not query** (logs after 14 days, requests after
   30). Dashboards are answered from rollups, which stay.
2. **Send fewer, better dimensions.** A property with tens of thousands of
   values a day is an identifier; it costs a rollup row per value and bucket
   until the 50,000-a-day guard turns its rollup off.
3. **Give the server memory**: 150–300 MB per million events a day for the
   unique-visitor state, a few kB per visitor active in the last half hour,
   plus `FEATHERSTAT_MEMORY_MB`.
4. **A faster disk** shortens acks (one fsync per group of requests) and
   checkpoints; more cores help raw-row questions and many open dashboards.
5. **Split by purpose**: one instance for product analytics, one for service
   observability, each with its own file. They share nothing, so this is two
   single nodes, not a cluster.

Past roughly 10 million events a day on a machine like this one, the first
thing to hurt is not ingest but the raw-row questions and the nightly and
restart work that is proportional to a day's events.

## Reproducing

    tools/bench.sh                         # design-load answer times (data/bench.duckdb; `tools/bench.sh seed` creates it)
    tools/bench-boards.py --debug          # whole dashboards, cold and on refresh
    tools/bench-overhead.py                # access control / alerts per query
    tools/loadtest.py --start --rates 5000,10000,20000,40000 --step 30 --procs 5 --no-stop
    tools/loadtest.py --start --mix beacons --rates 1000,2000,4000,8000,12000 --step 20 --procs 6
    tools/loadtest.py --start --rates 2000,2000,2000,2000 --step 75 --procs 3 --no-stop --restart
    tools/loadtest.py --url http://127.0.0.1:7764 --pid <pid> --rates 150 --step 70 --procs 2 --paths 4000 --cities 3000 --users 60000
    tools/verify.py --url <server> [--live] ; tools/verify.py --url <server> --backdated ; tools/stress.py --url <server>
    tools/crashtest.py

Record `uptime` with whatever you measure.
