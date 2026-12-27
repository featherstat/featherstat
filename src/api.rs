//! HTTP + WebSocket surface (docs/API.md).

use crate::app::{now_ms, App};
use crate::db::{quote, V};
use crate::filter::{self, Expr};
use crate::ingest::{Client, Row, CHECKS, EVENTS, LOGS, METRICS, REQUESTS};
use crate::query::plan::{self, Agg, Ctx, Series, Shape};
use crate::query::{self, BatchReq};
use crate::schema::*;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value as J};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

/// The server's state, put on the request by `auth::gate`.
pub struct St(pub Arc<App>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for St {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut axum::http::request::Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<crate::auth::TheApp>().map(|o| St(o.0.clone())).ok_or_else(|| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "no server state".into()))
    }
}

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(StatusCode::BAD_REQUEST, format!("{:#}", e.into()))
    }
}
pub type Res = Result<Json<J>, ApiError>;

pub fn ms_since(t: Instant) -> J {
    crate::db::num((t.elapsed().as_secs_f64() * 1_000_000.0).round() / 1000.0)
}

/// Run blocking database work off the async threads.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Result<T, ApiError> {
    Ok(tokio::task::spawn_blocking(f).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??)
}

pub fn router(app: Arc<App>) -> Router {
    let api = Router::new()
        .route("/api/schema", get(schema))
        .route("/api/values", get(values))
        .route("/api/query", post(run_query))
        .route("/api/rows", post(rows))
        .route("/api/sql", post(sql))
        .route("/api/funnel", post(crate::analysis::funnel))
        .route("/api/retention", post(crate::analysis::retention))
        .route("/api/flow", post(crate::analysis::flow))
        .route("/api/sessions", get(crate::analysis::sessions))
        .route("/api/sessions/{id}/events", get(crate::analysis::session_events))
        .route("/api/traces", get(crate::traces::list))
        .route("/api/traces/{id}", get(crate::traces::detail))
        .route("/api/dashboards", get(crate::meta::list_dashboards).post(crate::meta::create_dashboard))
        .route("/api/dashboards/{id}", get(crate::meta::get_dashboard).put(crate::meta::put_dashboard).delete(crate::meta::delete_dashboard))
        .route("/api/monitors", get(crate::monitors::list).post(crate::monitors::create))
        .route("/api/monitors/{id}", axum::routing::put(crate::monitors::update).delete(crate::monitors::remove))
        .route("/api/alerts", get(crate::alerts::list).post(crate::alerts::create))
        .route("/api/alerts/state", get(crate::alerts::state))
        .route("/api/alerts/summary", get(crate::alerts::summary))
        .route("/api/alerts/history", get(crate::alerts::history))
        .route("/api/alerts/preview", post(crate::alerts::preview))
        .route("/api/alerts/{id}", get(crate::alerts::get).put(crate::alerts::update).delete(crate::alerts::remove))
        .route("/api/alerts/{id}/mute", post(crate::alerts::mute))
        .route("/api/alerts/{id}/unmute", post(crate::alerts::unmute))
        .route("/api/channels", get(crate::notify::list).post(crate::notify::create))
        .route("/api/channels/{id}", axum::routing::put(crate::notify::update).delete(crate::notify::remove))
        .route("/api/channels/{id}/test", post(crate::notify::test))
        // insights: explain a change, impact, the feed of unusual things (insights.rs)
        .route("/api/insights/explain", post(crate::insights::explain_handler))
        .route("/api/insights/impact", post(crate::insights::impact::impact_handler))
        .route("/api/insights/examples", get(crate::insights::feed::examples))
        .route("/api/insights/findings", get(crate::insights::feed::list))
        .route("/api/insights/findings/{id}", get(crate::insights::feed::detail))
        .route("/api/insights/findings/{id}/dismiss", post(crate::insights::feed::dismiss))
        .route("/api/insights/findings/{id}/alert", get(crate::insights::feed::as_alert))
        .route("/api/insights/settings", get(crate::insights::feed::get_settings).put(crate::insights::feed::put_settings))
        .route("/api/insights/scan", post(crate::insights::feed::scan_now))
        .route("/api/live", get(live_ws))
        .route("/api/perf", get(perf).delete(perf_reset))
        .route("/api/admin/rebuild", post(rebuild))
        .route("/api/admin/backup", post(crate::backup::handler))
        .route("/api/admin/clear-cache", post(clear_cache))
        // ingest protection and privacy (protect.rs, privacy.rs)
        .route("/api/admin/sites", get(crate::protect::list_sites).post(crate::protect::create_site))
        .route("/api/admin/sites/{id}", get(crate::protect::get_site).put(crate::protect::put_site).delete(crate::protect::delete_site))
        .route("/api/admin/settings", get(crate::protect::get_settings).put(crate::protect::put_settings))
        .route("/api/admin/ingest-stats", get(crate::protect::ingest_stats))
        .route("/api/admin/scrub/test", post(crate::protect::scrub_test))
        .route("/api/admin/privacy/export", post(crate::privacy::export))
        .route("/api/admin/privacy/erase", post(crate::privacy::erase_handler))
        .route("/api/admin/privacy/erasures", get(crate::privacy::erasures))
        .route("/api/admin/retention", get(crate::privacy::retention))
        .route("/api/admin/retention/run", post(crate::privacy::retention_run));
    let open = Router::new()
        .route("/e", post(beacon).options(preflight))
        .route("/t.js", get(tracker_js))
        .route("/api/ingest/{kind}", post(ingest).options(preflight).layer(axum::extract::DefaultBodyLimit::max(32 << 20)))
        .route("/api/health", get(health));
    let web_dir = app.cfg.web_dir.clone();
    let index = format!("{web_dir}/index.html");
    let statics = tower_http::services::ServeDir::new(&web_dir).fallback(tower_http::services::ServeFile::new(index));
    let router = Router::new()
        .merge(api)
        .merge(open)
        .merge(crate::otlp::routes())
        .merge(crate::accounts::routes())
        .merge(crate::projects::routes());
    // the dashboard: from the directory when it is there, else from the binary (--features embed-ui)
    let router = if crate::webui::use_embedded(&web_dir) { router.fallback(crate::webui::serve) } else { router.fallback_service(statics) };
    router
        // every route, and the fallback, goes through the gate: who may call what is auth::POLICY
        .layer(middleware::from_fn_with_state(app.clone(), crate::auth::gate))
        .layer(middleware::from_fn_with_state(app.clone(), crate::cluster::gate))
        .layer(tower_http::compression::CompressionLayer::new())
        .with_state(app)
}

// --------------------------------------------------------------------- schema

fn type_name(t: FType) -> &'static str {
    match t {
        FType::Str => "string",
        FType::Num => "number",
        FType::Id => "id",
        FType::Text => "text",
        FType::Json => "json",
    }
}

async fn schema() -> Json<J> {
    let datasets: Vec<J> = DATASETS
        .iter()
        .filter(|d| d.view_sql.is_none())
        .map(|d| {
            json!({
                "name": d.name,
                "label": d.label,
                "description": d.description,
                "default_uniq": d.default_uniq,
                "text_field": d.text_field,
                "json_field": d.json_field,
                "fields": d.fields.iter().filter(|f| f.ty != FType::Json && f.name != "end_ts").map(|f| json!({
                    "name": f.name,
                    "type": type_name(f.ty),
                    "role": if f.ty == FType::Id { "id" } else if f.measure { "measure" } else { "dimension" },
                    "label": f.label,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    // `scope`: how a request is limited to a project / source (docs/PROJECTS.md); the
    // filter language also takes `project:` for `site:`
    Json(json!({"datasets": datasets, "aggs": AGGS, "scope": {"project_field": "site", "source_field": "origin", "project_alias": "project", "params": ["project", "source"]}}))
}

#[derive(Deserialize)]
struct ValuesQ {
    dataset: String,
    field: String,
    q: Option<String>,
    from: Option<f64>,
    to: Option<f64>,
    limit: Option<usize>,
}

async fn values(St(app): St, scope: crate::projects::Scope, Query(q): Query<ValuesQ>) -> Res {
    let t0 = Instant::now();
    let out = blocking(move || {
        let ds_idx = DATASETS.iter().position(|d| d.name == q.dataset).ok_or_else(|| anyhow::anyhow!("unknown dataset"))?;
        let ds = &DATASETS[ds_idx];
        let now = now_ms();
        let to = q.to.map(|x| x as Ms).unwrap_or(now);
        let from = q.from.map(|x| x as Ms).unwrap_or(to - 7 * DAY);
        let limit = q.limit.unwrap_or(20).clamp(1, 200);
        let needle = q.q.unwrap_or_default();
        if Some(q.field.as_str()) == ds.json_field {
            let j = &q.field;
            let t = app.db.read(&format!(
                "SELECT k, count(*) AS n FROM (SELECT unnest(json_keys({j})) AS k FROM (SELECT {j} FROM {} WHERE ts >= {from} AND ts < {to} AND {j} IS NOT NULL AND {} ORDER BY ts DESC LIMIT 20000)) WHERE contains(lower(k), {}) GROUP BY 1 ORDER BY 2 DESC LIMIT {limit}",
                ds.name,
                scope.sql(ds),
                quote(&needle.to_lowercase())
            ))?;
            return Ok(t.rows.iter().map(|r| json!({"value": r[0].key(), "count": r[1].json()})).collect::<Vec<_>>());
        }
        let field = if q.field == "project" { "site".to_string() } else { q.field.clone() };
        let f = if needle.is_empty() { Expr::True } else { Expr::Like(field.clone(), format!("*{needle}*")) };
        let f = filter::and(f, scope.expr(ds));
        let s = Series { ds, ds_idx, agg: Agg::Count, field: None, filter: f, filter_key: String::new() };
        let groups = vec![field];
        let wm = app.wm.read();
        let p = plan::plan(&s, &Shape { groups: &groups, bucket: None, from, to, order: Some((true, limit)) }, None, &Ctx { off: app.off, wm: *wm, now, raw_only: false, app: app.uid })?;
        let t = app.db.read(&p.sql)?;
        Ok(t.rows.iter().filter(|r| !matches!(r[0], V::Null)).map(|r| json!({"value": r[0].key(), "count": r[1].json()})).collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(json!({"values": out, "ms": ms_since(t0)})))
}

async fn run_query(St(app): St, scope: crate::projects::Scope, Json(mut req): Json<BatchReq>) -> Res {
    req.scope = scope;
    Ok(Json(query::batch(app, req).await?))
}

// ----------------------------------------------------------------------- rows

#[derive(Deserialize)]
struct RowsReq {
    dataset: String,
    from: f64,
    to: f64,
    filter: Option<String>,
    limit: Option<usize>,
    before: Option<String>,
    columns: Option<Vec<String>>,
}

async fn rows(St(app): St, scope: crate::projects::Scope, Json(q): Json<RowsReq>) -> Res {
    let t0 = Instant::now();
    let out = blocking(move || {
        let ds = dataset(&q.dataset).ok_or_else(|| anyhow::anyhow!("unknown dataset"))?;
        let limit = q.limit.unwrap_or(100).clamp(1, 1000);
        let f = filter::and(filter::parse(q.filter.as_deref().unwrap_or(""))?, scope.expr(ds)).sql(ds)?;
        let fields: Vec<&Field> = match &q.columns {
            Some(c) if !c.is_empty() => c.iter().filter(|c| c.as_str() != "ts").map(|c| ds.field(c).ok_or_else(|| anyhow::anyhow!("unknown column {c}"))).collect::<anyhow::Result<_>>()?,
            _ => ds.fields.iter().collect(),
        };
        let mut sel: Vec<String> = fields.iter().map(|f| if f.ty == FType::Id && f.name != "end_ts" { format!("CAST({} AS VARCHAR)", f.name) } else { f.name.to_string() }).collect();
        sel.insert(0, "ts".into());
        // nothing is newer than now: start the newest-first search there, not at a far-future `to`
        let (from, mut to) = (q.from as Ms, (q.to as Ms).min(now_ms() + 5 * MIN));
        let mut cursor = String::new();
        if let Some(b) = q.before.as_deref().and_then(|b| b.split_once(':')) {
            let (bts, brow): (Ms, i64) = (b.0.parse()?, b.1.parse()?);
            to = to.min(bts + 1);
            cursor = format!(" AND (ts < {bts} OR rowid < {brow})");
        }
        // newest-first: look at a small recent window before scanning the whole range
        let mut span = HOUR;
        let table = loop {
            let lo = if to - span <= from { from } else { to - span };
            let t = app.db.read(&format!(
                "SELECT {}, rowid FROM {} WHERE ts >= {lo} AND ts < {to} AND {f}{cursor} ORDER BY ts DESC, rowid DESC LIMIT {}",
                sel.join(", "),
                ds.name,
                limit + 1
            ))?;
            if t.rows.len() > limit || lo == from {
                break t;
            }
            span *= 12;
        };
        let more = table.rows.len() > limit;
        let nf = fields.len();
        let mut next = J::Null;
        let rows: Vec<J> = table
            .rows
            .iter()
            .take(limit)
            .enumerate()
            .map(|(i, r)| {
                if more && i == limit - 1 {
                    next = J::String(format!("{}:{}", r[0].key(), r[nf + 1].key()));
                }
                let mut out = Vec::with_capacity(nf + 1);
                out.push(r[0].json());
                for (f, v) in fields.iter().zip(&r[1..=nf]) {
                    out.push(match (f.ty, v) {
                        (FType::Json, V::S(s)) => serde_json::from_str(s).unwrap_or(J::Null),
                        (FType::Json, _) => J::Object(Default::default()),
                        (_, v) => v.json(),
                    });
                }
                J::Array(out)
            })
            .collect();
        let mut columns = vec!["ts".to_string()];
        columns.extend(fields.iter().map(|f| f.name.to_string()));
        Ok(json!({"columns": columns, "rows": rows, "next": next}))
    })
    .await?;
    let mut out = out;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

// ------------------------------------------------------------------------ sql

#[derive(Deserialize)]
struct SqlReq {
    sql: String,
    from: Option<f64>,
    to: Option<f64>,
    limit: Option<usize>,
}

fn friendly_type(t: &str) -> String {
    let base = t.split('(').next().unwrap_or(t);
    match base {
        "Utf8" | "LargeUtf8" | "Utf8View" => "VARCHAR",
        "Int64" => "BIGINT",
        "Int32" => "INTEGER",
        "Int16" => "SMALLINT",
        "Int8" => "TINYINT",
        "UInt64" => "UBIGINT",
        "UInt32" => "UINTEGER",
        "Float64" => "DOUBLE",
        "Float32" => "FLOAT",
        "Boolean" => "BOOLEAN",
        "Decimal128" | "Decimal256" => "DECIMAL",
        "Timestamp" => "TIMESTAMP",
        "Date32" => "DATE",
        "List" | "LargeList" => "LIST",
        "Struct" => "STRUCT",
        other => other,
    }
    .to_string()
}

async fn sql(St(app): St, scope: crate::projects::Scope, Json(q): Json<SqlReq>) -> Res {
    let t0 = Instant::now();
    let out = blocking(move || {
        let mut text = q.sql.trim().trim_end_matches(';').trim().to_string();
        if let Some(f) = q.from {
            text = text.replace("$from", &(f as Ms).to_string());
        }
        if let Some(t) = q.to {
            text = text.replace("$to", &(t as Ms).to_string());
        }
        // `$project` / `$source`: the scope of the request as SQL string literals (the stored
        // values of `site` / `origin`), or NULL when the request has none — so
        // `WHERE ($project IS NULL OR site = $project)` follows the project picker
        text = text.replace("$project", &scope.project.as_deref().map(quote).unwrap_or_else(|| "NULL".into())).replace("$source", &scope.source.as_deref().map(quote).unwrap_or_else(|| "NULL".into()));
        let limit = q.limit.unwrap_or(5000).clamp(1, 50_000);
        let (explain, inner) = crate::sqlguard::explained(&text);
        // the exact text that runs, after everything has been filled in
        if let Err(why) = crate::sqlguard::check(&app.db, inner) {
            return Ok(Err(why));
        }
        let head = inner.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("").to_ascii_uppercase();
        let wrapped = if explain.is_empty() && !["DESCRIBE", "SHOW", "SUMMARIZE"].contains(&head.as_str()) { format!("SELECT * FROM (\n{inner}\n) LIMIT {}", limit + 1) } else { format!("{explain}{inner}") };
        let t = app.db.read(&wrapped)?;
        let truncated = t.rows.len() > limit;
        Ok(Ok(json!({
            "columns": t.columns.iter().zip(&t.types).map(|(n, ty)| json!({"name": n, "type": friendly_type(ty)})).collect::<Vec<_>>(),
            "rows": t.rows.iter().take(limit).map(|r| J::Array(r.iter().map(|v| v.json()).collect())).collect::<Vec<_>>(),
            "truncated": truncated,
        })))
    })
    .await?;
    let mut out = out.map_err(|why: String| ApiError(StatusCode::FORBIDDEN, why))?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

// ----------------------------------------------------------------------- misc

async fn health(St(app): St, axum::Extension(who): axum::Extension<crate::auth::Who>) -> Res {
    // a stranger learns that the server is up, and nothing about what it holds
    if !who.principal.as_ref().map(|p| p.role.is_some()).unwrap_or(false) {
        return Ok(Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION"), "rebuilding": app.rebuilding.load(std::sync::atomic::Ordering::SeqCst)})));
    }
    let a = app.clone();
    let rows = blocking(move || {
        let mut m = serde_json::Map::new();
        for ds in DATASETS.iter().filter(|d| d.view_sql.is_none()) {
            let t = a.db.read(&format!("SELECT count(*) FROM {}", ds.name))?;
            m.insert(ds.name.to_string(), t.rows[0][0].json());
        }
        Ok(m)
    })
    .await?;
    let db_bytes = std::fs::metadata(&app.db.path).map(|m| m.len()).unwrap_or(0);
    let (series, results) = app.cache.stats();
    Ok(Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "projects": app.projects.projects(false).len(),
        "uptime_s": app.started.elapsed().as_secs(),
        "rows": rows,
        "db_bytes": db_bytes,
        "ingested": app.ingested.load(std::sync::atomic::Ordering::Relaxed),
        "tz_offset_min": app.cfg.tz_offset_min,
        "watermarks": app.wm.read().to_vec(),
        "cache": {"series": series, "results": results},
        "journal": app.journal.json(),
        "writer": crate::ingest::writer_stats_json(&app),
        "backup": app.backup.json(),
        "cluster": app.cluster.as_ref().map(|c| c.json()),
        "ingest_protect": app.protect.health_json(),
        "rebuilding": app.rebuilding.load(std::sync::atomic::Ordering::SeqCst),
    })))
}

async fn perf(St(app): St) -> Json<J> {
    Json(app.perf.json())
}
async fn perf_reset(St(app): St) -> Json<J> {
    app.perf.reset();
    Json(json!({"ok": true}))
}
async fn clear_cache(St(app): St) -> Json<J> {
    app.bump_all();
    app.perf.reset();
    Json(json!({"ok": true}))
}
async fn rebuild(St(app): St) -> Json<J> {
    app.rebuilding.store(true, std::sync::atomic::Ordering::SeqCst);
    app.rebuild_requested.store(true, std::sync::atomic::Ordering::SeqCst);
    Json(json!({"ok": true, "note": "rollups are being rebuilt in the background"}))
}

// --------------------------------------------------------------------- ingest

const CORS: [(header::HeaderName, &str); 4] = [
    (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
    (header::ACCESS_CONTROL_ALLOW_METHODS, "POST, OPTIONS"),
    (header::ACCESS_CONTROL_ALLOW_HEADERS, "content-type, authorization, idempotency-key"),
    (header::ACCESS_CONTROL_MAX_AGE, "86400"),
];

async fn preflight() -> Response {
    (StatusCode::NO_CONTENT, CORS).into_response()
}

fn h<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
}

fn client(app: &App, headers: &HeaderMap, addr: SocketAddr) -> Client {
    // who the visitor is and where, as a proxy reports it — believed only from a trusted proxy
    let ip = app.trusted.client_ip(addr.ip(), |name| h(headers, name));
    let via = |name: &str| if app.trusted.contains(addr.ip()) { h(headers, name) } else { "" };
    Client {
        ip,
        ua: h(headers, "user-agent").to_string(),
        country: via("cf-ipcountry").to_ascii_uppercase(),
        region: via("cf-region").to_string(),
        city: via("cf-ipcity").to_string(),
        lat: via("cf-iplatitude").parse().ok(),
        lng: via("cf-iplongitude").parse().ok(),
        origin: h(headers, "origin").to_string(),
        referer: h(headers, "referer").to_string(),
        gpc: h(headers, "sec-gpc").trim() == "1",
        dnt: h(headers, "dnt").trim() == "1",
        machine: crate::protect::machine_header(headers),
    }
}

/// A refusal the sender should come back from: 429 (slow down) or 503 (try again), with `Retry-After`.
fn retry_later(status: StatusCode, secs: u64, error: &str) -> Response {
    let mut r = (status, CORS, Json(json!({"error": error, "retry_after_s": secs}))).into_response();
    if let Ok(v) = header::HeaderValue::from_str(&secs.to_string()) {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r
}

/// `POST /e`. In order: the per-address rate limit (before the body is even parsed), size
/// and shape, the site's rules (known site, allowed origin, opt-out signals), bots and
/// spam, the per-site rate and daily quota, the circuit breaker — and only then the journal.
/// A beacon that is dropped is still answered 202 (with `dropped` saying why, which helps
/// whoever is setting a site up); only rate limits answer 429, and only "could not be
/// stored right now" answers 503, which the tracker retries.
async fn beacon(St(app): St, axum::Extension(key): axum::Extension<crate::auth::KeyInfo>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    use crate::protect::Reason;
    let now = now_ms();
    let p = &app.protect;
    let cfg = p.settings();
    let c = client(&app, &headers, addr);
    if let Err(wait) = p.ip_limit.take(crate::protect::ip_key(&c.ip), cfg.ingest.beacon_ip_rate, cfg.ingest.beacon_ip_burst, 1.0, now) {
        p.stats.drop("(not read)", Reason::RateIp);
        return retry_later(StatusCode::TOO_MANY_REQUESTS, wait, "too many beacons from this address");
    }
    let dropped = |site: &str, why: Reason| {
        p.stats.drop(site, why);
        (StatusCode::ACCEPTED, CORS, Json(json!({"accepted": 0, "dropped": why.name()}))).into_response()
    };
    if body.len() > 16_384 {
        return dropped("(not read)", Reason::TooLarge);
    }
    let Ok(mut b) = serde_json::from_slice::<J>(&body) else { return dropped("(not read)", Reason::Malformed) };
    // a key with a project writes that project, whatever the page says
    if let (Some(site), Some(o)) = (&key.site, b.as_object_mut()) {
        o.insert("s".into(), json!(site));
    }
    let site: String = match b.get("s").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.chars().take(64).collect(),
        _ => "default".into(),
    };
    let mut row = match app.event_from_beacon(&b, &c, now) {
        Ok(r) => r,
        Err(why) => return dropped(&site, why),
    };
    // a website source may say which pages are its own
    if !key.domains.is_empty() && !crate::protect::domains_ok(&key.domains, row.s(crate::ingest::ev::HOSTNAME), &c.origin, &c.referer) {
        return dropped(&site, Reason::Origin);
    }
    app.stamp_rows(EVENTS, std::slice::from_mut(&mut row), &key, None);
    let sites = p.sites();
    let known = sites.get(&site);
    let rate = known.and_then(|s| s.beacon_rate).unwrap_or(cfg.ingest.beacon_site_rate);
    let burst = known.and_then(|s| s.beacon_burst).unwrap_or(if known.and_then(|s| s.beacon_rate).is_some() { rate * 4.0 } else { cfg.ingest.beacon_site_burst });
    if let Err(wait) = p.site_limit.take(xxhash_rust::xxh3::xxh3_64(site.as_bytes()), rate, burst, 1.0, now) {
        p.stats.drop(&site, Reason::RateSite);
        return retry_later(StatusCode::TOO_MANY_REQUESTS, wait, "too many beacons for this site");
    }
    if let Some(s) = known {
        if !p.quota_take(&app, s, 1, now) {
            p.stats.drop(&site, Reason::Quota);
            let midnight = floor_to(now, DAY, app.off) + DAY;
            return retry_later(StatusCode::TOO_MANY_REQUESTS, ((midnight - now) / 1000).max(1) as u64, "this site's daily quota is used up");
        }
    }
    if let Err(wait) = p.breaker.admit(1, &cfg.ingest, now) {
        p.stats.drop(&site, Reason::Breaker);
        return retry_later(StatusCode::SERVICE_UNAVAILABLE, wait, "ingest is paused: too many rows per second");
    }
    let once = app.ingest_beacon(&b, row);
    let repeat = once.replay_of.is_some();
    // acknowledged only once it is in the journal; the tracker retries a 503
    if let Err(e) = app.durable(once.ticket).await {
        p.stats.drop(&site, Reason::Unavailable);
        return (StatusCode::SERVICE_UNAVAILABLE, CORS, Json(json!({"error": e}))).into_response();
    }
    let counts = p.stats.site(&site);
    if repeat { &counts.duplicate } else { &counts.accepted }.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    (StatusCode::ACCEPTED, CORS, Json(json!({"accepted": 1}))).into_response()
}

async fn tracker_js() -> Response {
    ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=3600"), (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")], crate::TRACKER_JS).into_response()
}

/// `{"<kind>": [...]}`, a bare array, or NDJSON.
fn items(body: &[u8], kind: &str) -> anyhow::Result<Vec<J>> {
    match serde_json::from_slice::<J>(body) {
        Ok(J::Array(a)) => Ok(a),
        Ok(J::Object(mut o)) => match o.remove(kind) {
            Some(J::Array(a)) => Ok(a),
            _ => Ok(vec![J::Object(o)]),
        },
        Ok(_) => anyhow::bail!("expected an object or an array"),
        Err(first) => {
            let mut out = Vec::new();
            for line in body.split(|b| *b == b'\n') {
                if line.iter().all(|b| b.is_ascii_whitespace()) {
                    continue;
                }
                out.push(serde_json::from_slice(line).map_err(|_| anyhow::anyhow!("invalid JSON: {first}"))?);
            }
            Ok(out)
        }
    }
}

/// A refusal by the gate (no key, unknown key, a removed project or source, setup not done).
pub fn ingest_refused(status: StatusCode, why: &str) -> Response {
    (status, CORS, Json(json!({"error": why}))).into_response()
}

async fn ingest(St(app): St, axum::Extension(key): axum::Extension<crate::auth::KeyInfo>, ConnectInfo(addr): ConnectInfo<SocketAddr>, Path(kind): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    use std::sync::atomic::Ordering::Relaxed;
    let now = now_ms();
    let bad = |e: String| (StatusCode::BAD_REQUEST, CORS, Json(json!({"error": e}))).into_response();
    let ds = match kind.as_str() {
        "events" => EVENTS,
        "requests" => REQUESTS,
        "logs" => LOGS,
        "metrics" => METRICS,
        other => return bad(format!("unknown ingest kind '{other}'")),
    };
    let p = &app.protect;
    let cfg = p.settings();
    let stats = p.stats.api(&kind);
    stats.requests.fetch_add(1, Relaxed);
    if cfg.ingest.api_ip_rate > 0.0 {
        let ip = app.trusted.client_ip(addr.ip(), |name| h(&headers, name));
        if let Err(wait) = p.api_limit.take(crate::protect::ip_key(&ip), cfg.ingest.api_ip_rate, cfg.ingest.api_ip_burst, 1.0, now) {
            stats.rate_limited.fetch_add(1, Relaxed);
            return retry_later(StatusCode::TOO_MANY_REQUESTS, wait, "too many ingest requests from this address");
        }
    }
    // `Idempotency-Key`: a request that is sent again (after a timeout, a 503, a crash on
    // either side) is stored once. The key is remembered per endpoint and credential.
    let window = cfg.ingest.idempotency_window_s * 1000;
    let idem = match h(&headers, "idempotency-key").trim() {
        "" => None,
        k if k.len() <= 200 && k.bytes().all(|c| c.is_ascii_graphic()) && window > 0 => Some(crate::ingest::idem_key(&[b"req", kind.as_bytes(), key.id.as_bytes(), k.as_bytes()])),
        _ if window == 0 => None,
        _ => return bad("Idempotency-Key must be 1–200 visible ASCII characters".into()),
    };
    if let Some((ticket, n)) = idem.and_then(|k| app.replayed(k)) {
        if let Err(e) = app.durable(ticket).await {
            stats.unavailable.fetch_add(1, Relaxed);
            return (StatusCode::SERVICE_UNAVAILABLE, CORS, Json(json!({"error": e}))).into_response();
        }
        stats.duplicate_requests.fetch_add(1, Relaxed);
        return (StatusCode::ACCEPTED, CORS, Json(json!({"accepted": n, "rejected": 0, "duplicate": true}))).into_response();
    }
    let oldest = if cfg.ingest.max_event_age_days > 0 { now - cfg.ingest.max_event_age_days * DAY } else { Ms::MIN };
    let res: anyhow::Result<(Vec<Row>, Vec<Option<u64>>, usize)> = (|| {
        let mut list = items(&body, &kind)?;
        let total = list.len();
        if kind == "events" {
            // a key with a project writes that project only: a `site` the sender names is replaced
            let other = key.claim_site(&mut list);
            if other > 0 {
                stats.overridden_rows.fetch_add(other as u64, Relaxed);
            }
        }
        let sites = p.sites();
        let mut rows = Vec::with_capacity(list.len());
        let mut row_keys = Vec::new();
        for o in &list {
            let row = match ds {
                EVENTS => app.event_from_server(o, now),
                REQUESTS => App::request_row(o, now),
                LOGS => App::log_row(o, now),
                _ => App::metric_row(o, now),
            };
            let Ok(mut row) = row else { continue };
            if row.ts < oldest {
                continue;
            }
            // project and source: the key's; without one, what the row says of itself
            let named = if ds == EVENTS { None } else { o.get("project").or_else(|| o.get("site")).and_then(|v| v.as_str()).filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(|c| c.is_control())) };
            app.stamp_rows(ds, std::slice::from_mut(&mut row), &key, named);
            if ds == EVENTS {
                // a registered site's daily quota counts server-side events too
                if let Some(site) = sites.get(row.s(crate::ingest::ev::SITE)).filter(|s| s.daily_quota.is_some()) {
                    if !p.quota_take(&app, site, 1, now) {
                        continue;
                    }
                }
            }
            // a row with an `id` is stored once however often it is sent
            let id = match o.get("id") {
                Some(J::String(s)) if !s.is_empty() && s.len() <= 200 && window > 0 => Some(crate::ingest::idem_key(&[b"row", kind.as_bytes(), s.as_bytes()])),
                Some(J::Number(n)) if window > 0 => Some(crate::ingest::idem_key(&[b"row", kind.as_bytes(), n.to_string().as_bytes()])),
                _ => None,
            };
            if id.is_some() && row_keys.is_empty() {
                row_keys.resize(rows.len(), None);
            }
            if id.is_some() || !row_keys.is_empty() {
                row_keys.push(id);
            }
            rows.push(row);
        }
        Ok((rows, row_keys, total))
    })();
    match res {
        Ok((rows, row_keys, total)) => {
            let n = rows.len();
            stats.rejected_rows.fetch_add((total - n) as u64, Relaxed);
            if let Err(wait) = p.breaker.admit(n, &cfg.ingest, now) {
                stats.breaker.fetch_add(1, Relaxed);
                return retry_later(StatusCode::SERVICE_UNAVAILABLE, wait, "ingest is paused: too many rows per second");
            }
            let once = app.ingest_once(ds, rows, idem, row_keys, window, None);
            let (stored, duplicates, replay) = (once.stored, once.duplicates, once.replay_of);
            if let Err(e) = app.durable(once.ticket).await {
                stats.unavailable.fetch_add(1, Relaxed);
                return (StatusCode::SERVICE_UNAVAILABLE, CORS, Json(json!({"error": e}))).into_response();
            }
            if let Some(first) = replay {
                // the same key arrived twice at the same moment: this copy stored nothing
                stats.duplicate_requests.fetch_add(1, Relaxed);
                return (StatusCode::ACCEPTED, CORS, Json(json!({"accepted": first, "rejected": 0, "duplicate": true}))).into_response();
            }
            stats.accepted_rows.fetch_add(stored as u64, Relaxed);
            stats.duplicate_rows.fetch_add(duplicates as u64, Relaxed);
            let mut out = json!({"accepted": stored, "rejected": total - n});
            if duplicates > 0 {
                out["duplicates"] = json!(duplicates);
            }
            (StatusCode::ACCEPTED, CORS, Json(out)).into_response()
        }
        Err(e) => bad(format!("{e:#}")),
    }
}

#[allow(dead_code)]
pub fn check_dataset() -> usize {
    CHECKS
}

// ------------------------------------------------------------------- live (ws)

/// `GET /api/live[?project=&source=]`: the scope limits the tail (every row carries its
/// project and source). The `stats` channel counts the whole server unless a project is
/// given: then its frames are that project's (`live::ticker` keeps one per project).
async fn live_ws(St(app): St, scope: crate::projects::Scope, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| live_loop(app, scope, socket))
}

async fn live_loop(app: Arc<App>, scope: crate::projects::Scope, mut socket: WebSocket) {
    let mut stats_rx = app.live.stats.subscribe();
    let mut tail_rx = app.live.tail.subscribe();
    let mut want_stats = false;
    let mut tails: HashMap<usize, Expr> = HashMap::new();
    let mut pending: HashMap<usize, Vec<J>> = HashMap::new();
    let mut flush = tokio::time::interval(std::time::Duration::from_millis(250));
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { break };
                let Message::Text(text) = msg else { continue };
                let Ok(m) = serde_json::from_str::<J>(text.as_str()) else { continue };
                let op = m.get("op").and_then(|v| v.as_str()).unwrap_or("");
                let ch = m.get("ch").and_then(|v| v.as_str()).unwrap_or("");
                match (op, ch) {
                    ("sub", "stats") => want_stats = true,
                    ("unsub", "stats") => want_stats = false,
                    ("sub", "tail") | ("unsub", "tail") => {
                        let name = m.get("dataset").and_then(|v| v.as_str()).unwrap_or("events");
                        let Some(idx) = DATASETS.iter().position(|d| d.name == name) else { continue };
                        if op == "unsub" {
                            tails.remove(&idx);
                            pending.remove(&idx);
                            continue;
                        }
                        match filter::parse(m.get("filter").and_then(|v| v.as_str()).unwrap_or("")) {
                            Ok(f) => { tails.insert(idx, filter::and(f, scope.expr(&DATASETS[idx]))); }
                            Err(e) => {
                                let _ = socket.send(Message::Text(json!({"ch": "error", "error": e.to_string()}).to_string().into())).await;
                            }
                        }
                    }
                    _ => {}
                }
            }
            frame = stats_rx.recv() => {
                if let (Ok(frame), true) = (frame, want_stats) {
                    // (the shared frame is the whole server's; a scoped listener gets its own)
                    let text = if scope.is_all() {
                        frame.as_str().to_string()
                    } else {
                        let wall = now_ms();
                        let sessions = app.sessions.lock().active_in(wall, crate::live::ACTIVE_WINDOW, scope.project.as_deref(), scope.source.as_deref());
                        app.live.snapshot(wall, sessions, (scope.project.as_deref(), scope.source.as_deref())).to_string()
                    };
                    if socket.send(Message::Text(text.into())).await.is_err() { break }
                }
            }
            item = tail_rx.recv() => {
                if let Ok(item) = item {
                    if let Some(f) = tails.get(&item.ds) {
                        let buf = pending.entry(item.ds).or_default();
                        if buf.len() < 50 && f.matches(&DATASETS[item.ds], &item.row) {
                            buf.push(J::Object(item.row.clone()));
                        }
                    }
                }
            }
            _ = flush.tick() => {
                for (ds, buf) in pending.iter_mut() {
                    if buf.is_empty() { continue }
                    let frame = json!({"ch": "tail", "dataset": DATASETS[*ds].name, "items": std::mem::take(buf)}).to_string();
                    if socket.send(Message::Text(frame.into())).await.is_err() { return }
                }
            }
        }
    }
}
