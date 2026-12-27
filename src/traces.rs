//! The trace view: a list of traced requests, and one trace with every step of it.
//! Spans arrive over OTLP (src/otlp.rs) and are stored as the `spans` dataset.

use crate::api::{blocking, ms_since, ApiError, Res};
use crate::app::{now_ms, App};
use crate::db::{quote, V};
use crate::filter;
use crate::schema::{dataset, Ms, DAY, HOUR, MIN};
use anyhow::{anyhow, bail, Result};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value as J};
use std::sync::Arc;
use std::time::Instant;

/// Spans returned of one trace. A trace with more is cut, and says so.
const MAX_SPANS: usize = 5000;
const MAX_LOGS: usize = 500;
/// Around the moment a link names, a trace is looked for this far to both sides.
const NEAR: Ms = 2 * HOUR;

#[derive(Deserialize)]
pub struct ListQ {
    from: f64,
    to: f64,
    filter: Option<String>,
    limit: Option<usize>,
    before: Option<String>,
    /// `newest` (default, pages with `before`) or `slowest`
    sort: Option<String>,
}

const COLS: [&str; 14] = ["ts", "us", "trace_id", "span_id", "parent_id", "service", "host", "name", "kind", "entry", "status", "message", "duration_ms", "site"];

fn row(r: &[V]) -> J {
    J::Object(COLS.iter().zip(r).map(|(k, v)| (k.to_string(), v.json())).collect())
}

/// `GET /api/traces`: one row per request into a service (the start of a trace, or the
/// point where it entered another service), newest or slowest first.
pub async fn list(State(app): State<Arc<App>>, scope: crate::projects::Scope, Query(q): Query<ListQ>) -> Res {
    let t0 = Instant::now();
    let mut out = blocking(move || list_blocking(&app, &scope, &q)).await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

fn list_blocking(app: &App, scope: &crate::projects::Scope, q: &ListQ) -> Result<J> {
    let ds = dataset("spans").unwrap();
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let f = filter::and(filter::parse(q.filter.as_deref().unwrap_or(""))?, scope.expr(ds)).sql(ds)?;
    let (from, mut to) = (q.from as Ms, (q.to as Ms).min(now_ms() + 5 * MIN));
    let cols = COLS.join(", ");
    match q.sort.as_deref().unwrap_or("newest") {
        "slowest" => {
            // (one query: up to 50 rows DuckDB reads the other columns of the winners only)
            let t = app.db.read(&format!("SELECT {cols} FROM spans WHERE ts >= {from} AND ts < {to} AND entry <> '' AND {f} ORDER BY duration_ms DESC, ts DESC LIMIT {limit}"))?;
            return Ok(json!({"traces": t.rows.iter().map(|r| row(r)).collect::<Vec<_>>(), "next": null}));
        }
        "newest" => {}
        other => bail!("unknown sort '{other}' (newest or slowest)"),
    }
    let mut cursor = String::new();
    if let Some((bts, brow)) = q.before.as_deref().and_then(|b| b.split_once(':')) {
        let (bts, brow): (Ms, i64) = (bts.parse()?, brow.parse()?);
        to = to.min(bts + 1);
        cursor = format!(" AND (ts < {bts} OR rowid < {brow})");
    }
    // newest first: a small recent window usually has enough
    let mut span = 10 * MIN;
    let t = loop {
        let lo = (to - span).max(from);
        let t = app.db.read(&format!("SELECT {cols}, rowid FROM spans WHERE ts >= {lo} AND ts < {to} AND entry <> '' AND {f}{cursor} ORDER BY ts DESC, rowid DESC LIMIT {}", limit + 1))?;
        if t.rows.len() > limit || lo == from {
            break t;
        }
        span *= 12;
    };
    let next = if t.rows.len() > limit { json!(format!("{}:{}", t.rows[limit - 1][0].key(), t.rows[limit - 1][COLS.len()].key())) } else { J::Null };
    Ok(json!({"traces": t.rows.iter().take(limit).map(|r| row(r)).collect::<Vec<_>>(), "next": next}))
}

#[derive(Deserialize)]
pub struct DetailQ {
    /// A moment within the trace, when the caller knows one: saves looking through every day.
    at: Option<f64>,
}

/// `GET /api/traces/{id}`: every stored span of a trace, and the log lines that name it.
pub async fn detail(State(app): State<Arc<App>>, Path(id): Path<String>, Query(q): Query<DetailQ>) -> Res {
    let t0 = Instant::now();
    let id = id.trim().to_ascii_lowercase();
    if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "a trace id is up to 32 hexadecimal digits".into()));
    }
    let found = blocking(move || detail_blocking(&app, &id, q.at.map(|a| a as Ms))).await?;
    let Some(mut out) = found else {
        return Err(ApiError(StatusCode::NOT_FOUND, "no spans of this trace are stored: it may have expired, been left out by sampling, or not arrived yet".into()));
    };
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

fn detail_blocking(app: &App, id: &str, at: Option<Ms>) -> Result<Option<J>> {
    let qid = quote(id);
    let cols = COLS.join(", ");
    let find = |range: &str| app.db.read(&format!("SELECT {cols}, origin, attrs FROM spans WHERE {range}trace_id = {qid} ORDER BY ts, us LIMIT {}", MAX_SPANS + 1));
    let mut t = match at {
        Some(at) => find(&format!("ts >= {} AND ts <= {} AND ", at.saturating_sub(NEAR), at.saturating_add(NEAR)))?,
        None => find("")?,
    };
    if t.rows.is_empty() && at.is_some() {
        t = find("")?;
    }
    if t.rows.is_empty() {
        return Ok(None);
    }
    let truncated = t.rows.len() > MAX_SPANS;
    t.rows.truncate(MAX_SPANS);
    let start = t.rows[0][0].as_i64().ok_or_else(|| anyhow!("a span without a time"))?;
    let end = t.rows.iter().map(|r| r[0].as_i64().unwrap_or(start) + r[12].as_f64().unwrap_or(0.0) as Ms).max().unwrap_or(start).min(start + DAY);
    let spans: Vec<J> = t
        .rows
        .iter()
        .map(|r| {
            let mut s = row(r);
            s["origin"] = r[COLS.len()].json();
            s["attrs"] = match &r[COLS.len() + 1] {
                V::S(a) => serde_json::from_str(a).unwrap_or(J::Null),
                _ => json!({}),
            };
            s
        })
        .collect();
    // (the text comparison first: it is far cheaper than parsing every line's attributes)
    let logs = app.db.read(&format!(
        "SELECT ts, service, level, message, json_extract_string(attrs, '$.span_id') FROM logs \
         WHERE ts >= {} AND ts <= {} AND attrs IS NOT NULL AND contains(CAST(attrs AS VARCHAR), {qid}) AND json_extract_string(attrs, '$.trace_id') = {qid} ORDER BY ts LIMIT {MAX_LOGS}",
        start - MIN,
        end + MIN
    ))?;
    let logs: Vec<J> = logs.rows.iter().map(|r| json!({"ts": r[0].json(), "service": r[1].json(), "level": r[2].json(), "message": r[3].json(), "span_id": r[4].json()})).collect();
    Ok(Some(json!({"trace_id": id, "spans": spans, "logs": logs, "truncated": truncated})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::{empty_row, Val, Writer, LOGS, SPANS};
    use crate::projects::Scope;

    fn span(ts: Ms, trace: &str, id: &str, parent: &str, name: &str, ms: f64) -> crate::ingest::Row {
        let mut r = empty_row(SPANS, ts);
        for (i, v) in [(0, "api"), (2, name), (4, if name == "bad" { "error" } else { "ok" }), (5, if parent.is_empty() { "root" } else { "" }), (7, trace), (8, id), (9, parent), (13, "shop"), (14, "api")] {
            r.set_s(i, v);
        }
        r.v[6] = Val::N(Some(ms));
        r
    }
    fn names(j: &J) -> Vec<String> {
        j["traces"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn traces_are_listed_and_opened() {
        let app = crate::ingest::test_app();
        let mut w = Writer::new(app.clone()).unwrap();
        let now = now_ms();
        let old = now - 3 * DAY;
        app.ingest(SPANS, vec![span(now - 5000, "aa", "1", "", "one", 40.0), span(now - 4990, "aa", "2", "1", "inner", 9.0), span(now - 4000, "bb", "1", "", "bad", 5.0), span(now - 3000, "cc", "1", "", "three", 90.0), span(old, "dd", "1", "", "old", 1.0)]);
        app.ingest(LOGS, vec![App::log_row(&json!({"service": "api", "level": "error", "message": "boom", "ts": now - 4995, "attrs": {"trace_id": "aa", "span_id": "2"}}), now).unwrap(), App::log_row(&json!({"service": "api", "message": "other", "ts": now - 4995, "attrs": {"trace_id": "bb", "note": "aa"}}), now).unwrap()]);
        w.flush().unwrap();
        let q = |filter: &str, limit: usize, before: Option<String>, sort: &str| ListQ { from: (now - DAY) as f64, to: now as f64, filter: Some(filter.into()), limit: Some(limit), before, sort: Some(sort.into()) };
        let all = Scope::default();
        // steps inside a request are not rows of the list; the old trace is out of range
        assert_eq!(names(&list_blocking(&app, &all, &q("", 50, None, "newest")).unwrap()), ["three", "bad", "one"]);
        assert_eq!(names(&list_blocking(&app, &all, &q("", 2, None, "slowest")).unwrap()), ["three", "one"]);
        assert_eq!(names(&list_blocking(&app, &all, &q("status:error", 50, None, "newest")).unwrap()), ["bad"]);
        assert!(names(&list_blocking(&app, &Scope { project: Some("elsewhere".into()), ..Default::default() }, &q("", 50, None, "newest")).unwrap()).is_empty());
        // pages: nothing twice, nothing left out
        let a = list_blocking(&app, &all, &q("", 2, None, "newest")).unwrap();
        let b = list_blocking(&app, &all, &q("", 2, a["next"].as_str().map(String::from), "newest")).unwrap();
        assert_eq!((names(&a), names(&b), b["next"].is_null()), (vec!["three".into(), "bad".into()], vec!["one".into()], true));
        assert!(list_blocking(&app, &all, &q("", 2, None, "sideways")).is_err());

        let t = detail_blocking(&app, "aa", Some(now)).unwrap().unwrap();
        assert_eq!(t["spans"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect::<Vec<_>>(), ["one", "inner"]);
        // only the line that belongs to it, not one that merely contains the id
        assert_eq!((t["logs"].as_array().unwrap().len(), &t["logs"][0]["message"], &t["logs"][0]["span_id"]), (1, &json!("boom"), &json!("2")));
        // a link with a wrong moment, or none, still finds it
        assert!(detail_blocking(&app, "dd", Some(now)).unwrap().is_some());
        assert!(detail_blocking(&app, "dd", None).unwrap().is_some());
        assert!(detail_blocking(&app, "ee", None).unwrap().is_none());
    }

    /// A database from before spans existed opens without rebuilding its rollups.
    #[test]
    fn older_databases_gain_the_table_without_a_rebuild() {
        let dir = std::env::temp_dir().join(format!("fs-spans-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.duckdb");
        let path = path.to_str().unwrap();
        let skip = crate::schema::ADDED;
        let before = format!("{}{}", crate::schema::ddl_without(&skip), crate::schema::stage_ddl_without(&skip));
        assert!(!before.contains("spans"));
        {
            let c = duckdb::Connection::open(path).unwrap();
            c.execute_batch(&crate::schema::ddl_without(&skip)).unwrap();
            c.execute_batch(&format!("INSERT INTO meta_kv VALUES ('schema_sig', '{:016x}'); INSERT INTO r_logs_lvl_1d (bucket, cnt) VALUES (0, 7);", xxhash_rust::xxh3::xxh3_64(before.as_bytes()))).unwrap();
        }
        let db = crate::db::Db::open(path, 1, 256).unwrap();
        assert!(!db.needs_rebuild);
        assert_eq!(db.read("SELECT (SELECT sum(cnt) FROM r_logs_lvl_1d), (SELECT count(*) FROM spans)").unwrap().rows[0].iter().map(|v| v.as_i64()).collect::<Vec<_>>(), [Some(7), Some(0)]);
        drop(db);
        // and from then on it is an ordinary database of this version
        assert!(!crate::db::Db::open(path, 1, 256).unwrap().needs_rebuild);
        std::fs::remove_dir_all(&dir).ok();
    }
}
