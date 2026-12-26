#!/bin/sh
# Start a server on the benchmark database (port 7701), run `featherstat bench`
# against it, and stop it again.
#   tools/bench.sh            run the benchmark on data/bench.duckdb
#   tools/bench.sh seed       (re)create data/bench.duckdb first: 30 days at 1M events/day
#   tools/bench.sh up|down    just start / stop the benchmark server
cd "$(dirname "$0")/.." || exit 1
DB=data/bench.duckdb
PORT=7701
BIN=./target/release/featherstat
stop() {
  if [ -f data/bench.pid ]; then
    PID="$(cat data/bench.pid)"
    kill -INT "$PID" 2>/dev/null
    i=0
    while kill -0 "$PID" 2>/dev/null && [ $i -lt 200 ]; do sleep 0.1; i=$((i + 1)); done
    rm -f data/bench.pid
  fi
}
start() {
  FEATHERSTAT_DB="$DB" FEATHERSTAT_PORT="$PORT" nohup "$BIN" serve --demo >data/bench.log 2>&1 &
  echo $! >data/bench.pid
  i=0
  until curl -sf "localhost:$PORT/api/health" >/dev/null || [ $i -ge 600 ]; do sleep 0.1; i=$((i + 1)); done
  # a changed rollup layout is rebuilt in the background on start: wait for it
  while curl -sf "localhost:$PORT/api/health" | grep -q '"rebuilding":true'; do sleep 2; done
}
case "$1" in
  down) stop; exit 0 ;;
  up) stop; start; tail -1 data/bench.log; exit 0 ;;
  seed)
    stop
    "$BIN" --db "$DB" seed --days "${DAYS:-30}" --events-per-day "${EVENTS_PER_DAY:-1000000}" --reset 2>&1 | grep -vE "seeded day|rebuilding"
    ;;
esac
stop
start
"$BIN" bench --url "http://localhost:$PORT" --rounds "${ROUNDS:-2}" --out "${OUT:-data/bench.json}"
[ -n "$KEEP" ] || stop
