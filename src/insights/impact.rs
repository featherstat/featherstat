//! Impact: does an outcome differ between actors who did or met something and
//! those who did not? (docs/API.md §14)
//!
//! Actors are sessions (default), visitors (one person on one day) or signed-in
//! users. The exposure is a filter on events, on sessions, on logs that carry
//! a user or session id, or — where nothing links a row to a person, as with
//! `requests` — the minutes in which a service was over a threshold. The
//! answer is two groups with their rates (or means), the difference with a 95%
//! interval, and the same comparison with each obvious confounder held
//! constant. It is a correlation and says so.

use super::stats::{self, Cmp, Grp};
use super::{cap, fmt_n, fmt_pct, fmt_unit, SeriesIn, Unit};
use crate::api::{blocking, ms_since, Res, St};
use crate::app::App;
use crate::db::{num, opt_num};
use crate::filter;
use crate::schema::*;
use ahash::AHashMap;
use anyhow::{anyhow, bail, Result};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value as J};
use std::time::Instant;

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Exposure {
    /// events (default) | sessions | logs — or leave out and give `series` for the time-based kind
    #[serde(default)]
    pub dataset: Option<String>,
    #[serde(default)]
    pub filter: Option<String>,
    /// words for the sentence, after "sessions that …": "hit a JavaScript error"
    #[serde(default)]
    pub label: Option<String>,
    /// logs: the attribute that holds the id (`attrs.user.id`), and what it is: "user" | "session"
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub join: Option<String>,
    /// time-based: a series (and optional denominator) evaluated per bucket …
    #[serde(default)]
    pub series: Option<SeriesIn>,
    #[serde(default)]
    pub denominator: Option<SeriesIn>,
    /// … compared with a threshold: above (default) | below | …
    #[serde(default)]
    pub op: Option<String>,
    #[serde(default)]
    pub threshold: Option<f64>,
    /// a bucket needs this many rows behind the series to be judged (default 5)
    #[serde(default)]
    pub min_count: Option<f64>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Outcome {
    /// an event filter: the actor has at least one matching event
    #[serde(default)]
    pub filter: Option<String>,
    /// or a session measure: bounce | duration | pageviews | events
    #[serde(default)]
    pub measure: Option<String>,
    /// words for the sentence: "signed up"
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ImpactReq {
    pub from: f64,
    pub to: f64,
    /// session (default) | visitor | user
    #[serde(default)]
    pub actor: Option<String>,
    pub exposure: Exposure,
    pub outcome: Outcome,
    /// narrows who is looked at (a filter on sessions for the session actor, on events otherwise)
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub breakdown: Option<String>,
    /// any (default) | after: count the outcome only when it came after the first exposure
    #[serde(default)]
    pub order: Option<String>,
}

const CONFOUNDERS: [&str; 5] = ["device", "country", "source", "channel", "browser"];
const HOW: &str = "hour_of_week";

fn dim_label(d: &str) -> String {
    match d {
        HOW => "Hour of the week".into(),
        "entry_path" => "Entry page".into(),
        "utm_campaign" => "Campaign".into(),
        "os" => "OS".into(),
        other => cap(&other.replace('_', " ")),
    }
}

struct TimeExposure {
    bucket: Ms,
    bad: Vec<Ms>,
    judged: usize,
    words: String,
}

/// The buckets in which the series was past the threshold.
fn bad_buckets(app: &App, e: &Exposure, from: Ms, to: Ms) -> Result<TimeExposure> {
    let s = e.series.as_ref().ok_or_else(|| anyhow!("the exposure needs a series"))?;
    let threshold = e.threshold.ok_or_else(|| anyhow!("a time-based exposure needs a threshold"))?;
    let op = e.op.clone().unwrap_or_else(|| "above".into());
    if !["above", "above_or_equal", "below", "below_or_equal"].contains(&op.as_str()) {
        bail!("exposure.op must be above, above_or_equal, below or below_or_equal");
    }
    let span = to - from;
    let bucket = if span <= 33 * HOUR { MIN } else if span <= 6 * DAY { 5 * MIN } else if span <= 20 * DAY { 15 * MIN } else { HOUR };
    if span / bucket > 2000 {
        bail!("the range is too long for a time-based comparison: use at most 83 days");
    }
    let mut series = vec![json!({"key": "a", "dataset": s.dataset, "agg": s.agg, "field": s.field, "filter": s.filter})];
    // what the value rests on: the denominator, or the number of rows behind the series
    match &e.denominator {
        Some(d) => series.push(json!({"key": "b", "dataset": d.dataset, "agg": d.agg, "field": d.field, "filter": d.filter})),
        None => series.push(json!({"key": "b", "dataset": s.dataset, "agg": "count", "filter": s.filter})),
    }
    let req: crate::query::BatchReq = serde_json::from_value(json!({"from": from, "to": to, "interval": bucket, "queries": [{"id": "x", "shape": "timeseries", "series": series}]}))?;
    let out = crate::query::answer_quiet(app, &req.queries[0], &req)?;
    let times: Vec<Ms> = out["times"].as_array().map(|a| a.iter().filter_map(|v| v.as_i64()).collect()).unwrap_or_default();
    let vals = |k: &str| -> Vec<Option<f64>> {
        out["series"].as_array().and_then(|a| a.iter().find(|s| s["key"] == k)).and_then(|s| s["values"].as_array()).map(|a| a.iter().map(|v| v.as_f64()).collect()).unwrap_or_default()
    };
    let (a, b) = (vals("a"), vals("b"));
    let min_count = e.min_count.unwrap_or(5.0).max(1.0);
    let mut bad = Vec::new();
    let mut judged = 0;
    for (i, t) in times.iter().enumerate() {
        let (Some(x), Some(n)) = (a.get(i).copied().flatten(), b.get(i).copied().flatten()) else { continue };
        if n < min_count {
            continue;
        }
        let v = if e.denominator.is_some() { x / n } else { x };
        judged += 1;
        if crate::alerts::compare(&op, v, threshold) {
            bad.push(*t);
        }
    }
    let unit = if e.denominator.is_some() { Unit::Ratio } else if s.field.as_deref().is_some_and(|f| f.ends_with("_ms")) { Unit::Ms } else { Unit::Plain };
    let what = e.label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| {
        let name = match &e.denominator {
            Some(d) => format!("{} per {}", super::metric_label(s), super::metric_label(d).to_lowercase()),
            None => super::metric_label(s),
        };
        format!("{} was {} {}", name.to_lowercase(), crate::notify::condition_words(&op), fmt_unit(threshold, unit))
    });
    Ok(TimeExposure { bucket, bad, judged, words: what })
}

fn pct(v: f64) -> String {
    format!("{}%", fmt_pct(v * 100.0))
}

fn group_json(g: &Grp, binary: bool) -> J {
    let Some(m) = g.mean() else { return json!({"n": 0, "outcome": 0, "value": null, "lo": null, "hi": null}) };
    let (lo, hi) = if binary {
        stats::wilson(g.s, g.n)
    } else {
        let h = stats::Z95 * (g.var() / g.n).sqrt();
        (m - h, m + h)
    };
    json!({"n": num(g.n), "outcome": num(g.s), "value": num(m), "lo": num(lo), "hi": num(hi)})
}

fn cmp_json(c: &Option<Cmp>) -> J {
    match c {
        Some(c) => json!({"abs": num(c.diff), "lo": num(c.lo), "hi": num(c.hi), "p": opt_num(c.p), "enough": c.enough}),
        None => J::Null,
    }
}

fn p_words(p: f64) -> String {
    if p < 0.001 { "p < 0.001".into() } else { format!("p = {}", fmt_n((p * 1000.0).round() / 1000.0)) }
}

pub fn impact(app: &App, q: &ImpactReq) -> Result<J> {
    let (from, to) = (q.from as Ms, q.to as Ms);
    if to <= from {
        bail!("to must be after from");
    }
    let ev = dataset("events").unwrap();
    let se = dataset("sessions").unwrap();
    let actor = q.actor.as_deref().unwrap_or("session");
    let (pop_ds, noun, noun1) = match actor {
        "session" => (se, "sessions", "session"),
        "visitor" => (ev, "visitors", "visitor"),
        "user" => (ev, "signed-in users", "user"),
        other => bail!("unknown actor '{other}' (session, visitor or user)"),
    };
    let gf = filter::parse(q.filter.as_deref().unwrap_or(""))?.sql(pop_ds)?;
    let ex = &q.exposure;
    let kind = match (ex.series.is_some(), ex.dataset.as_deref()) {
        (true, _) => "time",
        (_, None | Some("events")) => "events",
        (_, Some("sessions")) => "sessions",
        (_, Some("logs")) => "logs",
        (_, Some(other)) => bail!("an exposure can be defined on events, sessions or logs, or as a series over time, not on '{other}': nothing in {other} says which visitor a row belongs to"),
    };
    let ex_filter = ex.filter.as_deref().unwrap_or("").trim();
    if kind != "time" && ex_filter.is_empty() {
        bail!("the exposure needs a filter");
    }
    let after = q.order.as_deref() == Some("after");

    // ---- the outcome
    let oc = &q.outcome;
    let (oc_sql, measure): (String, Option<&str>) = match (oc.filter.as_deref().map(str::trim).filter(|f| !f.is_empty()), oc.measure.as_deref()) {
        (Some(f), None) => (format!("coalesce({}, FALSE)", filter::parse(f)?.sql(ev)?), None),
        (None, Some(m)) if ["bounce", "duration", "pageviews", "events"].contains(&m) => {
            if actor != "session" {
                bail!("the outcome '{m}' is a property of a session: use the session actor");
            }
            ("FALSE".into(), Some(m))
        }
        (None, Some(m)) => bail!("unknown outcome measure '{m}' (bounce, duration, pageviews or events)"),
        _ => bail!("the outcome needs either a filter or a measure"),
    };
    let binary = measure.is_none() || measure == Some("bounce");
    let unit = match measure {
        None | Some("bounce") => Unit::Ratio,
        Some("duration") => Unit::Seconds,
        _ => Unit::Plain,
    };

    // ---- the exposure
    let mut notes: Vec<String> = Vec::new();
    let mut time: Option<TimeExposure> = None;
    let ex_ev_sql = if kind == "events" { format!("coalesce({}, FALSE)", filter::parse(ex_filter)?.sql(ev)?) } else { "FALSE".to_string() };
    let tail = to + 6 * HOUR; // a session that began inside the range may go on past its end
    let mut dims: Vec<String> = CONFOUNDERS.iter().map(|s| s.to_string()).collect();
    if let Some(b) = q.breakdown.as_deref().filter(|b| !b.is_empty()) {
        match pop_ds.field(b) {
            Some(f) if f.ty == FType::Str => {}
            _ => bail!("cannot break down by '{b}': it is not a dimension of {}", pop_ds.name),
        }
        if !dims.iter().any(|d| d == b) {
            dims.push(b.to_string());
        }
    }
    let x_sql: String = match kind {
        "events" => "te IS NOT NULL".into(),
        "sessions" => {
            if actor != "session" {
                bail!("an exposure on sessions needs the session actor");
            }
            "xs".into()
        }
        "logs" => {
            let lg = dataset("logs").unwrap();
            let lf = filter::parse(ex_filter)?.sql(lg)?;
            let join = ex.join.as_deref().unwrap_or("user");
            let key = ex.key.clone().unwrap_or_else(|| if join == "session" { "attrs.session_id".into() } else { "attrs.user.id".into() });
            let (kexpr, _) = filter::resolve(lg, &key)?;
            let sub = format!("(SELECT DISTINCT {kexpr} FROM logs WHERE ts >= {from} AND ts < {tail} AND {lf} AND {kexpr} IS NOT NULL)");
            notes.push(format!("Log lines are linked to {} by {key}; lines without it are not counted.", if join == "session" { "sessions" } else { "users" }));
            match (join, actor) {
                ("session", "session") => format!("CAST(a AS VARCHAR) IN {sub}"),
                ("user", "session") => format!("(uid <> '' AND uid IN {sub})"),
                ("user", "user") => format!("a IN {sub}"),
                _ => bail!("logs can be linked to users (actor user or session) or to sessions (actor session)"),
            }
        }
        _ => {
            if actor != "session" {
                bail!("a time-based exposure compares sessions by when they started: use the session actor");
            }
            let t = bad_buckets(app, ex, from, to)?;
            let x = if t.bad.is_empty() { "FALSE".to_string() } else { format!("(ts - ts % {}) IN ({})", t.bucket, t.bad.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(", ")) };
            dims.insert(0, HOW.to_string());
            time = Some(t);
            x
        }
    };
    let y_sql: String = match measure {
        None if after => "CASE WHEN tl IS NOT NULL AND (te IS NULL OR tl > te) THEN 1.0 ELSE 0.0 END".into(),
        None => "CASE WHEN tl IS NOT NULL THEN 1.0 ELSE 0.0 END".into(),
        Some("bounce") => "coalesce(bounce, 0)".into(),
        Some("duration") => "coalesce(duration_ms, 0) / 1000.0".into(),
        Some("pageviews") => "coalesce(pageviews, 0)".into(),
        _ => "coalesce(events, 0)".into(),
    };
    if after && kind != "events" {
        notes.push("\"After\" needs an exposure defined by an event; the order was not applied.".into());
    }

    // ---- one statement: every actor with its group, outcome and dimensions, counted per grouping set
    let k = dims.len();
    let dcol = |i: usize| format!("d{i}");
    let j_sql = if actor == "session" {
        let dsel: Vec<String> = dims
            .iter()
            .enumerate()
            .map(|(i, d)| if d == HOW { format!("CAST(((ts + {}) // {HOUR}) % 168 AS VARCHAR) AS d{i}", app.off) } else { format!("coalesce(CAST({d} AS VARCHAR), '') AS d{i}") })
            .collect();
        let xs = if kind == "sessions" { format!("coalesce({}, FALSE)", filter::parse(ex_filter)?.sql(se)?) } else { "FALSE".into() };
        let need_ev = kind == "events" || measure.is_none();
        let evs = if need_ev {
            format!(
                "LEFT JOIN (SELECT session_id AS a, min(ts) FILTER (WHERE {ex_ev_sql}) AS te, max(ts) FILTER (WHERE {oc_sql}) AS tl FROM events WHERE ts >= {from} AND ts < {tail} AND ({ex_ev_sql} OR {oc_sql}) GROUP BY 1) e USING (a)"
            )
        } else {
            "CROSS JOIN (SELECT NULL::BIGINT AS te, NULL::BIGINT AS tl) e".to_string()
        };
        format!(
            "WITH pop AS (SELECT session_id AS a, ts, coalesce(user_id, '') AS uid, {}, bounce, duration_ms, pageviews, events, {xs} AS xs FROM sessions WHERE ts >= {from} AND ts < {to} AND {gf}),\n \
             j AS (SELECT {}, ({x_sql}) AS x, {y_sql} AS y FROM pop {evs})",
            dsel.join(", "),
            (0..k).map(dcol).collect::<Vec<_>>().join(", ")
        )
    } else {
        let (acol, ok) = if actor == "user" { ("user_id", "user_id <> ''") } else { ("visitor_id", "TRUE") };
        let dsel: Vec<String> = dims.iter().enumerate().map(|(i, d)| format!("coalesce(arg_min(CAST({d} AS VARCHAR), ts), '') AS d{i}")).collect();
        format!(
            "WITH pop AS (SELECT {acol} AS a, {}, min(ts) FILTER (WHERE {ex_ev_sql}) AS te, max(ts) FILTER (WHERE {oc_sql}) AS tl FROM events WHERE ts >= {from} AND ts < {to} AND {ok} AND {gf} GROUP BY 1),\n \
             j AS (SELECT {}, ({x_sql}) AS x, {y_sql} AS y FROM pop)",
            dsel.join(", "),
            (0..k).map(dcol).collect::<Vec<_>>().join(", ")
        )
    };
    let sets: Vec<String> = std::iter::once("(x)".to_string()).chain((0..k).map(|i| format!("(x, d{i})"))).collect();
    let sql = format!(
        "{j_sql}\nSELECT GROUPING({}) AS gid, {}, x, count(*) AS n, sum(y) AS s, sum(y * y) AS ss FROM j GROUP BY GROUPING SETS ({})",
        (0..k).map(dcol).collect::<Vec<_>>().join(", "),
        (0..k).map(dcol).collect::<Vec<_>>().join(", "),
        sets.join(", ")
    );
    let t = app.db.read(&sql)?;
    let all_mask: i64 = (1i64 << k) - 1;
    let mut total = (Grp::default(), Grp::default());
    let mut per: Vec<AHashMap<String, (Grp, Grp)>> = vec![AHashMap::new(); k];
    for r in &t.rows {
        let gid = r[0].as_i64().unwrap_or(all_mask);
        let exposed = matches!(r[1 + k], crate::db::V::B(true));
        let g = Grp { n: r[2 + k].as_f64().unwrap_or(0.0), s: r[3 + k].as_f64().unwrap_or(0.0), ss: r[4 + k].as_f64().unwrap_or(0.0) };
        let slot = |pair: &mut (Grp, Grp)| if exposed { pair.0.add(&g) } else { pair.1.add(&g) };
        if gid == all_mask {
            slot(&mut total);
        } else if let Some(i) = (0..k).find(|i| gid == all_mask - (1i64 << (k - 1 - i))) {
            slot(per[i].entry(r[1 + i].key()).or_default());
        }
    }
    let (a, b) = total;
    let crude = stats::compare(&a, &b, binary);

    // ---- words
    let ex_words = match (&time, ex.label.as_deref().map(str::trim).filter(|l| !l.is_empty())) {
        (Some(t), _) => format!("started while {}", t.words),
        (None, Some(l)) => l.to_string(),
        (None, None) if kind == "sessions" => format!("match {ex_filter}"),
        (None, None) if kind == "logs" => format!("appear in log lines matching {ex_filter}"),
        (None, None) => format!("have an event matching {ex_filter}"),
    };
    let oc_words = match (oc.label.as_deref().map(str::trim).filter(|l| !l.is_empty()), measure) {
        (Some(l), _) => l.to_string(),
        (None, Some("bounce")) => "bounced".into(),
        (None, Some("duration")) => "visit length".into(),
        (None, Some("pageviews")) => "pages per visit".into(),
        (None, Some(_)) => "events per visit".into(),
        (None, None) => format!("had an event matching {}", oc.filter.as_deref().unwrap_or("").trim()),
    };
    let val = |v: f64| if binary { pct(v) } else { fmt_unit(v, unit) };
    let gap = |d: f64| if binary { format!("{} points", fmt_pct(d.abs() * 100.0)) } else { fmt_unit(d.abs(), unit) };
    let signed = |d: f64| if binary { format!("{}{}", if d < 0.0 { "−" } else { "+" }, fmt_pct(d.abs() * 100.0)) } else { format!("{}{}", if d < 0.0 { "−" } else { "+" }, fmt_unit(d.abs(), unit)) };
    let range = |c: &Cmp| if binary { format!("{} to {} points", signed(c.lo), signed(c.hi)) } else { format!("{} to {}", signed(c.lo), signed(c.hi)) };
    // Time-based: what counts is the comparison inside the same hours of the week, where busy
    // afternoons are not set against quiet nights.
    let same_hours: Option<(Cmp, f64)> = time.as_ref().and_then(|_| dims.iter().position(|d| d == HOW)).and_then(|i| stats::stratified(&per[i].values().copied().collect::<Vec<_>>(), binary));
    let (verdict, sentence, detail) = match (&crude, a.mean(), b.mean()) {
        _ if time.as_ref().is_some_and(|t| t.bad.is_empty()) => {
            let t = time.as_ref().unwrap();
            ("no_exposure", format!("In this range there was no time when {}.", t.words), format!("{} buckets of {} were looked at.", fmt_n(t.judged as f64), crate::notify::fmt_duration(t.bucket / 1000)))
        }
        (Some(c), Some(m1), Some(m2)) => {
            let s = if binary {
                format!("{} of {noun} that {ex_words} {oc_words}, against {} of the others: {} {}.", pct(m1), pct(m2), gap(c.diff), if c.diff < 0.0 { "lower" } else { "higher" })
            } else {
                format!("Average {oc_words} was {} for {noun} that {ex_words}, against {} for the others: {} {}.", val(m1), val(m2), gap(c.diff), if c.diff < 0.0 { "lower" } else { "higher" })
            };
            if !c.enough {
                let small = if a.n < b.n { a.n } else { b.n };
                (
                    "not_enough_data",
                    s,
                    format!(
                        "Not enough data to say whether this is more than chance: the smaller group has {} {}. At least 30 in each group are needed{}.",
                        fmt_n(small),
                        if small == 1.0 { noun1 } else { noun },
                        if binary { ", and enough of them on each side of the outcome" } else { "" }
                    ),
                )
            } else if let (true, Some((h, _))) = (time.is_some(), &same_hours) {
                if !h.enough {
                    ("not_enough_data", s, format!("Within the same hours of the week there are too few {noun} on one side to compare (the difference there is {}). The plain comparison above mixes in the time of day.", gap(h.diff)))
                } else if h.lo > 0.0 || h.hi < 0.0 {
                    ("different", s, format!("Within the same hours of the week the difference is {}, 95% interval {}. A gap this size would be unusual if there were no real difference{}.", gap(h.diff), range(h), h.p.map(|p| format!(" ({})", p_words(p))).unwrap_or_default()))
                } else {
                    ("no_clear_difference", s, format!("Within the same hours of the week the difference is {}, 95% interval {}, which includes zero: once the time of day and week is taken out, this data cannot tell the gap apart from chance.", gap(h.diff), range(h)))
                }
            } else if c.lo > 0.0 || c.hi < 0.0 {
                ("different", s, format!("The 95% interval for the difference is {}. A gap this size would be unusual if there were no real difference{}.", range(c), c.p.map(|p| format!(" ({})", p_words(p))).unwrap_or_default()))
            } else {
                ("no_clear_difference", s, format!("The 95% interval for the difference is {}, which includes zero: this data cannot tell the gap apart from chance.", range(c)))
            }
        }
        _ => {
            let (which, n) = if a.n == 0.0 { ("No", noun) } else { ("All", noun) };
            ("not_enough_data", format!("{which} {n} in this range {ex_words}, so there is nothing to compare."), format!("{} {noun} were looked at.", fmt_n(a.n + b.n)))
        }
    };
    let caveat = if time.is_some() {
        format!(
            "This is a correlation, not proof. Minutes are compared, not people: nothing in this data links a request to a visitor. Busy minutes differ from quiet ones in many ways, so the comparison is repeated within the same hours of the week below. {} that start in the same minute are not independent of each other, which makes the interval narrower than it should be.",
            cap(noun)
        )
    } else {
        format!(
            "This is a correlation, not proof. {} that {ex_words} can differ from the others in ways that also change the outcome: their device, country, or where they came from. The comparison is repeated below with each of those held constant.",
            cap(noun)
        )
    };
    if actor == "visitor" {
        notes.push("A visitor is one person on one day: visitor ids change at midnight.".into());
    }

    // ---- each dimension held constant
    let dim_json = |i: usize, full: bool| -> J {
        let d = &dims[i];
        let m = &per[i];
        let strata: Vec<(Grp, Grp)> = m.values().copied().collect();
        let adj = stats::stratified(&strata, binary);
        // how differently the two groups are spread over this dimension (0 = alike, 1 = no overlap)
        let imbalance = if a.n > 0.0 && b.n > 0.0 { 0.5 * strata.iter().map(|(x, y)| (x.n / a.n - y.n / b.n).abs()).sum::<f64>() } else { 0.0 };
        let mut vals: Vec<(&String, &(Grp, Grp))> = m.iter().collect();
        vals.sort_by(|x, y| (y.1 .0.n + y.1 .1.n).partial_cmp(&(x.1 .0.n + x.1 .1.n)).unwrap_or(std::cmp::Ordering::Equal).then_with(|| x.0.cmp(y.0)));
        let most = vals.iter().max_by(|x, y| (x.1 .0.n / a.n.max(1.0) - x.1 .1.n / b.n.max(1.0)).abs().partial_cmp(&(y.1 .0.n / a.n.max(1.0) - y.1 .1.n / b.n.max(1.0)).abs()).unwrap_or(std::cmp::Ordering::Equal));
        let label = dim_label(d);
        let mut note = String::new();
        let mut summary = String::new();
        if let (Some((ad, used)), Some(c)) = (&adj, &crude) {
            let what = if d == HOW { "Comparing only the same hours of the week".to_string() } else { format!("With {} held constant", label.to_lowercase()) };
            let pts = if binary { " points" } else { "" };
            summary = format!("{what} the difference is {}{pts} ({}); it was {}{pts} before.", signed(ad.diff), range(ad), signed(c.diff));
            if ad.diff * c.diff < 0.0 && (c.lo > 0.0 || c.hi < 0.0) && (ad.lo > 0.0 || ad.hi < 0.0) {
                note += "The direction reverses.";
            } else if c.diff.abs() > 0.0 && ad.diff.abs() < 0.5 * c.diff.abs() && (c.lo > 0.0 || c.hi < 0.0) {
                note += &format!("More than half of the gap goes away: much of it is {}.", if d == HOW { "the time of day or week".to_string() } else { format!("a difference in {}", label.to_lowercase()) });
            }
            if *used < 0.9 {
                note += &if d == HOW { format!(" Only {} of {noun} fall in hours of the week that have both kinds of minutes.", pct(*used)) } else { format!(" Only {} of {noun} are in values that have both groups.", pct(*used)) };
            }
            if let (Some((v, (x, y))), true) = (most, imbalance >= 0.15 && d != HOW) {
                note += &format!(" The groups differ here: {} is {} of those that {ex_words} and {} of the others.", if v.is_empty() { "(none)" } else { v.as_str() }, pct(x.n / a.n.max(1.0)), pct(y.n / b.n.max(1.0)));
            }
        }
        json!({
            "dim": d, "label": label,
            "imbalance": num((imbalance * 1000.0).round() / 1000.0),
            "adjusted": cmp_json(&adj.map(|x| x.0)),
            "coverage": adj.map(|x| num((x.1 * 1000.0).round() / 1000.0)).unwrap_or(J::Null),
            "summary": summary,
            "note": note.trim(),
            "groups": if d == HOW && !full { vec![] } else { vals.iter().take(if full { 12 } else { 6 }).map(|(v, (x, y))| json!({
                "value": v, "exposed": group_json(x, binary), "control": group_json(y, binary), "difference": cmp_json(&stats::compare(x, y, binary)),
            })).collect::<Vec<_>>() },
        })
    };
    let confounders: Vec<J> = (0..k).filter(|i| CONFOUNDERS.contains(&dims[*i].as_str()) || dims[*i] == HOW).map(|i| dim_json(i, false)).collect();
    let breakdown = q.breakdown.as_deref().filter(|b| !b.is_empty()).and_then(|b| dims.iter().position(|d| d == b)).map(|i| dim_json(i, true));
    let relative = match (a.mean(), b.mean()) {
        (Some(x), Some(y)) if y.abs() > 1e-12 => Some(x / y - 1.0),
        _ => None,
    };
    let mut out = json!({
        "actor": actor, "noun": noun, "kind": kind,
        "exposure": {"label": ex_words, "filter": ex.filter, "dataset": if kind == "time" { ex.series.as_ref().map(|s| s.dataset.clone()) } else { Some(kind.to_string()) }},
        "outcome": {"label": oc_words, "filter": oc.filter, "measure": oc.measure, "type": if binary { "rate" } else { "mean" }, "unit": unit},
        "exposed": group_json(&a, binary),
        "control": group_json(&b, binary),
        "difference": cmp_json(&crude),
        "same_hours": cmp_json(&same_hours.map(|x| x.0)),
        "relative": opt_num(relative),
        "verdict": verdict,
        "sentence": sentence,
        "detail": detail,
        "caveat": caveat,
        "confounders": confounders,
        "breakdown": breakdown,
        "notes": notes,
    });
    if let Some(t) = &time {
        out["time"] = json!({"bucket_ms": t.bucket, "buckets_judged": t.judged, "buckets_exposed": t.bad.len(), "condition": t.words});
    }
    Ok(out)
}

pub async fn impact_handler(St(app): St, scope: crate::projects::Scope, Json(mut q): Json<ImpactReq>) -> Res {
    q.filter = Some(scope.with(crate::schema::dataset("events").unwrap(), q.filter.as_deref()));
    let t0 = Instant::now();
    let mut out = blocking(move || impact(&app, &q)).await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

/// Attributes of recent log lines that could link them to a user or a session.
pub fn log_join_keys(app: &App, from: Ms, to: Ms) -> Vec<J> {
    const CANDIDATES: [(&str, &str); 6] = [("attrs.user.id", "user"), ("attrs.user_id", "user"), ("attrs.enduser.id", "user"), ("attrs.session.id", "session"), ("attrs.session_id", "session"), ("attrs.visitor_id", "session")];
    let lg = dataset("logs").unwrap();
    let cols: Vec<String> = CANDIDATES.iter().filter_map(|(k, _)| filter::resolve(lg, k).ok().map(|(c, _)| format!("count({c})"))).collect();
    let Ok(t) = app.db.read(&format!("SELECT {} FROM (SELECT attrs FROM logs WHERE ts >= {from} AND ts < {to} ORDER BY ts DESC LIMIT 20000)", cols.join(", "))) else { return vec![] };
    let Some(r) = t.rows.first() else { return vec![] };
    CANDIDATES.iter().zip(r).filter(|(_, v)| v.as_f64().unwrap_or(0.0) > 0.0).map(|((k, j), v)| json!({"key": k, "join": j, "lines": v.json()})).collect()
}
