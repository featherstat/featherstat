# Featherstat in one image: the server with the dashboard and the browser
# tracker inside the binary, and the DuckDB library it links to.
#
#   docker build -t featherstat .
#   docker run -p 7700:7700 -v featherstat-data:/data -e FEATHERSTAT_SETUP_TOKEN=choose-one featherstat
#
# then open http://localhost:7700 and create the first admin with that token.
# docker-compose.yml has the same with a healthcheck and the main settings.
# linux/amd64 and linux/arm64 (DuckDB publishes prebuilt libraries for glibc on both).
# Needs BuildKit (the default builder since Docker 23) for the cache mounts.

FROM node:22-slim AS web
WORKDIR /app/web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY web/ ./
RUN npm run build

FROM rust:1-slim-bookworm AS build
# aws-lc (TLS for SMTP and outgoing HTTPS) is compiled from C
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential cmake pkg-config \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY tracker/dist ./tracker/dist
COPY --from=web /app/web/dist ./web/dist
# Limit parallel rustc jobs on a small builder: --build-arg CARGO_BUILD_JOBS=2
# (cargo reads the variable itself, and refuses an empty one)
ARG CARGO_BUILD_JOBS=default
# The duckdb crate's build script downloads the prebuilt libduckdb for this
# platform into target/duckdb-download/. The binary looks for it in ./lib next
# to itself (an rpath of $ORIGIN/lib, set in build.rs), so that is where it goes.
# Its static symbol table (a third of its 100 MB) is not needed to run it.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target,sharing=locked \
    cargo build --release --locked --features embed-ui \
 && mkdir -p /out/lib \
 && cp target/release/featherstat /out/ \
 && cp "$(ls -t target/duckdb-download/*/*/libduckdb.so | head -1)" /out/lib/ \
 && strip --strip-debug /out/featherstat \
 && strip --strip-unneeded /out/lib/libduckdb.so \
 && /out/featherstat --version

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libstdc++6 \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin featherstat \
 && mkdir -p /data && chown featherstat:featherstat /data
COPY --from=build /out/ /opt/featherstat/
ENV PATH=/opt/featherstat:$PATH \
    FEATHERSTAT_DB=/data/featherstat.duckdb \
    FEATHERSTAT_BIND=0.0.0.0 \
    FEATHERSTAT_PORT=7700
USER featherstat
WORKDIR /data
VOLUME /data
EXPOSE 7700
# no curl in the image: ask /api/health over a bash TCP socket
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/${FEATHERSTAT_PORT:-7700} && printf 'GET /api/health HTTP/1.0\\r\\nHost: localhost\\r\\n\\r\\n' >&3 && grep -q '\"ok\":true' <&3"]
STOPSIGNAL SIGTERM
CMD ["featherstat", "serve"]
