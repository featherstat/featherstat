# How the answers stay fast

Measured, not assumed: [`tools/bench.sh`](../tools/bench.sh) asks every kind of widget question
over every time range, cold and as a live dashboard would refresh them, and
reports how many answers came back in under 10 ms. Every widget shows the time
its last answer took, and the Performance page shows the running distribution.

- **Rollups.** Each flush also aggregates the new rows into small per-minute
  tables, one per dimension people group and filter by; a job folds closed
  buckets into 15-minute, hour and day tables. A question is answered from the
  coarsest buckets that fit its range, reading the in-progress buckets from
  the finer levels, so results are always complete and up to the second.
- **Exact unique visitors without scanning.** Every stored row counts the
  visitors first seen in its minute, quarter-hour, hour and day (set at ingest
  from in-memory seen-sets). Those counts add up within a bucket, and because
  visitor ids rotate at midnight, whole days add up across days. Partial days
  use per-day first/last-seen tables. No sketches, no approximation.
- **Percentiles from histograms.** Latency percentiles come from 5%-wide
  log-scale histogram buckets that roll up like everything else.
- **A bucket cache for live dashboards.** Time-series answers are remembered
  per bucket; buckets older than a minute never change, so a dashboard that
  refreshes every second only asks the database for the last bucket.
- **Raw rows as the fallback.** Anything a rollup cannot answer (a filter on
  a free-form property, a group-by on two unrelated dimensions) scans raw
  rows, which are stored in time order so only the range asked for is read.
  These are the questions that can take longer than 10 ms on long ranges.

[`tools/verify.py`](../tools/verify.py) re-asks a spread of questions with the fast paths switched
off and checks the answers match.

## How much one node takes

This is measured in [CAPACITY.md](CAPACITY.md)
([`tools/loadtest.py`](../tools/loadtest.py), [`tools/bench-boards.py`](../tools/bench-boards.py)). In short, from an earlier run on an 11-core laptop at a load average
of about 5 (the [newest runs](PERFORMANCE.md) measured 87.5% to 98.9%, depending on what else the machine did): at a million events a day, 99.5% of dashboard
questions come back in under 10 ms and a whole built-in dashboard loads cold in
13–26 ms; ingest is acknowledged in 3–6 ms and the write path keeps up with
20,000 events a second; at 64 million events in 12 days with ten times the
vocabulary, 96% of dashboard questions are still under 10 ms (88% the first
time they are asked) while questions that scan raw rows take 50–700 ms over a
week. What limits a node is the volume of a day (memory for the
unique-visitor state, disk, and the raw-row questions), not the ingest rate.
