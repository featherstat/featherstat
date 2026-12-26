//! Product analyses that are more than one aggregation: funnels, retention,
//! flows, and the session explorer (docs/API.md §5).

use crate::api::{blocking, ms_since, Res, St};
use crate::app::now_ms;
use crate::db::{num, opt_num, quote, V};
use crate::filter;
use crate::schema::*;
use ahash::AHashMap;
use anyhow::{anyhow, bail};
use axum::extract::{Path, Query};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value as J};
use std::time::Instant;

fn events() -> &'static Dataset {
    dataset("events").unwrap()
}

fn actor_sql(actor: Option<&str>) -> anyhow::Result<(&'static str, &'static str)> {
    Ok(match actor.unwrap_or("visitor") {
        "visitor" => ("visitor_id", "TRUE"),
        "user" => ("user_id", "user_id <> ''"),
        "session" => ("session_id", "TRUE"),
        other => bail!("unknown actor '{other}'"),
    })
}

// --------------------------------------------------------------------- funnel

#[derive(Deserialize)]
pub struct FunnelStep {
    label: Option<String>,
    #[serde(default)]
    filter: String,
}

#[derive(Deserialize)]
pub struct FunnelReq {
    from: f64,
    to: f64,
    steps: Vec<FunnelStep>,
    window_ms: Option<f64>,
    actor: Option<String>,
    filter: Option<String>,
    group_by: Option<String>,
}

pub async fn funnel(St(app): St, scope: crate::projects::Scope, Json(mut q): Json<FunnelReq>) -> Res {
    q.filter = Some(scope.with(events(), q.filter.as_deref()));
    let t0 = Instant::now();
    let mut out = blocking(move || {
        let ds = events();
        let n = q.steps.len();
        if !(2..=8).contains(&n) {
            bail!("a funnel needs 2 to 8 steps");
        }
        let (from, to) = (q.from as Ms, q.to as Ms);
        let window = q.window_ms.map(|w| w as Ms).unwrap_or(DAY).max(1000);
        let (actor, actor_ok) = actor_sql(q.actor.as_deref())?;
        let base = filter::parse(q.filter.as_deref().unwrap_or(""))?.sql(ds)?;
        let conds: Vec<String> = q.steps.iter().map(|s| filter::parse(&s.filter).and_then(|f| f.sql(ds))).collect::<anyhow::Result<_>>()?;
        let group = match q.group_by.as_deref().filter(|g| !g.is_empty()) {
            Some(g) => filter::resolve(ds, g)?.0,
            None => "''".to_string(),
        };
        let flags: Vec<String> = conds.iter().enumerate().map(|(i, c)| format!("coalesce({c}, FALSE) AS f{}", i + 1)).collect();
        let mut sql = format!(
            "WITH e AS (SELECT {actor} AS a, ts, CAST({group} AS VARCHAR) AS g, {} FROM events WHERE ts >= {from} AND ts < {to} AND {actor_ok} AND {base} AND ({})),\n s1 AS (SELECT a, arg_min(g, ts) AS g, min(ts) AS t1 FROM e WHERE f1 GROUP BY a)",
            flags.join(", "),
            conds.join(" OR ")
        );
        for i in 2..=n {
            let prev: Vec<String> = (1..i).map(|k| format!("s.t{k}")).collect();
            sql += &format!(
                ",\n s{i} AS (SELECT s.a, s.g, {}, min(e.ts) AS t{i} FROM s{} s LEFT JOIN e ON e.a = s.a AND e.f{i} AND e.ts > s.t{} AND e.ts <= s.t1 + {window} GROUP BY ALL)",
                prev.join(", "),
                i - 1,
                i - 1
            );
        }
        let counts: Vec<String> = (1..=n).map(|i| format!("count(t{i})")).collect();
        let medians: Vec<String> = (2..=n).map(|i| format!("median(t{i} - t{})", i - 1)).collect();
        sql += &format!("\nSELECT grouping(g) AS total, g, {}, {} FROM s{n} GROUP BY GROUPING SETS ((), (g)) ORDER BY 1 DESC, 3 DESC LIMIT 9", counts.join(", "), medians.join(", "));
        let t = app.db.read(&sql)?;
        let total: Vec<f64> = match t.rows.iter().find(|r| r[0].as_i64() == Some(1)) {
            Some(r) => (0..n).map(|i| r[2 + i].as_f64().unwrap_or(0.0)).collect(),
            None => vec![0.0; n],
        };
        let med: Vec<Option<f64>> = match t.rows.iter().find(|r| r[0].as_i64() == Some(1)) {
            Some(r) => (0..n - 1).map(|i| r[2 + n + i].as_f64()).collect(),
            None => vec![None; n - 1],
        };
        let steps: Vec<J> = (0..n)
            .map(|i| {
                json!({
                    "label": q.steps[i].label.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| q.steps[i].filter.clone()),
                    "count": num(total[i]),
                    "conv_first": if total[0] > 0.0 { json!(total[i] / total[0]) } else { J::Null },
                    "conv_prev": if i == 0 { json!(1.0) } else if total[i - 1] > 0.0 { json!(total[i] / total[i - 1]) } else { J::Null },
                    "median_ms": if i == 0 { J::Null } else { opt_num(med[i - 1]) },
                })
            })
            .collect();
        let mut out = json!({"steps": steps});
        if q.group_by.as_deref().filter(|g| !g.is_empty()).is_some() {
            out["groups"] = t.rows.iter().filter(|r| r[0].as_i64() == Some(0)).map(|r| json!({"group": r[1].key(), "counts": (0..n).map(|i| num(r[2 + i].as_f64().unwrap_or(0.0))).collect::<Vec<_>>()})).collect();
        }
        Ok(out)
    })
    .await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

// ------------------------------------------------------------------ retention

#[derive(Deserialize)]
pub struct RetentionReq {
    from: f64,
    to: f64,
    #[serde(default)]
    start_filter: String,
    #[serde(default)]
    return_filter: String,
    unit: Option<String>,
    periods: Option<usize>,
    actor: Option<String>,
    filter: Option<String>,
    /// where days start, as minutes east of UTC (default: the server's home timezone)
    tz_offset_min: Option<i64>,
}

pub async fn retention(St(app): St, scope: crate::projects::Scope, Json(mut q): Json<RetentionReq>) -> Res {
    q.filter = Some(scope.with(events(), q.filter.as_deref()));
    let t0 = Instant::now();
    let mut out = blocking(move || {
        let ds = events();
        let unit_name = q.unit.clone().unwrap_or_else(|| "day".into());
        let unit = match unit_name.as_str() {
            "day" => DAY,
            "week" => 7 * DAY,
            other => bail!("unknown unit '{other}'"),
        };
        let periods = q.periods.unwrap_or(8).clamp(1, 60);
        let (actor, actor_ok) = actor_sql(Some(q.actor.as_deref().unwrap_or("user")))?;
        let base = filter::parse(q.filter.as_deref().unwrap_or(""))?.sql(ds)?;
        let start = filter::parse(&q.start_filter)?.sql(ds)?;
        let ret = filter::parse(&q.return_filter)?.sql(ds)?;
        let origin = floor_to(q.from as Ms, DAY, q.tz_offset_min.map(|m| m * 60_000).unwrap_or(app.off));
        let to = q.to as Ms;
        let range = format!("ts >= {origin} AND ts < {to} AND {actor_ok} AND {base}");
        let cte = format!(
            "WITH c AS (SELECT a, (t0 - {origin}) // {unit} AS cohort FROM (SELECT {actor} AS a, min(ts) AS t0 FROM events WHERE {range} AND {start} GROUP BY 1)),\n r AS (SELECT DISTINCT {actor} AS a, (ts - {origin}) // {unit} AS p FROM events WHERE {range} AND {ret})"
        );
        let sizes = app.db.read(&format!("{cte} SELECT cohort, count(*) FROM c GROUP BY 1 ORDER BY 1"))?;
        let cells = app.db.read(&format!("{cte} SELECT c.cohort, r.p - c.cohort AS k, count(*) FROM c JOIN r ON r.a = c.a AND r.p > c.cohort AND r.p - c.cohort < {periods} GROUP BY 1, 2"))?;
        let mut map: AHashMap<(i64, i64), f64> = AHashMap::new();
        for r in &cells.rows {
            if let (Some(c), Some(k), Some(v)) = (r[0].as_i64(), r[1].as_i64(), r[2].as_f64()) {
                map.insert((c, k), v);
            }
        }
        let now = now_ms().min(to);
        let cohorts: Vec<J> = sizes
            .rows
            .iter()
            .filter_map(|r| Some((r[0].as_i64()?, r[1].as_f64()?)))
            .map(|(c, size)| {
                let start = origin + c * unit;
                let values: Vec<J> = (0..periods as i64)
                    .map(|k| {
                        if k == 0 {
                            num(size)
                        } else if start + k * unit > now {
                            J::Null
                        } else {
                            num(map.get(&(c, k)).copied().unwrap_or(0.0))
                        }
                    })
                    .collect();
                json!({"start": start, "size": num(size), "values": values})
            })
            .collect();
        Ok(json!({"unit": unit_name, "cohorts": cohorts}))
    })
    .await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

// ----------------------------------------------------------------------- flow

#[derive(Deserialize)]
pub struct FlowReq {
    from: f64,
    to: f64,
    anchor: Option<String>,
    direction: Option<String>,
    depth: Option<usize>,
    filter: Option<String>,
    limit: Option<usize>,
    by: Option<String>,
}

pub async fn flow(St(app): St, scope: crate::projects::Scope, Json(mut q): Json<FlowReq>) -> Res {
    q.filter = Some(scope.with(events(), q.filter.as_deref()));
    let t0 = Instant::now();
    let mut out = blocking(move || {
        let ds = events();
        let (from, to) = (q.from as Ms, q.to as Ms);
        let depth = q.depth.unwrap_or(4).clamp(1, 8) as i64;
        let limit = q.limit.unwrap_or(6).clamp(2, 20);
        let before = q.direction.as_deref() == Some("before");
        let base = filter::parse(q.filter.as_deref().unwrap_or(""))?.sql(ds)?;
        let (col, extra) = match q.by.as_deref().unwrap_or("path") {
            "path" => ("path", "name = 'pageview'"),
            "name" => ("name", "name NOT IN ('engage', 'web_vital')"),
            other => bail!("unknown flow dimension '{other}'"),
        };
        let anchor = q.anchor.clone().filter(|a| !a.is_empty());
        let keep = match &anchor {
            Some(a) => format!(" OR v0 = {}", quote(a)),
            None => String::new(),
        };
        let anchors = match (&anchor, before) {
            (Some(a), false) => format!("SELECT s, min(rn) AS rn0 FROM e WHERE v = {} GROUP BY s", quote(a)),
            (Some(a), true) => format!("SELECT s, max(rn) AS rn0 FROM e WHERE v = {} GROUP BY s", quote(a)),
            (None, false) => "SELECT s, 1 AS rn0 FROM e WHERE rn = 1".to_string(),
            (None, true) => "SELECT s, max(rn) AS rn0 FROM e GROUP BY s".to_string(),
        };
        let (step, between) = if before { ("a.rn0 - e.rn", format!("e.rn BETWEEN a.rn0 - {depth} AND a.rn0")) } else { ("e.rn - a.rn0", format!("e.rn BETWEEN a.rn0 AND a.rn0 + {depth}")) };
        let sql = format!(
            "WITH raw AS (SELECT session_id AS s, ts, {col} AS v0 FROM events WHERE ts >= {from} AND ts < {to} AND {extra} AND {base}),\n \
             top AS (SELECT v0 FROM raw GROUP BY 1 ORDER BY count(*) DESC LIMIT 80),\n \
             e AS (SELECT s, CASE WHEN v0 IN (SELECT v0 FROM top){keep} THEN v0 ELSE '(other)' END AS v, row_number() OVER (PARTITION BY s ORDER BY ts) AS rn FROM raw),\n \
             a AS ({anchors}),\n \
             seq AS (SELECT a.s, {step} AS step, e.v FROM a JOIN e ON e.s = a.s AND {between}),\n \
             pairs AS (SELECT step, v, lead(v) OVER (PARTITION BY s ORDER BY step) AS nxt FROM seq)\n \
             SELECT step, v, coalesce(nxt, '(end)') AS nxt, count(*) AS n FROM pairs GROUP BY 1, 2, 3 ORDER BY 1, 4 DESC",
        );
        let t = app.db.read(&sql)?;
        // keep the top `limit` nodes per step; fold the rest into (other)
        let end_label = if before { "(entry)" } else { "(exit)" };
        let mut node_count: AHashMap<(i64, String), f64> = AHashMap::new();
        let mut raw_links: Vec<(i64, String, String, f64)> = Vec::new();
        for r in &t.rows {
            let (Some(step), Some(n)) = (r[0].as_i64(), r[3].as_f64()) else { continue };
            let (v, nxt) = (r[1].key(), r[2].key());
            *node_count.entry((step, v.clone())).or_default() += n;
            if nxt == "(end)" {
                if step < depth {
                    *node_count.entry((step + 1, end_label.to_string())).or_default() += n;
                    raw_links.push((step, v, end_label.to_string(), n));
                }
            } else {
                raw_links.push((step, v, nxt, n));
            }
        }
        // nodes of the last step only appear as link targets
        for (step, _, nxt, n) in &raw_links {
            if *step + 1 == depth && nxt != end_label {
                *node_count.entry((depth, nxt.clone())).or_default() += n;
            }
        }
        let mut kept: AHashMap<(i64, String), bool> = AHashMap::new();
        for step in 0..=depth {
            let mut at: Vec<(&String, f64)> = node_count.iter().filter(|((s, _), _)| *s == step).map(|((_, v), n)| (v, *n)).collect();
            at.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap().then(a.0.cmp(b.0)));
            for (i, (v, _)) in at.iter().enumerate() {
                kept.insert((step, (*v).clone()), i < limit || v.as_str() == end_label);
            }
        }
        let name = |step: i64, v: &str| -> String { if kept.get(&(step, v.to_string())).copied().unwrap_or(false) { v.to_string() } else { "(other)".to_string() } };
        let mut nodes: AHashMap<(i64, String), f64> = AHashMap::new();
        for ((step, v), n) in &node_count {
            *nodes.entry((*step, name(*step, v))).or_default() += n;
        }
        let mut links: AHashMap<(i64, String, String), f64> = AHashMap::new();
        for (step, v, nxt, n) in &raw_links {
            *links.entry((*step, name(*step, v), name(step + 1, nxt))).or_default() += n;
        }
        let mut nodes: Vec<_> = nodes.into_iter().collect();
        nodes.sort_by(|a, b| a.0 .0.cmp(&b.0 .0).then(b.1.partial_cmp(&a.1).unwrap()).then(a.0 .1.cmp(&b.0 .1)));
        let mut links: Vec<_> = links.into_iter().collect();
        links.sort_by(|a, b| a.0 .0.cmp(&b.0 .0).then(b.1.partial_cmp(&a.1).unwrap()));
        Ok(json!({
            "nodes": nodes.iter().map(|((s, v), n)| json!({"id": format!("{s}:{v}"), "step": s, "label": v, "count": num(*n)})).collect::<Vec<_>>(),
            "links": links.iter().map(|((s, a, b), n)| json!({"source": format!("{s}:{a}"), "target": format!("{}:{b}", s + 1), "count": num(*n)})).collect::<Vec<_>>(),
        }))
    })
    .await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

// ------------------------------------------------------------------- sessions

#[derive(Deserialize)]
pub struct SessionsQ {
    from: f64,
    to: f64,
    filter: Option<String>,
    limit: Option<usize>,
    before: Option<String>,
}

const SESSION_COLS: &str = "CAST(session_id AS VARCHAR), CAST(visitor_id AS VARCHAR), user_id, site, ts, end_ts, duration_ms, pageviews, events, bounce, entry_path, exit_path, source, channel, referrer_host, country, region, city, device, browser, os, platform";
const SESSION_KEYS: [&str; 22] = ["session_id", "visitor_id", "user_id", "site", "start", "end", "duration_ms", "pageviews", "events", "bounce", "entry_path", "exit_path", "source", "channel", "referrer_host", "country", "region", "city", "device", "browser", "os", "platform"];

pub async fn sessions(St(app): St, scope: crate::projects::Scope, Query(mut q): Query<SessionsQ>) -> Res {
    q.filter = Some(scope.with(crate::schema::dataset("sessions").unwrap(), q.filter.as_deref()));
    let t0 = Instant::now();
    let mut out = blocking(move || {
        let ds = dataset("sessions").unwrap();
        let limit = q.limit.unwrap_or(50).clamp(1, 500);
        let f = filter::parse(q.filter.as_deref().unwrap_or(""))?.sql(ds)?;
        let (from, mut to) = (q.from as Ms, q.to as Ms);
        let mut cursor = String::new();
        if let Some((bts, bid)) = q.before.as_deref().and_then(|b| b.split_once(':')) {
            let (bts, bid): (Ms, i64) = (bts.parse()?, bid.parse()?);
            to = to.min(bts + 1);
            cursor = format!(" AND (ts < {bts} OR session_id < {bid})");
        }
        let t = app.db.read(&format!("SELECT {SESSION_COLS} FROM sessions WHERE ts >= {from} AND ts < {to} AND {f}{cursor} ORDER BY ts DESC, session_id DESC LIMIT {}", limit + 1))?;
        let more = t.rows.len() > limit;
        let list: Vec<J> = t
            .rows
            .iter()
            .take(limit)
            .map(|r| J::Object(SESSION_KEYS.iter().zip(r).map(|(k, v)| (k.to_string(), if *k == "user_id" && matches!(v, V::S(s) if s.is_empty()) { J::Null } else { v.json() })).collect()))
            .collect();
        let next = if more { list.last().map(|s| json!(format!("{}:{}", s["start"], s["session_id"].as_str().unwrap_or("0")))).unwrap_or(J::Null) } else { J::Null };
        Ok(json!({"sessions": list, "next": next}))
    })
    .await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

pub async fn session_events(St(app): St, Path(id): Path<String>) -> Res {
    let t0 = Instant::now();
    let mut out = blocking(move || {
        let sid: i64 = id.parse().map_err(|_| anyhow!("bad session id"))?;
        let s = app.db.read(&format!("SELECT ts, end_ts FROM sessions WHERE session_id = {sid} LIMIT 1"))?;
        let range = match s.rows.first() {
            Some(r) => format!("ts >= {} AND ts <= {} AND ", r[0].as_i64().unwrap_or(0) - 1000, r[1].as_i64().unwrap_or(i64::MAX - 2000) + 1000),
            None => String::new(),
        };
        let t = app.db.read(&format!("SELECT ts, name, path, value, duration_ms, props FROM events WHERE {range}session_id = {sid} ORDER BY ts LIMIT 5000"))?;
        let events: Vec<J> = t
            .rows
            .iter()
            .map(|r| {
                json!({
                    "ts": r[0].json(), "name": r[1].json(), "path": r[2].json(), "value": r[3].json(), "duration_ms": r[4].json(),
                    "props": match &r[5] { V::S(s) => serde_json::from_str(s).unwrap_or(J::Null), _ => json!({}) },
                })
            })
            .collect();
        Ok(json!({"events": events}))
    })
    .await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}
