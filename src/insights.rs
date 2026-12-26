//! Insights (docs/API.md §14): questions that are more than one aggregation
//! and that cross product behaviour with system behaviour.
//!
//! - **Explain a change** (this file): why did a number move? Every sensible
//!   dimension of the dataset is grouped for the two windows through the
//!   planner (so rollups answer it), each value's part in the change is
//!   computed, and the values are ranked across all dimensions.
//! - **Impact** (`impact.rs`): does an outcome differ between actors who did or
//!   met something and those who did not? With honest intervals.
//! - **What is unusual** (`feed.rs`): a background job that compares the key
//!   series with a seasonal baseline and keeps a feed of findings.
//!
//! No model, no guessing: the sentences are templates filled with numbers.

pub mod feed;
pub mod impact;
pub mod stats;

use crate::api::{blocking, ms_since, Res, St};
use crate::app::{now_ms, App};
use crate::db::{num, opt_num};
use crate::filter::{self, Expr};
use crate::query::plan::{self, Agg, Ctx, Series, Shape};
use crate::schema::*;
use ahash::{AHashMap, AHashSet};
use anyhow::{anyhow, bail, Result};
use axum::Json;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

// ------------------------------------------------------------------ helpers

/// A series as `/api/query` takes it.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct SeriesIn {
    pub dataset: String,
    pub agg: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl SeriesIn {
    pub fn new(dataset: &str, agg: &str, field: Option<&str>, filter: &str) -> SeriesIn {
        SeriesIn { dataset: dataset.into(), agg: agg.into(), field: field.map(String::from), filter: (!filter.is_empty()).then(|| filter.to_string()), label: None }
    }
    pub fn filter_str(&self) -> &str {
        self.filter.as_deref().unwrap_or("").trim()
    }
}

pub fn to_series(s: &SeriesIn, global: &Expr) -> Result<Series> {
    let ds_idx = DATASETS.iter().position(|d| d.name == s.dataset && d.view_sql.is_none()).ok_or_else(|| anyhow!("unknown dataset '{}'", s.dataset))?;
    let ds = &DATASETS[ds_idx];
    let agg = Agg::parse(&s.agg)?;
    let f = filter::and(filter::parse(s.filter_str())?, global.clone());
    f.sql(ds)?;
    let field = s.field.clone().filter(|f| !f.is_empty());
    if let Some(fl) = &field {
        filter::resolve(ds, fl)?;
    }
    if matches!(agg, Agg::Sum | Agg::Avg | Agg::Min | Agg::Max | Agg::P(_)) && field.is_none() {
        bail!("{} needs a field", s.agg);
    }
    if agg == Agg::Uniq && field.is_none() && ds.default_uniq.is_none() {
        bail!("uniq needs a field in dataset {}", ds.name);
    }
    Ok(Series { ds, ds_idx, agg, field, filter: f, filter_key: String::new() })
}

/// 12,345 · 3.4 · 0.012
pub fn fmt_n(v: f64) -> String {
    if !v.is_finite() {
        return "n/a".into();
    }
    let a = v.abs();
    let decimals = if a >= 1000.0 || (v.fract() == 0.0) { 0 } else if a >= 100.0 { 1 } else if a >= 1.0 { 2 } else { 3 };
    let s = format!("{a:.decimals$}");
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), f.trim_end_matches('0').to_string()),
        None => (s, String::new()),
    };
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push('.');
        out += &frac;
    }
    if v < 0.0 && out != "0" { format!("−{out}") } else { out }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Plain,
    /// a share between 0 and 1, shown as a percentage
    Ratio,
    /// already a percentage
    Percent,
    Ms,
    Seconds,
}

pub fn fmt_unit(v: f64, u: Unit) -> String {
    match u {
        Unit::Plain => fmt_n(v),
        Unit::Ratio => format!("{}%", fmt_pct(v * 100.0)),
        Unit::Percent => format!("{}%", fmt_pct(v)),
        Unit::Ms => {
            if v.abs() >= 10_000.0 {
                format!("{} s", fmt_n((v / 100.0).round() / 10.0))
            } else {
                format!("{} ms", fmt_n(if v.abs() >= 10.0 { v.round() } else { v }))
            }
        }
        Unit::Seconds => format!("{} s", fmt_n((v * 10.0).round() / 10.0)),
    }
}

/// A percentage with one decimal below 100 and none above.
pub fn fmt_pct(p: f64) -> String {
    let a = p.abs();
    let s = if a >= 100.0 { format!("{a:.0}") } else if a >= 1.0 { format!("{a:.1}") } else { format!("{a:.2}") };
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if p < 0.0 && s != "0" { format!("−{s}") } else { s }
}

/// `field:value` in the filter language, quoted when the value needs it.
pub fn term(dim: &str, value: &str) -> String {
    let plain = !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || "_./@-".contains(c)) && !matches!(value, "OR" | "AND" | "NOT");
    if plain {
        format!("{dim}:{value}")
    } else {
        format!("{dim}:\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// AND filters together; a part with a top-level OR is put in parentheses.
pub fn join_filters(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| if p.split_whitespace().any(|w| w == "OR") && !(p.starts_with('(') && p.ends_with(')') && p.matches('(').count() == 1) { format!("({p})") } else { p.to_string() })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The value a top-level `field:value` term holds the field to, if there is one.
pub fn pinned_value(e: &Expr, field: &str) -> Option<String> {
    match e {
        Expr::And(v) => v.iter().find_map(|x| pinned_value(x, field)),
        Expr::In(f, vals) if f == field && vals.len() == 1 => Some(vals[0].clone()),
        _ => None,
    }
}

type Job<'a, T> = Box<dyn FnOnce() -> T + Send + 'a>;

/// Run jobs on a few threads; results come back in order.
pub fn par<'a, T: Send>(jobs: Vec<Job<'a, T>>, workers: usize) -> Vec<T> {
    let n = jobs.len();
    if n <= 1 {
        return jobs.into_iter().map(|j| j()).collect();
    }
    let queue: Vec<Mutex<Option<Job<'a, T>>>> = jobs.into_iter().map(|j| Mutex::new(Some(j))).collect();
    let slots: Vec<Mutex<Option<T>>> = (0..n).map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for _ in 0..workers.clamp(1, n) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= n {
                    break;
                }
                if let Some(job) = queue[i].lock().take() {
                    *slots[i].lock() = Some(job());
                }
            });
        }
    });
    slots.into_iter().map(|s| s.into_inner().expect("job ran")).collect()
}

struct Got {
    rows: Vec<(String, f64)>,
    source: String,
}

/// One planned statement: the series grouped by at most one field over [from, to).
fn run_plan(app: &App, s: &Series, group: Option<&str>, extra: Option<&Expr>, from: Ms, to: Ms, limit: Option<usize>) -> Result<Got> {
    let groups: Vec<String> = group.map(String::from).into_iter().collect();
    // the watermarks must not move between planning and reading (as query::Exec::run does)
    let wm = app.wm.read();
    let ctx = Ctx { off: app.off, wm: *wm, now: now_ms(), raw_only: false, app: app.uid };
    let p = plan::plan(s, &Shape { groups: &groups, bucket: None, from, to, order: limit.map(|n| (true, n)) }, extra, &ctx)?;
    let t = app.db.read(&p.sql)?;
    drop(wm);
    let ng = groups.len();
    let mut rows: Vec<(String, f64)> = Vec::with_capacity(t.rows.len());
    for r in &t.rows {
        let Some(v) = r.get(ng).and_then(|v| v.as_f64()) else { continue };
        let k = if ng == 1 { r[0].key() } else { String::new() };
        rows.push((k, v));
    }
    Ok(Got { rows, source: p.source })
}

/// Where the planner would read this from, without running it.
fn peek(app: &App, s: &Series, group: Option<&str>, extra: Option<&Expr>, from: Ms, to: Ms) -> Result<String> {
    let groups: Vec<String> = group.map(String::from).into_iter().collect();
    let wm = *app.wm.read();
    let ctx = Ctx { off: app.off, wm, now: now_ms(), raw_only: false, app: app.uid };
    Ok(plan::plan(s, &Shape { groups: &groups, bucket: None, from, to, order: Some((true, 10)) }, extra, &ctx)?.source)
}

// --------------------------------------------------------------- the measure

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// counts and sums: the parts add up to the total
    Additive,
    /// an average or a ratio: each part has a weight and its own value
    Mix,
    /// percentiles, min, max: no parts that add up; the biggest movers are shown
    Movers,
}

/// What one value of a dimension measured in one window. Additive: `v`. Mix: `v` is the
/// numerator and `n` the denominator. Movers: `v` is the value and `n` the row count.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Cell {
    pub v: f64,
    pub n: f64,
}

impl Cell {
    pub fn value(&self, mode: Mode) -> Option<f64> {
        match mode {
            Mode::Additive | Mode::Movers => Some(self.v),
            Mode::Mix => (self.n > 0.0).then(|| self.v / self.n),
        }
    }
}

struct Measure {
    mode: Mode,
    main: Series,
    /// Mix: the denominator. Movers: the row count.
    second: Option<Series>,
    /// counts → per second for `rate`
    scale: f64,
}

const TOP: usize = 400;

impl Measure {
    fn fetch(&self, app: &App, dim: Option<&str>, extra: Option<&Expr>, w: (Ms, Ms)) -> Result<(AHashMap<String, Cell>, Vec<String>, bool)> {
        let limit = dim.map(|_| TOP);
        let a = run_plan(app, &self.main, dim, extra, w.0, w.1, limit)?;
        let mut truncated = a.rows.len() >= TOP;
        let mut sources = vec![a.source];
        let mut out: AHashMap<String, Cell> = AHashMap::new();
        for (k, v) in a.rows {
            let c = out.entry(k).or_default();
            if self.mode == Mode::Movers { c.v = v } else { c.v += v * self.scale }
        }
        if let Some(sec) = &self.second {
            let b = run_plan(app, sec, dim, extra, w.0, w.1, limit)?;
            truncated |= b.rows.len() >= TOP;
            sources.push(b.source);
            for (k, v) in b.rows {
                // a value that is in the denominator but not in the numerator has a numerator of zero;
                // for movers a value without a reading is left out
                if self.mode == Mode::Mix {
                    out.entry(k).or_default().n += v;
                } else if let Some(c) = out.get_mut(&k) {
                    c.n += v;
                }
            }
        }
        Ok((out, sources, truncated))
    }
}

// ------------------------------------------------------------------- scoring

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scored {
    /// this value's part of the change (for movers: its own change)
    pub contribution: f64,
    /// contribution / total change (None when the total did not move, and for movers)
    pub share: Option<f64>,
    /// the part of the contribution that the overall movement does not already explain
    pub surprise: f64,
    pub score: f64,
}

fn finish(contribution: f64, surprise: f64, delta: f64, base: f64, weight: f64) -> Scored {
    // a total that hardly moved still has a scale: 2% of its size
    let denom = delta.abs().max(0.02 * base.abs()).max(1e-12);
    let same_way = contribution * delta >= 0.0;
    // Both must be large: a value that accounts for much of the change (contribution) and
    // that moved differently from the rest (surprise). The geometric mean is zero when
    // either is — the big country that fell like everything else, and equally the value
    // that merely stood still while the rest fell.
    let strength = (surprise.abs() * contribution.abs()).sqrt();
    Scored { contribution, share: (delta.abs() > 1e-12).then(|| contribution / delta), surprise, score: strength / denom * if same_way { 1.0 } else { 0.6 } * weight }
}

/// A value of an additive measure: `prev → cur` while the total went `t0 → t1`. Had the
/// value simply moved with the total it would be at `prev × t1/t0`; the distance from
/// there is what makes it an explanation. So a big value that fell like everything else
/// scores zero, and of two values that account for the same change the narrower one
/// (less of it was expected to move) scores higher.
pub fn score_additive(prev: f64, cur: f64, t0: f64, t1: f64) -> Scored {
    let expected = if t0 > 0.0 { prev * t1 / t0 } else { prev };
    finish(cur - prev, cur - expected, t1 - t0, t0.abs().max(t1.abs()), 1.0)
}

/// A value of an average or ratio. With weight w (its share of the denominator) and its
/// own value a, the value's part of the change is w1·(a1 − A0) − w0·(a0 − A0), where A0 is
/// the overall value before: the parts add up to A1 − A0 exactly. Had every value shifted
/// like the total with unchanged weights, its part would be w0·(A1 − A0).
pub fn score_mix(c0: Cell, c1: Cell, t0: Cell, t1: Cell) -> Option<Scored> {
    if t0.n <= 0.0 || t1.n <= 0.0 {
        return None;
    }
    let (a0, a1) = (t0.v / t0.n, t1.v / t1.n);
    let (w0, w1) = (c0.n / t0.n, c1.n / t1.n);
    let v0 = if c0.n > 0.0 { c0.v / c0.n } else { a0 };
    let v1 = if c1.n > 0.0 { c1.v / c1.n } else { a0 };
    let contribution = w1 * (v1 - a0) - w0 * (v0 - a0);
    Some(finish(contribution, contribution - w0 * (a1 - a0), a1 - a0, a0, 1.0))
}

/// A value of a measure that has no parts (a percentile): its own change, weighted by the
/// square root of its share of the rows so a route with three requests does not lead.
pub fn score_mover(c0: Cell, c1: Cell, t0: Cell, t1: Cell) -> Option<Scored> {
    if c0.n < 30.0 || c1.n < 30.0 || t0.n + t1.n <= 0.0 {
        return None;
    }
    let w = ((c0.n + c1.n) / (t0.n + t1.n)).clamp(0.0, 1.0).sqrt();
    let mut s = finish(c1.v - c0.v, c1.v - c0.v, t1.v - t0.v, t0.v, w);
    s.share = None;
    Some(s)
}

#[derive(Clone, Debug)]
pub struct Cand {
    /// (dimension, value) pairs that isolate the rows
    pub terms: Vec<(String, String)>,
    pub prev: Cell,
    pub cur: Cell,
    pub s: Scored,
    /// other findings that turned out to be (mostly) the same rows
    pub also: Vec<(Vec<(String, String)>, &'static str, bool)>,
}

impl Cand {
    fn key(&self) -> String {
        let mut t: Vec<String> = self.terms.iter().map(|(d, v)| format!("{d}\u{1f}{v}")).collect();
        t.sort();
        t.join("\u{1e}")
    }
}

/// Score every value of one dimension (inside `parent`, for the second level).
pub fn rank_dim(mode: Mode, dim: &str, prev: &AHashMap<String, Cell>, cur: &AHashMap<String, Cell>, t0: Cell, t1: Cell, parent: &[(String, String)]) -> Vec<Cand> {
    let keys: AHashSet<&String> = prev.keys().chain(cur.keys()).collect();
    let mut out = Vec::new();
    for k in keys {
        let (c0, c1) = (prev.get(k).copied().unwrap_or_default(), cur.get(k).copied().unwrap_or_default());
        let s = match mode {
            Mode::Additive => {
                if c0.v == 0.0 && c1.v == 0.0 {
                    continue;
                }
                Some(score_additive(c0.v, c1.v, t0.v, t1.v))
            }
            Mode::Mix => {
                if c0.n == 0.0 && c1.n == 0.0 {
                    continue;
                }
                score_mix(c0, c1, t0, t1)
            }
            Mode::Movers => score_mover(c0, c1, t0, t1),
        };
        let Some(s) = s else { continue };
        // a value that is (nearly) everything is the total under another name
        let whole = |c: f64, t: f64| t > 0.0 && c >= 0.97 * t;
        if parent.is_empty() && ((mode == Mode::Additive && whole(c0.v, t0.v) && whole(c1.v, t1.v)) || (mode != Mode::Additive && whole(c0.n, t0.n) && whole(c1.n, t1.n))) {
            continue;
        }
        let mut terms = parent.to_vec();
        terms.push((dim.to_string(), k.clone()));
        out.push(Cand { terms, prev: c0, cur: c1, s, also: Vec::new() });
    }
    out
}

/// Are two findings about the same size, so that they might be the same rows?
fn similar(a: &Cand, b: &Cand, mode: Mode) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() <= 0.12 * x.abs().max(y.abs()) + 1e-9;
    let size = |c: &Cell| if mode == Mode::Additive { c.v } else { c.n };
    a.s.contribution * b.s.contribution > 0.0 && near(size(&a.prev), size(&b.prev)) && near(size(&a.cur), size(&b.cur))
}

/// Order the candidates and fold away the redundant ones:
/// - a pair of the same size that `same_rows` confirms (Some(true)) is one finding with
///   the other noted; a pair that could not be checked (None) stays two findings;
/// - a one-dimension finding is folded into a two-dimension finding inside it that
///   accounts for most of its contribution.
pub fn fold(mut cands: Vec<Cand>, mode: Mode, limit: usize, same_rows: &dyn Fn(&Cand, &Cand) -> Option<bool>) -> Vec<Cand> {
    cands.sort_by(|a, b| b.s.score.partial_cmp(&a.s.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.key().cmp(&b.key())));
    let mut seen: AHashSet<String> = AHashSet::new();
    cands.retain(|c| seen.insert(c.key()));
    let mut out: Vec<Cand> = Vec::new();
    let mut checks = 0;
    'next: for c in cands {
        if out.len() >= limit && c.s.score < out.last().map(|l| l.s.score).unwrap_or(0.0) * 0.5 {
            break;
        }
        for kept in out.iter_mut() {
            // the kept finding is a narrower slice of this one and carries most of its contribution
            let inside = kept.terms.len() > c.terms.len() && c.terms.iter().all(|t| kept.terms.contains(t));
            if inside && kept.s.contribution * c.s.contribution > 0.0 && kept.s.contribution.abs() >= 0.7 * c.s.contribution.abs() {
                kept.also.push((c.terms.clone(), "contains", true));
                continue 'next;
            }
            // two findings of the same size that do not contradict each other (the same dimension
            // with two different values) may be one set of rows under two names: source Direct
            // and channel direct, alone or each inside the same country
            let contradict = c.terms.iter().any(|(d, v)| kept.terms.iter().any(|(kd, kv)| kd == d && kv != v));
            if !contradict && c.terms.len() == kept.terms.len() && similar(kept, &c, mode) && checks < 12 {
                checks += 1;
                match same_rows(kept, &c) {
                    Some(true) => {
                        kept.also.push((c.terms.clone(), "same_rows", true));
                        continue 'next;
                    }
                    Some(false) => {}
                    // could not be checked without reading raw rows: two findings, not a guess
                    None => {}
                }
            }
        }
        if out.len() < limit {
            out.push(c);
        }
    }
    out
}

// --------------------------------------------------------------------- words

fn dim_label(ds: &Dataset, dim: &str) -> String {
    match ds.field(dim) {
        Some(f) => f.label.to_string(),
        None => dim.split_once('.').map(|x| x.1).unwrap_or(dim).to_string(),
    }
}

fn show(v: &str) -> &str {
    if v.is_empty() { "(none)" } else { v }
}

fn phrase(dim: &str, v: &str, noun: &str) -> String {
    if v.is_empty() {
        let what = match dim {
            "referrer_host" => "referrer".to_string(),
            "utm_campaign" => "campaign".to_string(),
            "path" | "entry_path" | "exit_path" => "page".to_string(),
            d => d.split_once('.').map(|x| x.1).unwrap_or(d).replace('_', " "),
        };
        return format!("with no {what}");
    }
    let v = show(v);
    match dim {
        "name" if !noun.ends_with("events") => format!("with a {v} event"),
        "device" | "os" | "platform" | "host" => format!("on {v}"),
        "source" | "referrer_host" | "utm_source" => format!("from {v}"),
        "channel" | "utm_medium" => format!("via {v}"),
        "utm_campaign" => format!("from campaign {v}"),
        "country" | "region" | "city" => format!("in {v}"),
        "browser" => format!("using {v}"),
        "path" => format!("on page {v}"),
        "entry_path" => format!("entering on {v}"),
        "exit_path" => format!("leaving from {v}"),
        "service" => format!("in service {v}"),
        "route" => format!("on route {v}"),
        "status_class" | "status" => format!("with status {v}"),
        "level" => format!("at level {v}"),
        "name" => format!("named {v}"),
        "method" => format!("with method {v}"),
        "kind" => format!("of kind {v}"),
        "monitor" => format!("of monitor {v}"),
        "site" => format!("on site {v}"),
        "hostname" => format!("on {v}"),
        d => format!("with {} {v}", d.split_once('.').map(|x| x.1).unwrap_or(d)),
    }
}

fn describe(noun: &str, terms: &[(String, String)]) -> String {
    format!("{noun} {}", terms.iter().map(|(d, v)| phrase(d, v, noun)).collect::<Vec<_>>().join(" "))
}

fn noun_for(s: &Series) -> String {
    match s.ds.name {
        "events" => match (s.agg, pinned_value(&s.filter, "name").as_deref()) {
            (Agg::Uniq, _) if s.field.as_deref().map(|f| f == "visitor_id").unwrap_or(true) => "visitors".into(),
            (Agg::Uniq, _) if s.field.as_deref() == Some("user_id") => "users".into(),
            (Agg::Uniq, _) if s.field.as_deref() == Some("session_id") => "sessions".into(),
            (_, Some("pageview")) => "pageviews".into(),
            (_, Some("js_error")) => "JavaScript errors".into(),
            (_, Some(n)) => format!("{n} events"),
            _ => "events".into(),
        },
        "sessions" => "sessions".into(),
        "requests" => "requests".into(),
        "logs" => "log lines".into(),
        "metrics" => "samples".into(),
        "checks" => "checks".into(),
        other => other.into(),
    }
}

pub fn metric_label(s: &SeriesIn) -> String {
    if let Some(l) = s.label.as_deref().filter(|l| !l.trim().is_empty()) {
        return l.trim().to_string();
    }
    let f = filter::parse(s.filter_str()).unwrap_or(Expr::True);
    let name = pinned_value(&f, "name");
    let field = s.field.as_deref().unwrap_or("");
    let only_name = matches!(&f, Expr::In(k, v) if k == "name" && v.len() == 1);
    let base = match (s.dataset.as_str(), s.agg.as_str(), field, name.as_deref()) {
        ("events", "uniq", "" | "visitor_id", _) => "Visitors".to_string(),
        ("events", "uniq", "user_id", _) => "Users".to_string(),
        ("events", "count", _, Some("pageview")) => "Pageviews".to_string(),
        ("events", "count", _, Some("js_error")) => "JavaScript errors".to_string(),
        ("events", "count", _, Some(n)) => format!("{n} events"),
        ("events", "count", _, None) => "Events".to_string(),
        ("sessions", "count", _, _) => "Sessions".to_string(),
        ("sessions", "avg", "bounce", _) => "Bounce rate".to_string(),
        ("sessions", "avg", "duration_ms", _) => "Visit duration".to_string(),
        ("sessions", "avg", "pageviews", _) => "Pages per visit".to_string(),
        ("requests", "count", _, _) => "Requests".to_string(),
        ("requests", "rate", _, _) => "Requests per second".to_string(),
        ("requests", a, "duration_ms", _) => format!("{a} latency"),
        ("logs", "count", _, _) => "Log lines".to_string(),
        ("checks", "avg", "ok", _) => "Uptime".to_string(),
        (d, a, "", _) => format!("{a} of {d}"),
        (d, a, fl, _) => format!("{a}({fl}) of {d}"),
    };
    let rest = s.filter_str();
    if rest.is_empty() || (only_name && s.dataset == "events" && s.agg == "count") { base } else { format!("{base} ({rest})") }
}

fn default_unit(s: &SeriesIn, ratio: bool) -> Unit {
    let field = s.field.as_deref().unwrap_or("");
    if ratio || (field == "bounce" && s.agg == "avg") || (field == "ok" && s.agg == "avg") {
        Unit::Ratio
    } else if field.ends_with("_ms") && !matches!(s.agg.as_str(), "count" | "uniq" | "rate") {
        Unit::Ms
    } else if field == "value" && s.filter_str().contains("_pct") {
        Unit::Percent
    } else {
        Unit::Plain
    }
}

fn span_words(ms: Ms) -> String {
    let unit = |n: Ms, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    if ms % DAY == 0 {
        unit(ms / DAY, "day")
    } else if ms % HOUR == 0 {
        unit(ms / HOUR, "hour")
    } else {
        unit((ms / MIN).max(1), "minute")
    }
}

// ------------------------------------------------------------------- explain

#[derive(Deserialize, Clone, Debug)]
pub struct ExplainReq {
    pub series: SeriesIn,
    /// explain `series / denominator` (an error rate, a conversion rate) instead of `series`
    #[serde(default)]
    pub denominator: Option<SeriesIn>,
    #[serde(default)]
    pub filter: Option<String>,
    pub from: f64,
    pub to: f64,
    /// "previous" (default) | "week" | "day" | {"from", "to"}
    #[serde(default)]
    pub compare: Option<J>,
    #[serde(default)]
    pub dimensions: Option<Vec<String>>,
    /// findings to return (default 8)
    #[serde(default)]
    pub limit: Option<usize>,
    /// values per dimension in `dimensions[]` (default 8, up to 400)
    #[serde(default)]
    pub values: Option<usize>,
    /// 1 = single dimensions only; 2 = also look inside the top findings even if that reads
    /// raw rows; default: look inside only where a rollup answers it
    #[serde(default)]
    pub depth: Option<u8>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub unit: Option<Unit>,
}

fn default_dims(ds: &str) -> &'static [&'static str] {
    match ds {
        "events" => &["country", "source", "channel", "device", "browser", "os", "path", "name", "referrer_host", "utm_campaign"],
        "sessions" => &["entry_path", "exit_path", "source", "channel", "country", "device", "browser", "os", "referrer_host", "utm_campaign"],
        "requests" => &["service", "route", "status_class", "status", "host", "method", "kind"],
        "logs" => &["service", "host", "level"],
        "metrics" => &["host", "service", "name"],
        "checks" => &["monitor"],
        _ => &[],
    }
}

/// The grid ranges are snapped to, so whole rollup buckets answer them (the same grid
/// `/api/query` uses for ranges without time buckets).
fn grid(span: Ms) -> Ms {
    if span >= 3 * DAY { HOUR } else if span >= 30 * MIN { 15 * MIN } else { MIN }
}

type Win = (Ms, Ms);

fn windows(q: &ExplainReq, now: Ms, off: Ms) -> Result<(Win, Win, &'static str)> {
    let (from, to) = (q.from as Ms, (q.to as Ms).min(now));
    if to <= from {
        bail!("to must be after from");
    }
    let g = grid(to - from);
    let cf = floor_to(from, g, off);
    let ct = floor_to(to, g, off).max(cf + g);
    let span = ct - cf;
    let (prev, how) = match &q.compare {
        None | Some(J::Null) => ((cf - span, cf), "previous"),
        Some(J::String(s)) if s == "previous" || s.is_empty() => ((cf - span, cf), "previous"),
        Some(J::String(s)) if s == "week" => {
            let shift = ((span + 7 * DAY - 1) / (7 * DAY)).max(1) * 7 * DAY;
            ((cf - shift, ct - shift), "week")
        }
        Some(J::String(s)) if s == "day" => {
            let shift = ((span + DAY - 1) / DAY).max(1) * DAY;
            ((cf - shift, ct - shift), "day")
        }
        Some(J::Object(o)) => {
            let pf = o.get("from").and_then(|v| v.as_f64()).ok_or_else(|| anyhow!("compare.from is required"))? as Ms;
            let pt = o.get("to").and_then(|v| v.as_f64()).ok_or_else(|| anyhow!("compare.to is required"))? as Ms;
            let pf = floor_to(pf, g, off);
            ((pf, floor_to(pt, g, off).max(pf + g)), "custom")
        }
        Some(other) => bail!("compare must be \"previous\", \"week\", \"day\" or {{from, to}}, not {other}"),
    };
    Ok(((cf, ct), prev, how))
}

struct DimData {
    dim: String,
    prev: AHashMap<String, Cell>,
    cur: AHashMap<String, Cell>,
    sources: Vec<String>,
    truncated: bool,
}

fn fetch_dims(app: &App, m: &Measure, dims: &[String], extra: Option<&Expr>, cur: Win, prev: Win) -> Result<(Vec<DimData>, usize)> {
    let mut jobs: Vec<Job<Result<(AHashMap<String, Cell>, Vec<String>, bool)>>> = Vec::new();
    for d in dims {
        for w in [prev, cur] {
            jobs.push(Box::new(move || m.fetch(app, Some(d), extra, w)));
        }
    }
    let mut res = par(jobs, 8).into_iter();
    let mut out = Vec::new();
    let mut statements = 0;
    for d in dims {
        let (p, c) = (res.next().unwrap(), res.next().unwrap());
        // a dimension that cannot be grouped for this series is left out, not fatal
        let (Ok(mut p), Ok(mut c)) = (p, c) else { continue };
        statements += p.1.len() + c.1.len();
        // Only the top values of each window were read. A value in one window's top list that is
        // missing from the other's is not zero there, just further down: ask for those by name.
        let lacks = |have: &AHashMap<String, Cell>, other: &AHashMap<String, Cell>| -> Vec<Vec<String>> { have.keys().filter(|k| !other.contains_key(*k)).map(|k| vec![k.clone()]).collect() };
        let (miss_prev, miss_cur) = (lacks(&c.0, &p.0), lacks(&p.0, &c.0));
        for (missing, other, w) in [(miss_prev, &mut p, prev), (miss_cur, &mut c, cur)] {
            if !other.2 || missing.is_empty() {
                continue;
            }
            let only = Expr::Tuples(vec![d.clone()], missing);
            let restrict = match extra {
                Some(e) => filter::and(e.clone(), only),
                None => only,
            };
            if let Ok(more) = m.fetch(app, Some(d), Some(&restrict), w) {
                statements += more.1.len();
                other.0.extend(more.0);
            }
        }
        let mut sources = p.1;
        sources.extend(c.1);
        out.push(DimData { dim: d.clone(), prev: p.0, cur: c.0, sources, truncated: p.2 || c.2 });
    }
    Ok((out, statements))
}

fn is_raw(source: &str) -> bool {
    source == "raw"
}

pub fn explain(app: &App, q: &ExplainReq) -> Result<J> {
    let t0 = Instant::now();
    let now = now_ms();
    let global = filter::parse(q.filter.as_deref().unwrap_or(""))?;
    let main = to_series(&q.series, &global)?;
    let ds = main.ds;
    let (cur_w, prev_w, how) = windows(q, now, app.off)?;
    let secs = (cur_w.1 - cur_w.0) as f64 / 1000.0;

    // ---- how the measure is taken apart
    let count_of = |s: &Series| Series { agg: Agg::Count, field: None, ..s.clone() };
    let mut limitation: Option<String> = None;
    let additive = |a: Agg| matches!(a, Agg::Count | Agg::Sum | Agg::Uniq | Agg::Rate);
    let mut measure = if let Some(d) = &q.denominator {
        let den = to_series(d, &global)?;
        if den.ds.name != ds.name {
            bail!("the denominator must be on the same dataset as the series");
        }
        if !additive(main.agg) || !additive(den.agg) {
            bail!("a ratio needs count, sum or uniq on both sides");
        }
        let plain = |s: Series| if s.agg == Agg::Rate { count_of(&s) } else { s };
        Measure { mode: Mode::Mix, main: plain(main.clone()), second: Some(plain(den)), scale: 1.0 }
    } else {
        match main.agg {
            Agg::Count | Agg::Sum | Agg::Uniq => Measure { mode: Mode::Additive, main: main.clone(), second: None, scale: 1.0 },
            Agg::Rate => Measure { mode: Mode::Additive, main: count_of(&main), second: None, scale: 1.0 / secs.max(0.001) },
            Agg::Avg => Measure { mode: Mode::Mix, main: Series { agg: Agg::Sum, ..main.clone() }, second: Some(count_of(&main)), scale: 1.0 },
            _ => Measure { mode: Mode::Movers, main: main.clone(), second: Some(count_of(&main)), scale: 1.0 },
        }
    };
    let mut statements = 0usize;
    let mut sources: Vec<String> = Vec::new();
    let totals = |m: &Measure| -> Result<(Cell, Cell, Vec<String>)> {
        let jobs: Vec<Job<Result<(AHashMap<String, Cell>, Vec<String>, bool)>>> = vec![Box::new(|| m.fetch(app, None, None, prev_w)), Box::new(|| m.fetch(app, None, None, cur_w))];
        let mut r = par(jobs, 2).into_iter();
        let (p, c) = (r.next().unwrap()?, r.next().unwrap()?);
        let mut src = p.1;
        src.extend(c.1);
        Ok((p.0.get("").copied().unwrap_or_default(), c.0.get("").copied().unwrap_or_default(), src))
    };
    let (mut t_prev, mut t_cur, src) = totals(&measure)?;
    statements += src.len();
    sources.extend(src);
    if main.agg == Agg::Avg && q.denominator.is_none() {
        // sum / rows is the average only when every row has the field
        let jobs: Vec<Job<Result<Got>>> = vec![Box::new(|| run_plan(app, &main, None, None, prev_w.0, prev_w.1, None)), Box::new(|| run_plan(app, &main, None, None, cur_w.0, cur_w.1, None))];
        let r: Vec<Got> = par(jobs, 2).into_iter().collect::<Result<_>>()?;
        statements += 2;
        let truth = |g: &Got| g.rows.first().map(|x| x.1);
        let off = |t: Cell, a: Option<f64>| matches!((t.value(Mode::Mix), a), (Some(x), Some(y)) if (x - y).abs() > 0.005 * y.abs().max(1e-9));
        if off(t_prev, truth(&r[0])) || off(t_cur, truth(&r[1])) {
            limitation = Some(format!("Some rows have no {}, so this average cannot be split into parts that add up. These are the values whose own average moved most, weighted by how many rows they have.", main.field.as_deref().unwrap_or("value")));
            measure = Measure { mode: Mode::Movers, main: main.clone(), second: Some(count_of(&main)), scale: 1.0 };
            let (p, c, src) = totals(&measure)?;
            statements += src.len();
            sources.extend(src);
            (t_prev, t_cur) = (p, c);
        }
    }
    let mode = measure.mode;
    if mode == Mode::Movers && limitation.is_none() {
        limitation = Some(format!("A {} cannot be split into parts that add up. These are the values whose own {} moved most, weighted by how many rows they have.", if matches!(main.agg, Agg::P(_)) { "percentile" } else { "minimum or maximum" }, q.series.agg));
    }
    let measure = &measure;

    // ---- which dimensions
    let mut pinned = Vec::new();
    main.filter.pinned(&mut pinned);
    let mut dims: Vec<String> = match &q.dimensions {
        Some(d) if !d.is_empty() => d.iter().take(24).cloned().collect(),
        _ => {
            let mut d: Vec<String> = default_dims(ds.name).iter().map(|s| s.to_string()).collect();
            if let (true, Some(name)) = (ds.name == "events", pinned_value(&main.filter, "name")) {
                // the event's own most used properties
                let mut f = Expr::In("name".into(), vec![name]);
                if let Some(site) = pinned_value(&main.filter, "site") {
                    f = filter::and(f, Expr::In("site".into(), vec![site]));
                }
                let ps = Series { ds: dataset("event_props").unwrap(), ds_idx: crate::ingest::EVENT_PROPS, agg: Agg::Count, field: None, filter: f, filter_key: String::new() };
                if let Ok(got) = run_plan(app, &ps, Some("pkey"), None, prev_w.0.min(cur_w.0), cur_w.1, Some(8)) {
                    statements += 1;
                    let excluded = plan::PROPS_EXCLUDED.of(app).read();
                    let ok = |k: &str| !k.is_empty() && !excluded.contains(k) && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                    d.extend(got.rows.iter().filter(|(k, _)| ok(k)).take(3).map(|(k, _)| format!("props.{k}")));
                }
            }
            d
        }
    };
    dims.retain(|d| !pinned.contains(d) && filter::resolve(ds, d).is_ok());
    let mut seen = AHashSet::new();
    dims.retain(|d| seen.insert(d.clone()));
    let depth = q.depth.unwrap_or(0);
    // Left to itself the analysis stays on rollups: a dimension that would need the raw rows
    // is skipped (and named in the answer) as long as enough others do not.
    let mut skipped_dims: Vec<String> = Vec::new();
    if q.dimensions.as_ref().is_none_or(|d| d.is_empty()) && depth < 2 {
        let on_rollup = |d: &String| [Some(&measure.main), measure.second.as_ref()].into_iter().flatten().all(|s| peek(app, s, Some(d), None, cur_w.0, cur_w.1).map(|src| !is_raw(&src)).unwrap_or(false));
        let (keep, raw): (Vec<String>, Vec<String>) = dims.iter().cloned().partition(on_rollup);
        if keep.len() >= 3 || (ds.name != "events" && ds.name != "sessions" && !keep.is_empty()) {
            (dims, skipped_dims) = (keep, raw);
        }
    }
    // counts wobble by about their square root from one window to the next without anything having happened
    let countish = mode == Mode::Additive && matches!(main.agg, Agg::Count | Agg::Uniq | Agg::Rate);
    let noise = |a: f64, b: f64| countish && ((b - a) / measure.scale).abs() <= 2.0 * ((a + b) / measure.scale).max(0.0).sqrt();

    // ---- level 1: every dimension, both windows
    let (data, n) = fetch_dims(app, measure, &dims, None, cur_w, prev_w)?;
    statements += n;
    let mut cands: Vec<Cand> = Vec::new();
    for d in &data {
        sources.extend(d.sources.iter().cloned());
        cands.extend(rank_dim(mode, &d.dim, &d.prev, &d.cur, t_prev, t_cur, &[]).into_iter().filter(|c| !noise(c.prev.v, c.cur.v)));
    }
    let singles = cands.clone();

    // ---- level 2: inside the strongest findings
    let mut drilled: Vec<String> = Vec::new();
    let mut drill_skipped = false;
    if depth != 1 && mode != Mode::Movers {
        let mut top: Vec<&Cand> = cands.iter().filter(|c| c.s.score >= 0.2 && c.s.share.map(|s| s > 0.0).unwrap_or(true)).collect();
        top.sort_by(|a, b| b.s.score.partial_cmp(&a.s.score).unwrap_or(std::cmp::Ordering::Equal));
        let parents: Vec<Cand> = top.into_iter().take(2).cloned().collect();
        for p in &parents {
            let (pd, pv) = &p.terms[0];
            let extra = Expr::In(pd.clone(), vec![pv.clone()]);
            let mut inner: Vec<String> = Vec::new();
            for d in dims.iter().filter(|d| *d != pd) {
                let rollup = [Some(&measure.main), measure.second.as_ref()].into_iter().flatten().all(|s| peek(app, s, Some(d), Some(&extra), cur_w.0, cur_w.1).map(|src| !is_raw(&src)).unwrap_or(false));
                if rollup || depth >= 2 {
                    inner.push(d.clone());
                } else {
                    drill_skipped = true;
                }
            }
            if inner.is_empty() {
                continue;
            }
            let (data2, n) = fetch_dims(app, measure, &inner, Some(&extra), cur_w, prev_w)?;
            statements += n;
            drilled.push(term(pd, pv));
            for d in &data2 {
                sources.extend(d.sources.iter().cloned());
                for c in rank_dim(mode, &d.dim, &d.prev, &d.cur, t_prev, t_cur, &p.terms) {
                    // worth saying only if it is clearly narrower than its parent and carries most of its change
                    let size = |x: &Cand| if mode == Mode::Additive { x.prev.v + x.cur.v } else { x.prev.n + x.cur.n };
                    let narrower = size(&c) <= 0.8 * size(p);
                    // …and if it is not simply one value under another name (service worker on host worker-1)
                    let near = |x: f64, y: f64| (x - y).abs() <= 0.03 * x.abs().max(y.abs());
                    let alias = singles.iter().any(|s| s.terms[0] == c.terms[1] && near(size(s), size(&c)) && near(s.s.contribution, c.s.contribution));
                    if narrower && !alias && c.s.contribution * p.s.contribution > 0.0 && c.s.contribution.abs() >= 0.6 * p.s.contribution.abs() && c.s.score > p.s.score {
                        cands.push(c);
                    }
                }
            }
        }
    }

    // ---- fold redundant findings; confirm "same rows" with the intersection where a rollup has it
    let limit = q.limit.unwrap_or(8).clamp(1, 50);
    let extra_statements = AtomicUsize::new(0);
    let same_rows = |a: &Cand, b: &Cand| -> Option<bool> {
        let both = Expr::And(a.terms.iter().chain(b.terms.iter()).map(|(d, v)| Expr::In(d.clone(), vec![v.clone()])).collect());
        let s = if mode == Mode::Additive { &measure.main } else { measure.second.as_ref()? };
        if depth < 2 && is_raw(&peek(app, s, None, Some(&both), cur_w.0, cur_w.1).ok()?) {
            return None;
        }
        let get = |w: Win| run_plan(app, s, None, Some(&both), w.0, w.1, None).ok().map(|g| g.rows.first().map(|r| r.1).unwrap_or(0.0) * measure.scale);
        let (ip, ic) = (get(prev_w)?, get(cur_w)?);
        extra_statements.fetch_add(2, Ordering::Relaxed);
        let size = |c: &Cell| if mode == Mode::Additive { c.v } else { c.n };
        let most = |inter: f64, x: f64, y: f64| x.min(y) <= 0.0 || inter >= 0.85 * x.min(y);
        Some(most(ip, size(&a.prev), size(&b.prev)) && most(ic, size(&a.cur), size(&b.cur)))
    };
    let total_flat = match (t_prev.value(mode), t_cur.value(mode)) {
        (Some(a), Some(b)) => (b - a).abs() <= 0.005 * a.abs().max(b.abs()),
        _ => true,
    };
    // under a total that did not move, only a part that moved by a few percent of it is worth a line
    if total_flat {
        cands.retain(|c| c.s.score >= 1.0);
    }
    let mut findings = fold(cands, mode, limit, &same_rows);
    statements += extra_statements.load(Ordering::Relaxed);
    // the list is for what stands out; when nothing does, the three largest parts are still shown
    let strong = findings.iter().filter(|c| c.s.score >= 0.15).count();
    findings.truncate(strong.max(3));
    let total_noise = mode == Mode::Additive && !total_flat && noise(t_prev.v, t_cur.v);

    // ---- words
    let unit = q.unit.unwrap_or_else(|| default_unit(&q.series, q.denominator.is_some()));
    let label = q.label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| match &q.denominator {
        Some(d) => format!("{} per {}", metric_label(&q.series), metric_label(d).to_lowercase()),
        None => metric_label(&q.series),
    });
    let noun = match (&measure.second, mode) {
        (Some(den), Mode::Mix) if q.denominator.is_some() => noun_for(den),
        _ => noun_for(&main),
    };
    let (v_prev, v_cur) = (t_prev.value(mode), t_cur.value(mode));
    let fu = |v: f64| fmt_unit(v, unit);
    let delta = match (v_prev, v_cur) {
        (Some(a), Some(b)) => Some(b - a),
        _ => None,
    };
    let pct = match (v_prev, delta) {
        (Some(a), Some(d)) if a.abs() > 1e-12 => Some(d / a * 100.0),
        _ => None,
    };
    let flat = match (v_prev, v_cur, delta) {
        (Some(a), Some(b), Some(d)) => d.abs() <= 0.005 * a.abs().max(b.abs()),
        _ => true,
    };
    let down = delta.map(|d| d < 0.0).unwrap_or(false);
    let headline = match (v_prev, v_cur) {
        (Some(a), Some(b)) if flat => format!("{label} barely changed: {} → {}.", fu(a), fu(b)),
        (Some(a), Some(b)) => match (unit, pct) {
            (Unit::Ratio | Unit::Percent, _) => format!("{label} {} from {} to {}.", if down { "fell" } else { "rose" }, fu(a), fu(b)),
            (_, Some(p)) => format!("{label} {} {}%: {} → {}.", if down { "fell" } else { "rose" }, fmt_pct(p.abs()), fu(a), fu(b)),
            _ => format!("{label} went from {} to {}.", fu(a), fu(b)),
        },
        (None, Some(b)) => format!("{label} is {}; there was no data in the comparison window.", fu(b)),
        (Some(a), None) => format!("{label} was {}; there is no data in the current window.", fu(a)),
        (None, None) => format!("There is no data for {} in either window.", label.to_lowercase()),
    };
    let move_word = if down { "drop" } else { "rise" };
    let points = |c: f64| match unit {
        Unit::Ratio => format!("{} points", fmt_pct(c.abs() * 100.0)),
        Unit::Percent => format!("{} points", fmt_pct(c.abs())),
        _ => fu(c.abs()),
    };
    let sentence = |c: &Cand| -> String {
        let desc = describe(&noun, &c.terms);
        match mode {
            Mode::Additive => {
                let (a, b) = (fu(c.prev.v), fu(c.cur.v));
                match c.s.share {
                    _ if flat => format!("{} went {a} → {b} while the total stayed level.", cap(&desc)),
                    Some(s) if s > 0.0 && c.s.score < 0.15 => format!("{} moved in step with the total: {a} → {b}.", cap(&desc)),
                    Some(_) if c.prev.v == 0.0 && !down => format!("{} are new: 0 → {b}.", cap(&desc)),
                    Some(s) if s >= 0.5 => format!("Most of the {move_word} comes from {desc}: {a} → {b}."),
                    Some(s) if s >= 0.1 => format!("{}% of the {move_word} comes from {desc}: {a} → {b}.", fmt_pct((s * 100.0).round())),
                    Some(s) if s < 0.0 => format!("{} moved the other way: {a} → {b}.", cap(&desc)),
                    _ => format!("{} changed more than the rest: {a} → {b}.", cap(&desc)),
                }
            }
            Mode::Mix => {
                let v = |x: &Cell| x.value(Mode::Mix).map(&fu).unwrap_or_else(|| "no data".into());
                let w = |x: &Cell, t: &Cell| if t.n > 0.0 { fmt_pct(x.n / t.n * 100.0) } else { "0".into() };
                format!(
                    "{} pushed it {} by {}: {} → {} there, on {}% → {}% of {noun}.",
                    cap(&desc),
                    if c.s.contribution < 0.0 { "down" } else { "up" },
                    points(c.s.contribution),
                    v(&c.prev),
                    v(&c.cur),
                    w(&c.prev, &t_prev),
                    w(&c.cur, &t_cur)
                )
            }
            Mode::Movers => format!("{}: {} → {} ({} {noun}).", cap(&desc), fu(c.prev.v), fu(c.cur.v), fmt_n(c.cur.n)),
        }
    };
    let top_score = findings.first().map(|c| c.s.score).unwrap_or(0.0);
    let summary = if findings.is_empty() && flat {
        "No part of it moved much either.".to_string()
    } else if findings.is_empty() {
        "No value of any dimension moved by more than chance would move it.".to_string()
    } else if mode != Mode::Movers && !flat && top_score < 0.15 {
        format!("No single value stands out: the {move_word} is spread evenly across every dimension looked at.")
    } else {
        sentence(&findings[0])
    };

    // ---- JSON
    let base_filter = join_filters(&[q.series.filter_str(), q.filter.as_deref().unwrap_or("")]);
    let terms_json = |terms: &[(String, String)]| -> Vec<J> { terms.iter().map(|(d, v)| json!({"dim": d, "label": dim_label(ds, d), "value": v})).collect() };
    let terms_filter = |terms: &[(String, String)]| terms.iter().map(|(d, v)| term(d, v)).collect::<Vec<_>>().join(" ");
    let cell_json = |c: &Cell| -> (J, J) {
        match mode {
            Mode::Additive => (num(c.v), J::Null),
            Mode::Mix => (opt_num(c.value(Mode::Mix)), num(c.n)),
            Mode::Movers => (num(c.v), num(c.n)),
        }
    };
    let findings_json: Vec<J> = findings
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let f = terms_filter(&c.terms);
            let (pv, pn) = cell_json(&c.prev);
            let (cv, cn) = cell_json(&c.cur);
            let rel = match (c.prev.value(mode), c.cur.value(mode)) {
                (Some(a), Some(b)) if a.abs() > 1e-12 => Some((b - a) / a),
                _ => None,
            };
            json!({
                "rank": i + 1,
                "terms": terms_json(&c.terms),
                "filter": f,
                "explore_filter": join_filters(&[&base_filter, &f]),
                "previous": pv, "current": cv,
                "weight_previous": pn, "weight_current": cn,
                "contribution": num(c.s.contribution),
                "share": opt_num(c.s.share),
                "relative_change": opt_num(rel),
                "score": num((c.s.score * 1000.0).round() / 1000.0),
                "sentence": sentence(c),
                "also": c.also.iter().map(|(t, rel, sure)| json!({
                    "terms": terms_json(t), "filter": terms_filter(t), "relation": rel, "verified": sure,
                    "note": match (*rel, *sure) {
                        ("contains", _) => format!("{} as a whole moved mainly because of this.", cap(&describe(&noun, t))),
                        (_, true) => format!("{} are mostly the same rows.", cap(&describe(&noun, t))),
                        _ => format!("{} moved by about the same amount and may be the same rows.", cap(&describe(&noun, t))),
                    },
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let nvals = q.values.unwrap_or(8).clamp(1, TOP);
    let dims_json: Vec<J> = data
        .iter()
        .map(|d| {
            let mut vals = rank_dim(mode, &d.dim, &d.prev, &d.cur, t_prev, t_cur, &[]);
            vals.sort_by(|a, b| b.s.contribution.abs().partial_cmp(&a.s.contribution.abs()).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.terms[0].1.cmp(&b.terms[0].1)));
            let sum_cur: f64 = d.cur.values().map(|c| if mode == Mode::Mix { c.n } else { c.v }).sum();
            let tot = if mode == Mode::Mix { t_cur.n } else { t_cur.v };
            json!({
                "dim": d.dim, "label": dim_label(ds, &d.dim),
                "source": if d.sources.iter().any(|s| is_raw(s)) { "raw" } else if d.sources.iter().any(|s| s.contains("+raw")) { "rollup+raw" } else { "rollup" },
                "truncated": d.truncated,
                // above 1: the values overlap (a visitor counted under two pages); below 1: rows without a value
                "coverage": if mode != Mode::Movers && tot > 0.0 { num(((sum_cur / tot) * 1000.0).round() / 1000.0) } else { J::Null },
                "values": vals.iter().take(nvals).map(|c| {
                    let (pv, pn) = cell_json(&c.prev);
                    let (cv, cn) = cell_json(&c.cur);
                    json!({"value": c.terms[0].1, "filter": term(&d.dim, &c.terms[0].1), "previous": pv, "current": cv, "weight_previous": pn, "weight_current": cn,
                           "contribution": num(c.s.contribution), "share": opt_num(c.s.share), "score": num((c.s.score * 1000.0).round() / 1000.0)})
                }).collect::<Vec<_>>(),
            })
        })
        .collect();
    let n_raw = sources.iter().filter(|s| is_raw(s)).count();
    let n_part = sources.iter().filter(|s| s.contains("+raw")).count();
    Ok(json!({
        "metric": {"label": label, "noun": noun, "series": q.series, "denominator": q.denominator, "filter": q.filter, "unit": unit, "mode": mode},
        "current": {"from": cur_w.0, "to": cur_w.1, "value": opt_num(v_cur)},
        "previous": {"from": prev_w.0, "to": prev_w.1, "value": opt_num(v_prev)},
        "compare": how,
        "compared_with": match how { "week" => "the same time a week earlier".to_string(), "day" => "the same time a day earlier".to_string(), "custom" => "the comparison window".to_string(), _ => format!("the {} before", span_words(cur_w.1 - cur_w.0)) },
        "change": {"abs": opt_num(delta), "pct": opt_num(pct), "direction": if flat { "flat" } else if down { "down" } else { "up" }},
        "headline": if total_noise { format!("{headline} A change this small is within what chance alone does to counts of this size.") } else { headline },
        "within_noise": total_noise,
        "summary": summary,
        "limitation": limitation,
        "findings": findings_json,
        "dimensions": dims_json,
        "meta": {
            "ms": ms_since(t0),
            "statements": statements,
            "sources": {"rollup": sources.len() - n_raw - n_part, "rollup_and_raw": n_part, "raw": n_raw},
            "rollup_backed": n_raw == 0,
            "looked_inside": drilled,
            "skipped_raw": drill_skipped,
            "skipped_dimensions": skipped_dims,
        },
    }))
}

pub async fn explain_handler(St(app): St, scope: crate::projects::Scope, Json(mut q): Json<ExplainReq>) -> Res {
    if let Some(ds) = crate::schema::dataset(&q.series.dataset) {
        q.filter = Some(scope.with(ds, q.filter.as_deref()));
    }
    let t0 = Instant::now();
    let mut out = blocking(move || explain(&app, &q)).await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(v: &[(&str, f64)]) -> AHashMap<String, Cell> {
        v.iter().map(|(k, x)| (k.to_string(), Cell { v: *x, n: 0.0 })).collect()
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_n(4210.0), "4,210");
        assert_eq!(fmt_n(1234567.8), "1,234,568");
        assert_eq!(fmt_n(3.14159), "3.14");
        assert_eq!(fmt_n(0.0123), "0.012");
        assert_eq!(fmt_n(-12.5), "−12.5");
        assert_eq!(fmt_unit(0.4123, Unit::Ratio), "41.2%");
        assert_eq!(fmt_unit(81.0, Unit::Percent), "81%");
        assert_eq!(fmt_unit(4200.4, Unit::Ms), "4,200 ms");
        assert_eq!(fmt_unit(12_340.0, Unit::Ms), "12.3 s");
        assert_eq!(term("source", "Google"), "source:Google");
        assert_eq!(term("city", "New York"), "city:\"New York\"");
        assert_eq!(term("source", ""), "source:\"\"");
        assert_eq!(term("props.msg", "a \"b\""), "props.msg:\"a \\\"b\\\"\"");
        assert_eq!(join_filters(&["name:a OR name:b", "", "device:mobile"]), "(name:a OR name:b) device:mobile");
        // what term() writes, the filter language reads back as the same value
        for v in ["Google", "New York", "", "a \"b\"", "x:y", ">5", "a*b", "OR", "/blog/(draft)"] {
            let e = filter::parse(&term("source", v)).unwrap();
            assert_eq!(e, Expr::In("source".into(), vec![v.to_string()]), "{v}");
        }
    }

    #[test]
    fn a_value_that_moves_with_the_total_explains_nothing() {
        // everything fell 20%: the biggest country has the biggest share of the drop and no score
        let s = score_additive(6000.0, 4800.0, 10_000.0, 8000.0);
        assert!((s.share.unwrap() - 0.6).abs() < 1e-9);
        assert!(s.score.abs() < 1e-9, "{s:?}");
        // the same share of the drop from a value that lost everything
        let s = score_additive(1200.0, 0.0, 10_000.0, 8000.0);
        assert!((s.share.unwrap() - 0.6).abs() < 1e-9);
        assert!((s.surprise + 960.0).abs() < 1e-9 && (s.score - (960.0f64 * 1200.0).sqrt() / 2000.0).abs() < 1e-9, "{s:?}");
        // a value that stood still while the rest fell is not what moved the total
        assert!(score_additive(7000.0, 7000.0, 10_000.0, 8000.0).score.abs() < 1e-9);
        // a value moving against the total counts for less
        let up = score_additive(1000.0, 2000.0, 10_000.0, 8000.0);
        assert!(up.share.unwrap() < 0.0 && (up.score - (1200.0f64 * 1000.0).sqrt() / 2000.0 * 0.6).abs() < 1e-9, "{up:?}");
        // a level total still ranks a swap underneath it, on the scale of 2% of the total
        let swap = score_additive(500.0, 1000.0, 10_000.0, 10_000.0);
        assert!(swap.share.is_none() && (swap.score - 2.5).abs() < 1e-9);
    }

    /// 10,000 pageviews; the Google × mobile segment (875) disappears. Single dimensions
    /// see it as "Google fell" and "mobile fell"; inside either, the other accounts for all
    /// of it, and the pair must come first.
    #[test]
    fn a_planted_segment_ranks_first() {
        let (t0, t1) = (Cell { v: 10_000.0, n: 0.0 }, Cell { v: 9125.0, n: 0.0 });
        let mut c = Vec::new();
        c.extend(rank_dim(Mode::Additive, "source", &cells(&[("Google", 3500.0), ("Direct", 2800.0), ("X", 3700.0)]), &cells(&[("Google", 2625.0), ("Direct", 2800.0), ("X", 3700.0)]), t0, t1, &[]));
        c.extend(rank_dim(Mode::Additive, "device", &cells(&[("mobile", 2500.0), ("desktop", 7500.0)]), &cells(&[("mobile", 1625.0), ("desktop", 7500.0)]), t0, t1, &[]));
        c.extend(rank_dim(Mode::Additive, "country", &cells(&[("US", 2700.0), ("DE", 7300.0)]), &cells(&[("US", 2464.0), ("DE", 6661.0)]), t0, t1, &[]));
        // inside device:mobile, by source
        let parent = vec![("device".to_string(), "mobile".to_string())];
        c.extend(rank_dim(Mode::Additive, "source", &cells(&[("Google", 875.0), ("Direct", 700.0), ("X", 925.0)]), &cells(&[("Direct", 700.0), ("X", 925.0)]), t0, t1, &parent));
        let out = fold(c, Mode::Additive, 5, &|_, _| Some(false));
        let first = &out[0];
        assert_eq!(first.terms, vec![("device".to_string(), "mobile".to_string()), ("source".to_string(), "Google".to_string())], "{out:#?}");
        assert!((first.s.share.unwrap() - 1.0).abs() < 1e-9 && first.s.score > 0.9);
        // "mobile fell" and "Google fell" are both this segment: folded into it, not listed again
        assert!(first.also.iter().any(|(t, rel, _)| t[0].1 == "mobile" && *rel == "contains"));
        assert!(first.also.iter().any(|(t, rel, _)| t[0].1 == "Google" && *rel == "contains"));
        assert!(!out.iter().skip(1).any(|c| c.terms.len() == 1 && (c.terms[0].1 == "mobile" || c.terms[0].1 == "Google")));
        // countries moved with the total (to rounding): far down the list or absent
        assert!(out.iter().all(|c| c.terms[0].0 != "country" || c.s.score < 0.05));
    }

    #[test]
    fn redundant_findings_are_grouped() {
        let (t0, t1) = (Cell { v: 10_000.0, n: 0.0 }, Cell { v: 8000.0, n: 0.0 });
        let mk = || {
            let mut c = rank_dim(Mode::Additive, "source", &cells(&[("Google", 3000.0), ("Direct", 7000.0)]), &cells(&[("Google", 1000.0), ("Direct", 7000.0)]), t0, t1, &[]);
            c.extend(rank_dim(Mode::Additive, "channel", &cells(&[("organic", 3100.0), ("direct", 6900.0)]), &cells(&[("organic", 1080.0), ("direct", 6920.0)]), t0, t1, &[]));
            c
        };
        // confirmed the same rows: one finding, the other noted
        let out = fold(mk(), Mode::Additive, 5, &|_, _| Some(true));
        let top: Vec<&Cand> = out.iter().filter(|c| c.s.score > 0.3).collect();
        assert_eq!(top.len(), 1, "{out:#?}");
        assert_eq!(top[0].also.len(), 1);
        assert!(top[0].also[0].2);
        // could not be checked: not grouped on a guess
        let out = fold(mk(), Mode::Additive, 5, &|_, _| None);
        assert_eq!(out.iter().filter(|c| c.s.score > 0.3).count(), 2);
        // checked and different rows: both stay
        let out = fold(mk(), Mode::Additive, 5, &|_, _| Some(false));
        assert_eq!(out.iter().filter(|c| c.s.score > 0.3).count(), 2);
    }

    #[test]
    fn averages_decompose_exactly() {
        // bounce rate: mobile 60% of 400 sessions → 80% of 600; desktop 30% of 600 → 30% of 400
        let prev: AHashMap<String, Cell> = [("mobile", Cell { v: 240.0, n: 400.0 }), ("desktop", Cell { v: 180.0, n: 600.0 })].into_iter().map(|(k, c)| (k.to_string(), c)).collect();
        let cur: AHashMap<String, Cell> = [("mobile", Cell { v: 480.0, n: 600.0 }), ("desktop", Cell { v: 120.0, n: 400.0 })].into_iter().map(|(k, c)| (k.to_string(), c)).collect();
        let (t0, t1) = (Cell { v: 420.0, n: 1000.0 }, Cell { v: 600.0, n: 1000.0 });
        let c = rank_dim(Mode::Mix, "device", &prev, &cur, t0, t1, &[]);
        let total: f64 = c.iter().map(|x| x.s.contribution).sum();
        assert!((total - 0.18).abs() < 1e-12, "the parts add up to the change: {total}");
        let shares: f64 = c.iter().map(|x| x.s.share.unwrap()).sum();
        assert!((shares - 1.0).abs() < 1e-9);
        let mobile = c.iter().find(|x| x.terms[0].1 == "mobile").unwrap();
        let desktop = c.iter().find(|x| x.terms[0].1 == "desktop").unwrap();
        // mobile: 0.6·(0.8−0.42) − 0.4·(0.6−0.42) = 0.156; desktop: 0.4·(0.3−0.42) − 0.6·(0.3−0.42) = 0.024
        assert!((mobile.s.contribution - 0.156).abs() < 1e-12 && (desktop.s.contribution - 0.024).abs() < 1e-12);
        assert!(mobile.s.score > desktop.s.score);
        // nothing changed anywhere: no contribution
        let same = rank_dim(Mode::Mix, "device", &prev, &prev, t0, t0, &[]);
        assert!(same.iter().all(|x| x.s.contribution.abs() < 1e-12 && x.s.score < 1e-9));
    }

    #[test]
    fn movers_need_volume() {
        let (t0, t1) = (Cell { v: 200.0, n: 10_000.0 }, Cell { v: 400.0, n: 10_000.0 });
        assert!(score_mover(Cell { v: 100.0, n: 3.0 }, Cell { v: 9000.0, n: 4.0 }, t0, t1).is_none());
        let big = score_mover(Cell { v: 180.0, n: 5000.0 }, Cell { v: 700.0, n: 5000.0 }, t0, t1).unwrap();
        let small = score_mover(Cell { v: 180.0, n: 50.0 }, Cell { v: 700.0, n: 50.0 }, t0, t1).unwrap();
        assert!(big.score > small.score * 5.0 && big.share.is_none());
    }

    #[test]
    fn windows_are_snapped_and_equal() {
        let now = 1_766_500_000_000 + 7 * HOUR + 13 * MIN + 20_000;
        let q = |from: Ms, compare: J| ExplainReq { series: SeriesIn::new("events", "count", None, ""), denominator: None, filter: None, from: from as f64, to: now as f64, compare: Some(compare), dimensions: None, limit: None, values: None, depth: None, label: None, unit: None };
        let (c, p, how) = windows(&q(now - 7 * DAY, json!("previous")), now, 0).unwrap();
        assert_eq!((c.1 - c.0, p.1 - p.0, p.1, how), (7 * DAY, 7 * DAY, c.0, "previous"));
        assert_eq!(c.1 % HOUR, 0);
        let (c, p, _) = windows(&q(now - HOUR, json!("week")), now, 0).unwrap();
        assert_eq!((c.1 - c.0, c.0 - p.0, c.1 % MIN), (HOUR, 7 * DAY, 0));
        let (c, p, _) = windows(&q(now - 10 * DAY, json!("week")), now, 0).unwrap();
        assert_eq!(c.0 - p.0, 14 * DAY);
        assert!(windows(&q(now + 5, json!("previous")), now, 0).is_err());
    }
}
