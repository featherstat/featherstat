#!/bin/sh
# Rebuild and restart the development server on data/dev.duckdb.
#   tools/dev.sh          build + restart
#   tools/dev.sh stop     stop it
cd "$(dirname "$0")/.." || exit 1
DB="${FEATHERSTAT_DB:-data/dev.duckdb}"
if [ -f data/dev.pid ]; then
  PID="$(cat data/dev.pid)"
  kill -INT "$PID" 2>/dev/null
  i=0
  while kill -0 "$PID" 2>/dev/null && [ $i -lt 100 ]; do sleep 0.1; i=$((i + 1)); done
  rm -f data/dev.pid
fi
[ "$1" = "stop" ] && exit 0
. "$HOME/.cargo/env"
cargo build --release 2>&1 | grep -E "^(error|warning: unused)" -A 12
[ -x target/release/featherstat ] || exit 1
mkdir -p data
# --demo: open to this machine without sign-in or ingest key (what the simulator needs).
# For a server with accounts, start it yourself without --demo (docs/PROJECTS.md).
FEATHERSTAT_DB="$DB" nohup ./target/release/featherstat serve --demo >data/dev.log 2>&1 &
echo $! >data/dev.pid
i=0
until curl -sf localhost:7700/api/health >/dev/null || [ $i -ge 100 ]; do sleep 0.1; i=$((i + 1)); done
tail -2 data/dev.log
