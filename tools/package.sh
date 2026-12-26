#!/usr/bin/env bash
# Build a release archive for the machine this runs on:
#
#   dist/featherstat-<version>-<target>.tar.gz
#     featherstat/featherstat            the server, with the dashboard and tracker inside
#     featherstat/lib/libduckdb.{so,dylib}   the DuckDB library (found through an rpath of <binary dir>/lib)
#     featherstat/deploy/                systemd unit, env example, Caddyfile
#     featherstat/README.md, CHANGELOG.md
#
# Needs a Rust toolchain and Node 22. Unpack anywhere and run ./featherstat/featherstat serve
set -euo pipefail
cd "$(dirname "$0")/.."

if [ ! -f web/dist/index.html ] || [ "${1:-}" = "--rebuild-web" ]; then
  (cd web && npm ci && npm run build)
fi
cargo build --release --locked --features embed-ui

bin=target/release/featherstat
version=$("$bin" -V | awk '{print $2}')
target=$("$bin" --version | awk '/^target:/ {print $2}')
case "$target" in
  *apple*) libname=libduckdb.dylib ;;
  *) libname=libduckdb.so ;;
esac
lib=$(ls -t target/duckdb-download/"$target"/*/"$libname" 2>/dev/null | head -1 || true)
[ -n "$lib" ] || { echo "package: no $libname under target/duckdb-download/$target" >&2; exit 1; }

name="featherstat-$version-$target"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/featherstat/lib"
cp "$bin" "$stage/featherstat/"
cp "$lib" "$stage/featherstat/lib/"
cp -R deploy "$stage/featherstat/"
cp README.md CHANGELOG.md "$stage/featherstat/"
[ -f LICENSE ] && cp LICENSE "$stage/featherstat/"

mkdir -p dist
tar -C "$stage" -czf "dist/$name.tar.gz" featherstat
(cd dist && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
ls -l "dist/$name.tar.gz"
echo "unpack it and run: ./featherstat/featherstat serve"
