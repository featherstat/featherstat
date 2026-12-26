# Performance

Every widget in Featherstat shows how long the server took to answer it. This
page shows the same number over a fixed set of 2,094 questions, measured on
2026-12-26. The raw figures are in [performance.json](performance.json).

**The machine.** An Apple M3 Pro laptop with 11 cores and 18 GB of memory. It was
busy with other work: the load average was about 14. How much that
matters is under [while data arrives](#while-data-arrives).

**The data.** 30 days at one million events a day, made by `featherstat seed`:
24,222,866 events, 3,529,002 sessions, 36,702,284 requests, 5,081,758 log lines
and 9,143,460 metric samples, in one 3.1 GB file.

**Not in these numbers.** No new data was arriving during this run.

<!-- chart:distribution -->

## Time to answer

Milliseconds, measured in the server.

<!-- perf:summary -->
| | answers | under 10 ms | p50 | p95 | p99 | slowest |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Dashboard questions** | 945 | 96.9% | 1.03 | 7.41 | 14.94 | 233.86 |
| first time asked | 315 | 92.1% | 3.64 | 12.02 | 16.27 | 233.86 |
| live refresh | 630 | 99.4% | 0.15 | 5.30 | 7.91 | 15.64 |
| **Ad-hoc questions** | 189 | 89.9% | 1.66 | 29.88 | 115.54 | 268.43 |
| first time asked | 63 | 73.0% | 4.25 | 74.02 | 129.06 | 268.43 |
| live refresh | 126 | 98.4% | 0.12 | 6.40 | 10.52 | 11.44 |
| **Built-in dashboards, all widgets at once** | 960 | 89.8% | 0.30 | 15.03 | 25.89 | 30.71 |
| first time asked | 320 | 69.4% | 7.24 | 23.23 | 29.30 | 30.71 |
| live refresh | 640 | 100.0% | 0.15 | 2.67 | 4.64 | 5.44 |
| **Everything** | 2,094 | 93.0% | 0.70 | 12.02 | 26.08 | 268.43 |
| first time asked | 698 | 79.9% | 5.01 | 21.55 | 62.73 | 268.43 |
| live refresh | 1,396 | 99.6% | 0.15 | 4.64 | 7.21 | 15.64 |
<!-- /perf -->

- **First time asked**: the question was not asked before, so nothing is in the
  bucket cache.
- **Live refresh**: the same question again, as an open dashboard asks it.
- **Dashboard questions**: counts, unique visitors, percentiles and top lists over
  prepared tables.
- **Ad-hoc questions**: things no prepared table can answer, so the raw rows are
  read.
- **Built-in dashboards**: every widget of a dashboard asked in one request. The
  widgets share the processor, so each one is slower.

146 of the 2,094 answers took 10 ms or more. None failed.

## By time range

<!-- perf:ranges -->
| time range | first time: under 10 ms | first time: p95 | live refresh: under 10 ms | live refresh: p95 |
| --- | ---: | ---: | ---: | ---: |
| 15m | 98.1% | 6.60 ms | 98.1% | 7.69 ms |
| 1h | 89.6% | 12.09 ms | 99.3% | 4.26 ms |
| 4h | 96.3% | 6.73 ms | 100.0% | 3.47 ms |
| 24h | 78.4% | 17.13 ms | 99.6% | 2.71 ms |
| 2d | 87.0% | 12.95 ms | 100.0% | 0.40 ms |
| 7d | 59.0% | 29.14 ms | 100.0% | 2.59 ms |
| 30d | 76.1% | 26.34 ms | 99.6% | 4.24 ms |
<!-- /perf -->

A longer range is slower the first time. 7 days is the weakest: only 59% of first
answers came back in under 10 ms.

## The slowest answers

<!-- perf:slowest -->
| ms | question | time range | asked |
| ---: | --- | --- | --- |
| 268.43 | visitors by city + browser | 30d | first time |
| 233.86 | visitors from the US on desktop | 30d | first time |
| 129.06 | log search: timeout | 30d | first time |
| 115.54 | median scroll depth by path | 30d | first time |
| 74.02 | visitors by city + browser | 7d | first time |
| 64.91 | visitors by city + browser | 2d | first time |
| 63.62 | p99 of slow search requests by host | 30d | first time |
| 62.73 | visitors from the US on desktop | 7d | first time |
| 56.04 | median scroll depth by path | 7d | first time |
| 40.48 | log search: timeout | 7d | first time |
| 35.48 | visitors by city + browser | 24h | first time |
| 30.71 | product / Engagement by page | 7d | first time |
<!-- /perf -->

All of these read raw rows, or combine dimensions that no prepared table holds
together. [How the answers stay fast](HOW-IT-IS-FAST.md) explains which questions
those are.

## Seen from the client

The time above is inside the server. This is the whole request, from a client on
the same machine. For built-in dashboards, one request is the whole dashboard.

<!-- perf:roundtrip -->
| | round trip under 10 ms | round trip p95 |
| --- | ---: | ---: |
| Dashboard questions | 96.2% | 8.84 ms |
| Ad-hoc questions (no prepared table) | 88.9% | 30.39 ms |
| Built-in dashboards, all widgets at once | 68.0% | 31.52 ms |
| Everything | 82.6% | 29.41 ms |
<!-- /perf -->

## While data arrives

When nothing changes, a live refresh is answered from memory. When events arrive,
the newest part has to be read again, and the writer uses the processor too. So we
asked the same questions on a copy of the same database, in turns: without new
data, at about 12 events a second (10 to 13), at 200, and again, three times. `tools/loadtest.py`
sent the events, with requests, logs and metrics (about 38 and 626 rows a second in
all). The load average of the laptop was 9 to 19.

<!-- perf:traffic -->
| dashboard questions, 3 runs each | no data arriving | about 12 events a second | 200 events a second |
| --- | ---: | ---: | ---: |
| all: under 10 ms | 87.7 to 98.9% | 87.5 to 97.9% | 92.2 to 97.8% |
| all: p95 | 5.50 to 13.97 ms | 6.79 to 14.64 ms | 5.48 to 13.39 ms |
| first time: under 10 ms | 68.3 to 97.5% | 78.4 to 96.2% | 96.5 to 97.1% |
| live refresh: under 10 ms | 94.2 to 99.7% | 90.6 to 98.5% | 90.8 to 98.0% |
| live refresh: p50 | 0.08 to 0.48 ms | 1.89 to 2.46 ms | 1.74 to 2.53 ms |
| live refresh: p95 | 3.19 to 10.48 ms | 6.32 to 13.53 ms | 5.21 to 14.18 ms |
<!-- /perf -->

12 events a second is about a million a day. A typical refresh then takes about 2 ms
instead of 0.1 to 0.5. What costs as much is other work on the same processor: the lowest
figures without data and at 12 events a second are from the third round, when the load
average rose to 19. During heavy ingest it goes further down: in an earlier test, 64% to 85% of widgets stayed under 10 ms at 5,000 events a second,
and 35% to 43% at 20,000 ([CAPACITY.md](CAPACITY.md#ingest)).

## Nothing acknowledged is lost

`tools/crashtest.py` sends events and kills the server with `kill -9` while they
arrive, then starts it again and counts. On 2026-12-26, after 6 kills and 1 clean
restart:

| | |
| --- | ---: |
| events the server had acknowledged | 79,460 |
| lost | 0 |
| stored twice | 0 |
| time to start again | 0.4 to 0.8 s |

An acknowledged event is one that was answered with `202`. This covers a killed
process. It does not cover a dead disk: for that you need
[backups](OPERATIONS.md#durability-and-backups).

## Taking data in

These figures are from an earlier run and were not measured again on 2026-12-26.
Same laptop, load average between 3 and 25 depending on the run. "Acknowledged"
means written to the journal and flushed to disk.

| events per second | acknowledged in, p50 | p99 | result |
| ---: | ---: | ---: | --- |
| 5,000 | 3.6 ms | 8.0 ms | keeps up |
| 10,000 | 4.2 ms | 11.9 ms | keeps up |
| 20,000 | 4.9 ms | 31.4 ms | keeps up (98% accepted in the busiest run) |
| 40,000 | 6.1 ms | 57.1 ms | falls behind |

20,000 events a second came with requests, logs and metrics: 62,000 rows a second.
That is a short peak. What limits one server is the volume of a whole day: about
one million events a day is comfortable. [CAPACITY.md](CAPACITY.md) has the
details, including memory and disk.

## Tests

On 2026-12-26 all of these passed.

| tests | count | command |
| --- | ---: | --- |
| unit tests | 131 | `cargo test` |
| projects, sources, keys, export and import | 261 | `tools/projecttest.py --port 7771 --dir /tmp/fs-projecttest` |
| every route with every role and key | 949 | `tools/authtest.py` |

## Repeat it

Build first: `cargo build --release`. The database needs about 4 GB of disk, and
making it took 6 minutes here.

```sh
# answer times: makes data/bench.duckdb, starts a server on port 7701, measures, stops it
tools/bench.sh seed
tools/bench.sh                      # again, on the same database

# crash safety
tools/crashtest.py --rounds 6

# taking data in
tools/loadtest.py --start --rates 5000,10000,20000,40000 --step 30 --procs 5 --no-stop

# while data arrives: three terminals
./target/release/featherstat --db data/bench.duckdb serve --demo --port 7701
tools/loadtest.py --url http://127.0.0.1:7701 --rates 12 --step 60 --procs 1
./target/release/featherstat bench --url http://127.0.0.1:7701 --out data/traffic.json
```

`node tools/perf-docs.mjs --bench data/bench.json` turns a result into the JSON and
the tables on this page.
