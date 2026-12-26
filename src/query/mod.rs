//! `POST /api/query`: a batch of widget queries, each answered from the
//! bucket cache, a rollup, or (last resort) raw rows.

pub mod cache;
pub mod formula;
pub mod perf;
pub mod plan;

use crate::app::App;
use crate::db::{num, opt_num, Table};
use crate::filter::{self, Expr};
use crate::schema::*;
use ahash::AHashMap;
use anyhow::{anyhow, bail, Result};
use plan::{Agg, Ctx, Planned, Series, Shape};
use serde::Deserialize;
use serde_json::{json, Value as J};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

#[derive(Deserialize, Clone, Debug)]
pub struct BatchReq {
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub interval: Option<J>,
    pub tz_offset_min: Option<i64>,
    /// include the SQL statements and their timings in `meta`
    #[serde(default)]
    pub debug: bool,
    /// answer from raw rows only, skipping rollups and caches (for verification)
    #[serde(default)]
    pub raw_only: bool,
    pub queries: Vec<QueryReq>,
    /// The project / source every series is limited to (`?project=&source=` on the URL).
    #[serde(skip)]
    pub scope: crate::projects::Scope,
}

#[derive(Deserialize, Clone, Debug)]
pub struct QueryReq {
    #[serde(default)]
    pub id: J,
    #[serde(default)]
    pub shape: String,
    #[serde(default)]
    pub series: Vec<SeriesReq>,
    #[serde(default)]
    pub formulas: Option<Vec<FormulaReq>>,
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub group_by: Option<Vec<String>>,
    pub limit: Option<usize>,
    pub order: Option<String>,
    pub compare: Option<String>,
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub interval: Option<J>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SeriesReq {
    #[serde(default)]
    pub key: String,
    pub dataset: String,
    pub agg: String,
    pub field: Option<String>,
    pub filter: Option<String>,
    pub label: Option<String>,
    pub show: Option<bool>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct FormulaReq {
    pub expr: String,
    pub label: Option<String>,
}

pub fn auto_interval(range: Ms) -> Ms {
    match range {
        r if r <= 5 * MIN => 1_000,
        r if r <= 15 * MIN => 5_000,
        r if r <= HOUR => 20_000,
        r if r <= 6 * HOUR => MIN,
        r if r <= 3 * DAY => 15 * MIN,
        r if r <= 14 * DAY => HOUR,
        _ => DAY,
    }
}

struct S {
    s: Series,
    key: String,
    label: String,
    show: bool,
}

struct Exec<'a> {
    app: &'a App,
    now: Ms,
    sources: Mutex<Vec<String>>,
    rows: AtomicUsize,
    debug: Option<Mutex<Vec<J>>>,
    raw_only: bool,
}

fn merge_sources(v: &[String]) -> String {
    if v.is_empty() {
        return "cache".into();
    }
    let rank = |s: &str| if s == "raw" { 4 } else if s.contains("+raw") { 3 } else if s.starts_with("rollup") { 2 } else if s == "cache+tail" { 1 } else { 0 };
    v.iter().max_by_key(|s| rank(s)).cloned().unwrap_or_default()
}

/// `FEATHERSTAT_SHARE_STATEMENTS=0` switches the sharing of identical running statements off (to measure it).
static SHARE_STATEMENTS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("FEATHERSTAT_SHARE_STATEMENTS").map(|v| v != "0").unwrap_or(true));
/// How many widgets, of all the dashboards being loaded, are worked on at once
/// (`FEATHERSTAT_QUERY_PARALLEL`; default three quarters of the cores, between 4 and 16;
/// 0 = no limit). A dashboard sends twenty widgets in one request and each runs two or
/// three statements: all at once they take turns on the cores and every one of them looks
/// slow. Taking them a few at a time answers each in its own time and — measured, see
/// docs/CAPACITY.md — finishes the whole dashboard no later.
static WIDGET_SLOTS: std::sync::LazyLock<Option<tokio::sync::Semaphore>> = std::sync::LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let n = std::env::var("FEATHERSTAT_QUERY_PARALLEL").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or((cores * 3 / 4).clamp(4, 16));
    (n > 0).then(|| tokio::sync::Semaphore::new(n))
});

/// The statement a caller announced with `Cache::takeoff`: if it does not get to hand a
/// result over (an error, a panic), those waiting for it are told to run it themselves.
struct Landing<'a> {
    cache: &'a cache::Cache,
    key: String,
    flight: Arc<cache::Flight>,
    done: bool,
}

impl Drop for Landing<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.cache.land(&self.key, &self.flight, None);
        }
    }
}

type Job<'a, T> = Box<dyn FnOnce() -> T + Send + 'a>;

/// Run independent pieces of one answer at the same time. Each is one small
/// SQL statement on its own pooled connection; the answer takes as long as
/// the slowest piece, not their sum.
fn par<'a, T: Send>(mut jobs: Vec<Job<'a, T>>) -> Vec<T> {
    if jobs.len() <= 1 {
        return jobs.pop().map(|j| vec![j()]).unwrap_or_default();
    }
    std::thread::scope(|sc| {
        let first = jobs.remove(0);
        let handles: Vec<_> = jobs.into_iter().map(|j| sc.spawn(j)).collect();
        let mut out = vec![first()];
        out.extend(handles.into_iter().map(|h| h.join().expect("query worker panicked")));
        out
    })
}

type Pairs = Vec<Option<(f64, f64)>>;

impl Exec<'_> {
    fn ctx(&self, wm: &crate::rollup::Wm) -> Ctx {
        Ctx { off: self.app.off, wm: *wm, now: self.now, raw_only: self.raw_only, app: self.app.uid }
    }

    /// Plan against the current watermarks and run, holding them steady meanwhile. If no
    /// rows have been written for the dataset since the same statement last ran, its result
    /// is reused: the data it would read is the same.
    fn run(&self, ds: usize, f: impl Fn(&Ctx) -> Result<Planned>, label: Option<&str>) -> Result<Arc<Table>> {
        let wm = self.app.wm.read();
        let p = f(&self.ctx(&wm))?;
        // a range that ends now has a moving edge only through new rows; one that names
        // "now" in a raw scan would not, but those are planned on snapped ranges
        let key = format!("v{}|{}|{}", self.app.versions[ds].load(Ordering::SeqCst), self.app.epoch(ds), p.sql);
        if !self.raw_only && self.debug.is_none() {
            if let Some((t, _)) = self.app.cache.result(&key, self.now) {
                drop(wm);
                self.sources.lock().push("cache".into());
                return Ok(t);
            }
        }
        // the same statement may be running for another widget of the same dashboard: take its result
        let single = !self.raw_only && self.debug.is_none() && *SHARE_STATEMENTS;
        let flight = if single {
            let (f, mine) = self.app.cache.takeoff(&key);
            if !mine {
                if let Some(t) = f.wait(std::time::Duration::from_secs(20)) {
                    drop(wm);
                    self.sources.lock().push(label.map(String::from).unwrap_or(p.source));
                    return Ok(t);
                }
                None
            } else {
                Some(Landing { cache: &self.app.cache, key: key.clone(), flight: f, done: false })
            }
        } else {
            None
        };
        let t0 = Instant::now();
        let t = Arc::new(self.app.db.read(&p.sql)?);
        if let Some(mut l) = flight {
            l.done = true;
            self.app.cache.land(&key, &l.flight, Some(t.clone()));
        }
        drop(wm);
        if let Some(d) = &self.debug {
            d.lock().push(json!({"ms": t0.elapsed().as_secs_f64() * 1000.0, "source": p.source, "rows": t.rows.len(), "sql": p.sql}));
        }
        if t.rows.len() <= 5_000 && !self.raw_only {
            self.app.cache.put_result(key, self.now + 120_000, t.clone(), p.source.clone(), self.now);
        }
        self.rows.fetch_add(t.rows.len(), Ordering::Relaxed);
        self.sources.lock().push(label.map(String::from).unwrap_or(p.source));
        Ok(t)
    }

    /// One value per group over [from, to) (no time buckets).
    fn table(&self, s: &Series, groups: &[String], from: Ms, to: Ms, restrict: Option<&Expr>, order: Option<(bool, usize)>) -> Result<Vec<(Vec<String>, Option<f64>)>> {
        let ng = groups.len();
        let span = to - from;
        // Ranges without time buckets are rounded out to whole rollup buckets, the way a
        // chart rounds its range out: the start is floored (to a minute, 15 minutes or an hour
        // depending on the length) and the end is taken up to the end of its bucket (a minute
        // or, from two hours on, 15 minutes). An end that this puts at or after now is "now":
        // left open, so the in-progress buckets answer it. A window that has just stopped
        // being "now" therefore still gives the answer it gave a moment ago — it used to be
        // cut back to the last whole bucket, losing up to an hour.
        let g = table_grain(span);
        let g_end = g.min(15 * MIN);
        let from = floor_to(from, g, self.app.off);
        let to = ceil_to(to, g_end, self.app.off);
        let live = to >= self.now - 5_000;
        let to = if live { ceil_to(self.now + DAY, DAY, self.app.off) } else { to.max(from + g_end) };
        let planner = |from: Ms, to: Ms| move |ctx: &Ctx| plan::plan(s, &Shape { groups, bucket: None, from, to, order }, restrict, ctx);
        // peek at the plan: raw scans over long ranges are answered on a snapped range and held briefly
        let raw = planner(from, to)(&self.ctx(&self.app.wm.read()))?.source == "raw";
        let secs = (span as f64 / 1000.0).max(0.001);
        if raw && !self.raw_only {
            // Raw scans whose aggregate adds up over time are assembled from cached per-hour
            // partials (per-day for unique visitors, whose ids are per day), scanning only
            // what was not seen before.
            let ds = s.ds;
            let additive = matches!(s.agg, Agg::Count | Agg::Rate | Agg::Sum | Agg::Avg | Agg::Min | Agg::Max);
            let day_uniq = s.agg == Agg::Uniq && ds.uniq_field.is_some() && s.field.as_deref().or(ds.default_uniq) == ds.uniq_field;
            let step = if additive && span >= 6 * HOUR { Some(HOUR) } else if day_uniq && span >= 2 * DAY { Some(DAY) } else { None };
            if let Some(step) = step {
                let end = if live { self.now } else { to };
                if let Some(mut rows) = self.table_partial(s, groups, from, end, to, step, restrict, order)? {
                    if s.agg == Agg::Rate {
                        rows.iter_mut().for_each(|r| r.1 = r.1.map(|c| c / secs));
                    }
                    return Ok(rows);
                }
            }
        }
        let t: Arc<Table> = if raw && span > 10 * MIN && !self.raw_only {
            // 1/1000 of the range, at most 30 s
            let g = (span / 1000).clamp(1_000, 30_000);
            let (sf, st) = (from, if live { self.now - self.now.rem_euclid(g) + g } else { to });
            let key = format!("{}|{}", self.app.epoch(s.ds_idx), planner(sf, st)(&self.ctx(&self.app.wm.read()))?.sql);
            match self.app.cache.result(&key, self.now) {
                Some((t, _)) => {
                    self.sources.lock().push("cache".into());
                    t
                }
                None => {
                    let t = self.run(s.ds_idx, planner(sf, st), None)?;
                    self.app.cache.put_result(key, self.now + g, t.clone(), "raw".into(), self.now);
                    t
                }
            }
        } else {
            self.run(s.ds_idx, planner(from, to), None)?
        };
        Ok(t.rows
            .iter()
            .map(|r| {
                let g: Vec<String> = r[..ng].iter().map(|v| v.key()).collect();
                let v = r.get(ng).and_then(|v| v.as_f64());
                (g, if s.agg == Agg::Rate { v.map(|c| c / secs) } else { v })
            })
            .collect())
    }

    /// A raw-scan answer over [from, end) put together from cached per-`step` partials for
    /// the whole steps inside the range plus fresh scans of the two ragged edges. None when
    /// the range is too short for that or the question has too many groups to be worth it.
    #[allow(clippy::too_many_arguments)]
    fn table_partial(&self, s: &Series, groups: &[String], from: Ms, end: Ms, open_to: Ms, step: Ms, restrict: Option<&Expr>, order: Option<(bool, usize)>) -> Result<Option<Vec<(Vec<String>, Option<f64>)>>> {
        let app = self.app;
        let off = app.off;
        let (a, b) = (ceil_to(from, step, off), floor_to(end, step, off));
        if b - a < 2 * step {
            return Ok(None);
        }
        let key = format!("{}|{:?}|{:?}|{}|{}|{step}{}", s.ds.name, s.agg, s.field, s.filter_key, groups.join(","), if open_to > self.now { "" } else { "|past" });
        if app.cache.part_too_wide(&key) {
            return Ok(None);
        }
        let ng = groups.len();
        let epoch = app.epoch(s.ds_idx);
        let need = app.cache.part_need(&key, epoch, a, b);
        let fetch = |f: Ms, t: Ms, label: Option<&'static str>| -> Result<Vec<(Ms, cache::PartRow)>> {
            let table = self.run(s.ds_idx, |ctx| plan::plan(s, &Shape { groups, bucket: Some((step, off)), from: f, to: t, order: None }, None, ctx), label)?;
            Ok(table
                .rows
                .iter()
                .filter_map(|r| {
                    let v = r.get(1 + ng)?.as_f64()?;
                    Some((r[0].as_i64()?, (r[1..1 + ng].iter().map(|x| x.key()).collect(), v, r.get(2 + ng).and_then(|x| x.as_f64()).unwrap_or(0.0))))
                })
                .collect())
        };
        let fetch = &fetch;
        // A ragged edge lies inside one step. For unique visitors (step = a day) it is asked
        // as what it is — the visitors of that slice of the day, without time buckets — so
        // the planner can answer it exactly from the day's first/last-seen tables where
        // those apply, and counts the raw rows where they do not. (Asked per bucket, a
        // part of a day used to be answered with the first-seen-in-day counts of its
        // quarter-hours: short by everyone first seen earlier that day.)
        let edge = move |f: Ms, t: Ms| -> Result<Vec<(Ms, cache::PartRow)>> {
            if s.agg != Agg::Uniq {
                return fetch(f, t, None);
            }
            let table = self.run(s.ds_idx, |ctx| plan::plan(s, &Shape { groups, bucket: None, from: f, to: t, order: None }, None, ctx), None)?;
            Ok(table.rows.iter().filter_map(|r| Some((f, (r[..ng].iter().map(|x| x.key()).collect(), r.get(ng)?.as_f64()?, 0.0)))).collect())
        };
        let mut jobs: Vec<Job<Result<Vec<(Ms, cache::PartRow)>>>> = Vec::new();
        jobs.push(Box::new(move || match need {
            Some((nf, nt)) => fetch(nf, nt, (nf > a).then_some("cache+tail")),
            None => Ok(Vec::new()),
        }));
        // the ragged edges: before the first whole step, and from the last one to the end
        jobs.push(Box::new(move || if from < a { edge(from, a) } else { Ok(Vec::new()) }));
        jobs.push(Box::new(move || if b < open_to { edge(b, open_to) } else { Ok(Vec::new()) }));
        let mut res = par(jobs).into_iter();
        let fresh = res.next().unwrap()?;
        if fresh.len() > cache::PARTIAL_TOO_WIDE {
            app.cache.part_mark_too_wide(&key);
            return Ok(None);
        }
        if let Some((nf, nt)) = need {
            let mut by_bucket: AHashMap<Ms, Vec<cache::PartRow>> = AHashMap::new();
            for (bucket, row) in fresh {
                by_bucket.entry(bucket).or_default().push(row);
            }
            app.cache.part_put(&key, epoch, nf, nt, floor_to(self.now - cache::FINAL_AFTER, step, off), a, (step, off), by_bucket);
        } else {
            self.sources.lock().push("cache".into());
        }
        let agg = s.agg;
        let mut acc: AHashMap<Vec<String>, (f64, f64)> = AHashMap::new();
        let mut add = |row: &cache::PartRow| match acc.get_mut(&row.0) {
            Some(e) => match agg {
                Agg::Min => e.0 = e.0.min(row.1),
                Agg::Max => e.0 = e.0.max(row.1),
                _ => {
                    e.0 += row.1;
                    e.1 += row.2;
                }
            },
            None => {
                acc.insert(row.0.clone(), (row.1, row.2));
            }
        };
        if !app.cache.part_each(&key, epoch, a, b, step, &mut add) {
            // the entry was moved to another window meanwhile: take the direct path
            return Ok(None);
        }
        for edge in res {
            edge?.iter().for_each(|(_, row)| add(row));
        }
        let keep: Option<ahash::AHashSet<&Vec<String>>> = match restrict {
            Some(Expr::Tuples(_, tuples)) => Some(tuples.iter().collect()),
            _ => None,
        };
        let mut rows: Vec<(Vec<String>, Option<f64>)> = acc
            .into_iter()
            .filter(|(g, _)| keep.as_ref().map(|k| k.contains(g)).unwrap_or(true))
            .map(|(g, (v, n))| (g, if agg == Agg::Avg { (n > 0.0).then(|| v / n) } else { Some(v) }))
            .collect();
        if let Some((desc, limit)) = order {
            rows.sort_by(|x, y| {
                let o = match (x.1, y.1) {
                    (Some(p), Some(q)) => if desc { q.partial_cmp(&p) } else { p.partial_cmp(&q) }.unwrap_or(std::cmp::Ordering::Equal),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    _ => std::cmp::Ordering::Equal,
                };
                o.then_with(|| x.0.cmp(&y.0))
            });
            rows.truncate(limit);
        }
        Ok(Some(rows))
    }

    /// Per tuple, one (v, n) pair per bucket of [from, to). `all_groups` says the
    /// tuples are every group there is, so the statement need not filter on them.
    fn timeseries(&self, s: &Series, groups: &[String], tuples: &[Vec<String>], all_groups: bool, interval: Ms, qoff: Ms, from: Ms, to: Ms) -> Result<Vec<Pairs>> {
        let app = self.app;
        let epoch = app.epoch(s.ds_idx);
        // a window that ends now and one in the past (compare-to-previous) keep separate entries,
        // so the two do not keep replacing each other
        let slot = if to >= self.now { "" } else { "|past" };
        let base = format!("{}|{:?}|{:?}|{}|{}|{interval}|{qoff}{}{slot}", s.ds.name, s.agg, s.field, s.filter_key, groups.join(","), if self.raw_only { "|raw" } else { "" });
        let keys: Vec<String> = tuples.iter().map(|t| format!("{base}|{}", t.join("\u{1f}"))).collect();
        let mut span: Option<(Ms, Ms)> = None;
        let mut needing: Vec<usize> = Vec::new();
        for (i, k) in keys.iter().enumerate() {
            if let Some((a, b)) = app.cache.need(k, epoch, from, to) {
                needing.push(i);
                span = Some(match span {
                    Some((x, y)) => (x.min(a), y.max(b)),
                    None => (a, b),
                });
            }
        }
        if let Some((nf, nt)) = span {
            let ng = groups.len();
            let restrict = if ng == 0 || (all_groups && needing.len() == tuples.len()) { None } else { Some(Expr::Tuples(groups.to_vec(), needing.iter().map(|i| tuples[*i].clone()).collect())) };
            let label = (nf > from).then_some("cache+tail");
            let t = self.run(s.ds_idx, |ctx| plan::plan(s, &Shape { groups, bucket: Some((interval, qoff)), from: nf, to: nt, order: None }, restrict.as_ref(), ctx), label)?;
            let mut per: AHashMap<Vec<String>, Vec<(Ms, (f64, f64))>> = AHashMap::new();
            for r in &t.rows {
                let Some(b) = r[0].as_i64() else { continue };
                let Some(v) = r.get(1 + ng).and_then(|v| v.as_f64()) else { continue };
                let n = r.get(2 + ng).and_then(|v| v.as_f64()).unwrap_or(0.0);
                per.entry(r[1..1 + ng].iter().map(|v| v.key()).collect()).or_default().push((b, (v, n)));
            }
            let final_upto = floor_to(self.now - cache::FINAL_AFTER, interval, qoff);
            for i in needing {
                let rows = per.remove(&tuples[i]).unwrap_or_default();
                app.cache.put(&keys[i], epoch, nf, nt, final_upto, from, (interval, qoff), rows.into_iter());
            }
        }
        let cached: Vec<Option<Pairs>> = keys.iter().map(|k| app.cache.read(k, epoch, from, to, interval)).collect();
        if cached.iter().all(|c| c.is_some()) {
            return Ok(cached.into_iter().flatten().collect());
        }
        // Another request moved a cache entry to a different window between our store and
        // our read. Answer this one straight from the database.
        let ng = groups.len();
        let restrict = if ng == 0 || all_groups { None } else { Some(Expr::Tuples(groups.to_vec(), tuples.to_vec())) };
        let t = self.run(s.ds_idx, |ctx| plan::plan(s, &Shape { groups, bucket: Some((interval, qoff)), from, to, order: None }, restrict.as_ref(), ctx), None)?;
        let n = ((to - from) / interval).max(0) as usize;
        let index: AHashMap<&Vec<String>, usize> = tuples.iter().enumerate().map(|(i, t)| (t, i)).collect();
        let mut out: Vec<Pairs> = vec![vec![None; n]; tuples.len()];
        for r in &t.rows {
            let (Some(b), Some(v)) = (r[0].as_i64(), r.get(1 + ng).and_then(|v| v.as_f64())) else { continue };
            let g: Vec<String> = r[1..1 + ng].iter().map(|v| v.key()).collect();
            let slot = (b - from) / interval;
            if let (Some(&ti), true) = (index.get(&g), slot >= 0 && (slot as usize) < n) {
                out[ti][slot as usize] = Some((v, r.get(2 + ng).and_then(|v| v.as_f64()).unwrap_or(0.0)));
            }
        }
        Ok(out)
    }
}

/// What the start of a range without time buckets is aligned to (see `Exec::table`).
fn table_grain(span: Ms) -> Ms {
    if span >= 3 * DAY {
        HOUR
    } else if span >= 2 * HOUR {
        15 * MIN
    } else if span >= 30 * MIN {
        MIN
    } else {
        1000
    }
}

fn bucket_value(agg: Agg, p: Option<(f64, f64)>, interval: Ms) -> Option<f64> {
    match agg {
        Agg::Count | Agg::Uniq | Agg::Sum => Some(p.map(|x| x.0).unwrap_or(0.0)),
        Agg::Rate => Some(p.map(|x| x.0).unwrap_or(0.0) / (interval as f64 / 1000.0)),
        Agg::Avg => p.filter(|x| x.1 > 0.0).map(|x| x.0 / x.1),
        Agg::Min | Agg::Max | Agg::P(_) => p.map(|x| x.0),
    }
}

fn window_total(agg: Agg, ps: &[Option<(f64, f64)>], range: Ms) -> Option<f64> {
    let it = ps.iter().flatten();
    match agg {
        Agg::Count | Agg::Sum => Some(it.map(|x| x.0).sum()),
        Agg::Rate => Some(it.map(|x| x.0).sum::<f64>() / (range as f64 / 1000.0).max(0.001)),
        Agg::Avg => {
            let (a, b) = it.fold((0.0, 0.0), |acc, x| (acc.0 + x.0, acc.1 + x.1));
            (b > 0.0).then(|| a / b)
        }
        Agg::Min => it.map(|x| x.0).fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x)))),
        Agg::Max => it.map(|x| x.0).fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x)))),
        Agg::Uniq | Agg::P(_) => None,
    }
}

fn default_label(r: &SeriesReq) -> String {
    match (&r.label, r.agg.as_str(), &r.field) {
        (Some(l), _, _) if !l.is_empty() => l.clone(),
        (_, "count", _) => format!("{} count", r.dataset),
        (_, "rate", _) => format!("{} / s", r.dataset),
        (_, a, Some(f)) => format!("{a}({f})"),
        (_, a, None) => a.to_string(),
    }
}

fn parse_interval(v: &Option<J>, range: Ms) -> Result<Ms> {
    Ok(match v {
        Some(J::Number(n)) => (n.as_f64().unwrap_or(0.0) as Ms).max(1000),
        Some(J::String(s)) if s != "auto" => s.parse::<f64>().map_err(|_| anyhow!("interval must be \"auto\" or milliseconds"))? as Ms,
        _ => auto_interval(range),
    })
}

fn group_json(groups: &[String], tuple: &[String]) -> J {
    J::Object(groups.iter().zip(tuple).map(|(g, v)| (g.clone(), J::String(v.clone()))).collect())
}

fn exec(app: &App, q: &QueryReq, d: &BatchReq) -> Result<(J, String, usize, Option<Vec<J>>)> {
    let now = crate::app::now_ms();
    let from = q.from.or(d.from).ok_or_else(|| anyhow!("from is required"))? as Ms;
    let to = q.to.or(d.to).ok_or_else(|| anyhow!("to is required"))? as Ms;
    if to <= from {
        bail!("to must be after from");
    }
    let span = to - from;
    let qoff = d.tz_offset_min.unwrap_or(0) * 60_000;
    if q.series.is_empty() || q.series.len() > 8 {
        bail!("a query needs 1 to 8 series");
    }
    // (`project` is the name people use for the `site` field)
    let groups: Vec<String> = q.group_by.clone().unwrap_or_default().into_iter().map(|g| if g == "project" { "site".to_string() } else { g }).collect();
    if groups.len() > 3 {
        bail!("at most 3 group_by fields");
    }
    let outer = filter::parse(q.filter.as_deref().unwrap_or(""))?;
    let mut series: Vec<S> = Vec::new();
    for (i, r) in q.series.iter().enumerate() {
        let ds_idx = DATASETS.iter().position(|x| x.name == r.dataset).ok_or_else(|| anyhow!("unknown dataset '{}'", r.dataset))?;
        let ds = &DATASETS[ds_idx];
        let agg = Agg::parse(&r.agg)?;
        let own = filter::parse(r.filter.as_deref().unwrap_or(""))?;
        let f = filter::and(filter::and(own, outer.clone()), d.scope.expr(ds));
        f.sql(ds)?;
        for g in &groups {
            filter::resolve(ds, g)?;
        }
        let field = r.field.clone().filter(|f| !f.is_empty());
        if let Some(fl) = &field {
            filter::resolve(ds, fl)?;
        }
        if matches!(agg, Agg::Sum | Agg::Avg | Agg::Min | Agg::Max | Agg::P(_)) && field.is_none() {
            bail!("{} needs a field", r.agg);
        }
        let filter_key = format!("{} && {} && {:?}/{:?}", r.filter.as_deref().unwrap_or("").trim(), q.filter.as_deref().unwrap_or("").trim(), d.scope.project, d.scope.source);
        let key = if r.key.is_empty() { ((b'a' + i as u8) as char).to_string() } else { r.key.clone() };
        series.push(S { s: Series { ds, ds_idx, agg, field, filter: f, filter_key }, key, label: default_label(r), show: r.show.unwrap_or(false) });
    }
    let formulas: Vec<(formula::F, String)> = q
        .formulas
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|f| {
            let e = formula::parse(&f.expr)?;
            let mut vars = Vec::new();
            e.vars(&mut vars);
            for v in vars {
                if !series.iter().any(|s| s.key == v) {
                    bail!("formula refers to unknown series '{v}'");
                }
            }
            Ok((e, f.label.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| f.expr.clone())))
        })
        .collect::<Result<_>>()?;
    let desc = q.order.as_deref() != Some("asc");
    let compare = q.compare.as_deref() == Some("previous");
    let shown: Vec<usize> = (0..series.len()).filter(|i| formulas.is_empty() || series[*i].show).collect();
    let x = Exec { app, now, sources: Mutex::new(Vec::new()), rows: AtomicUsize::new(0), debug: d.debug.then(|| Mutex::new(Vec::new())), raw_only: d.raw_only };
    let x = &x;
    let (series, groups, formulas, shown) = (&series, &groups, &formulas, &shown);
    let zero_if_missing = |agg: Agg, v: Option<f64>| if v.is_none() && matches!(agg, Agg::Count | Agg::Rate | Agg::Uniq | Agg::Sum) { Some(0.0) } else { v };
    // the groups to show: the top N by the first series
    let top = |limit: usize| -> Result<(Vec<Vec<String>>, bool)> {
        if groups.is_empty() {
            return Ok((vec![vec![]], true));
        }
        let t: Vec<Vec<String>> = x.table(&series[0].s, groups, from, to, None, Some((desc, limit)))?.into_iter().map(|r| r.0).collect();
        let all = t.len() < limit;
        Ok((t, all))
    };

    let out = match q.shape.as_str() {
        "timeseries" | "" => {
            let interval = parse_interval(&q.interval.clone().or(d.interval.clone()), span)?;
            let (f, t) = (floor_to(from, interval, qoff), ceil_to(to, interval, qoff));
            let n = ((t - f) / interval) as usize;
            if n > 2000 {
                bail!("{n} points is too many; use a larger interval");
            }
            let (tuples, all_groups) = top(q.limit.unwrap_or(10).clamp(1, 1000))?;
            let tuples = &tuples;
            let build = |f: Ms, t: Ms| -> Result<(Vec<Ms>, Vec<J>)> {
                let times: Vec<Ms> = (0..n).map(|i| f + i as Ms * interval).collect();
                if tuples.is_empty() {
                    return Ok((times, vec![]));
                }
                let upto = t.min(now.max(f + 1));
                // per series: buckets per tuple, and (for aggregates that do not add up) the window total per tuple
                let mut jobs: Vec<Job<Result<(Vec<Pairs>, Option<Vec<Option<f64>>>)>>> = Vec::new();
                for s in series.iter() {
                    jobs.push(Box::new(move || Ok((x.timeseries(&s.s, groups, tuples, all_groups, interval, qoff, f, t)?, None))));
                    if matches!(s.s.agg, Agg::Uniq | Agg::P(_)) {
                        jobs.push(Box::new(move || {
                            let restrict = (!groups.is_empty() && !all_groups).then(|| Expr::Tuples(groups.clone(), tuples.clone()));
                            let rows: AHashMap<Vec<String>, Option<f64>> = x.table(&s.s, groups, f, upto, restrict.as_ref(), None)?.into_iter().collect();
                            Ok((Vec::new(), Some(tuples.iter().map(|tu| rows.get(tu).copied().flatten()).collect())))
                        }));
                    }
                }
                let mut results = par(jobs).into_iter();
                let mut data: Vec<Vec<Pairs>> = Vec::new();
                let mut totals: Vec<Vec<Option<f64>>> = Vec::new();
                for s in series.iter() {
                    let d = results.next().unwrap()?.0;
                    totals.push(if matches!(s.s.agg, Agg::Uniq | Agg::P(_)) { results.next().unwrap()?.1.unwrap_or_default() } else { d.iter().map(|ps| window_total(s.s.agg, ps, upto - f)).collect() });
                    data.push(d);
                }
                let mut out = Vec::new();
                for (ti, tu) in tuples.iter().enumerate() {
                    let vals: Vec<Vec<Option<f64>>> = series.iter().enumerate().map(|(si, s)| data[si][ti].iter().map(|p| bucket_value(s.s.agg, *p, interval)).collect()).collect();
                    let group = group_json(groups, tu);
                    for (fi, (fx, label)) in formulas.iter().enumerate() {
                        let values: Vec<J> = (0..n).map(|b| opt_num(fx.eval(&|k| series.iter().position(|s| s.key == k).and_then(|si| vals[si][b])))).collect();
                        let total = fx.eval(&|k| series.iter().position(|s| s.key == k).and_then(|si| totals[si][ti]));
                        out.push(json!({"key": format!("f{fi}"), "label": label, "group": group, "values": values, "total": opt_num(total)}));
                    }
                    for &si in shown.iter() {
                        out.push(json!({"key": series[si].key, "label": series[si].label, "group": group, "values": vals[si].iter().map(|v| opt_num(*v)).collect::<Vec<_>>(), "total": opt_num(totals[si][ti])}));
                    }
                }
                Ok((times, out))
            };
            let shift = t - f;
            let mut jobs: Vec<Job<Result<(Vec<Ms>, Vec<J>)>>> = vec![Box::new(|| build(f, t))];
            if compare {
                jobs.push(Box::new(|| build(f - shift, t - shift)));
            }
            let mut res = par(jobs).into_iter();
            let (times, ser) = res.next().unwrap()?;
            let mut o = json!({"id": q.id, "shape": "timeseries", "interval": interval, "times": times, "series": ser});
            if let Some(prev) = res.next() {
                let (ptimes, pser) = prev?;
                o["compare"] = json!({"times": ptimes, "series": pser});
            }
            o
        }
        "scalar" => {
            // (the previous window ends exactly where this one, once aligned, starts)
            let windows: Vec<(Ms, Ms)> = if compare { vec![(from, to), (from - span, floor_to(from, table_grain(span), app.off))] } else { vec![(from, to)] };
            let mut jobs: Vec<Job<Result<Option<f64>>>> = Vec::new();
            for (wf, wt) in windows.iter().copied() {
                for s in series.iter() {
                    jobs.push(Box::new(move || Ok(zero_if_missing(s.s.agg, x.table(&s.s, &[], wf, wt, None, None)?.first().and_then(|r| r.1)))));
                }
            }
            let all: Vec<Option<f64>> = par(jobs).into_iter().collect::<Result<_>>()?;
            let (cur, prev) = all.split_at(series.len());
            let get = |vals: &[Option<f64>], k: &str| series.iter().position(|s| s.key == k).and_then(|i| vals[i]);
            let mut values = Vec::new();
            for (fi, (fx, label)) in formulas.iter().enumerate() {
                let mut v = json!({"key": format!("f{fi}"), "label": label, "value": opt_num(fx.eval(&|k| get(cur, k)))});
                if compare {
                    v["prev"] = opt_num(fx.eval(&|k| get(prev, k)));
                }
                values.push(v);
            }
            for &si in shown.iter() {
                let mut v = json!({"key": series[si].key, "label": series[si].label, "value": opt_num(cur[si])});
                if compare {
                    v["prev"] = opt_num(prev[si]);
                }
                values.push(v);
            }
            json!({"id": q.id, "shape": "scalar", "values": values})
        }
        "table" | "toplist" => {
            let (tuples, all_groups) = top(q.limit.unwrap_or(50).clamp(1, 1000))?;
            let tuples = &tuples;
            let restrict = (!groups.is_empty() && !all_groups).then(|| Expr::Tuples(groups.clone(), tuples.clone()));
            let restrict = restrict.as_ref();
            // (the previous window ends exactly where this one, once aligned, starts)
            let windows: Vec<(Ms, Ms)> = if compare { vec![(from, to), (from - span, floor_to(from, table_grain(span), app.off))] } else { vec![(from, to)] };
            let mut jobs: Vec<Job<Result<AHashMap<Vec<String>, Option<f64>>>>> = Vec::new();
            if !tuples.is_empty() {
                for (wf, wt) in windows.iter().copied() {
                    for s in series.iter() {
                        jobs.push(Box::new(move || Ok(x.table(&s.s, groups, wf, wt, restrict, None)?.into_iter().collect())));
                    }
                }
            }
            let cols: Vec<AHashMap<Vec<String>, Option<f64>>> = par(jobs).into_iter().collect::<Result<_>>()?;
            let rows_for = |cols: &[AHashMap<Vec<String>, Option<f64>>]| -> Vec<Vec<J>> {
                tuples
                    .iter()
                    .map(|tu| {
                        let val = |si: usize| -> Option<f64> { zero_if_missing(series[si].s.agg, cols[si].get(tu).copied().flatten()) };
                        let mut row: Vec<J> = Vec::new();
                        for (fx, _) in formulas.iter() {
                            row.push(opt_num(fx.eval(&|k| series.iter().position(|s| s.key == k).and_then(val))));
                        }
                        for &si in shown.iter() {
                            row.push(opt_num(val(si)));
                        }
                        row
                    })
                    .collect()
            };
            let ns = series.len();
            let cur = if cols.is_empty() { vec![] } else { rows_for(&cols[..ns]) };
            let mut columns: Vec<J> = groups.iter().map(|g| json!({"name": g, "kind": "group"})).collect();
            for (fi, (_, label)) in formulas.iter().enumerate() {
                columns.push(json!({"name": format!("f{fi}"), "label": label, "kind": "value"}));
            }
            for &si in shown.iter() {
                columns.push(json!({"name": series[si].key, "label": series[si].label, "kind": "value"}));
            }
            let rows: Vec<J> = tuples.iter().zip(&cur).map(|(tu, vals)| J::Array(tu.iter().map(|s| J::String(s.clone())).chain(vals.iter().cloned()).collect())).collect();
            let mut o = json!({"id": q.id, "shape": "table", "columns": columns, "rows": rows});
            if compare {
                o["compare_rows"] = json!(if cols.is_empty() { vec![] } else { rows_for(&cols[ns..]) });
            }
            o
        }
        other => bail!("unknown shape '{other}'"),
    };
    let sources = x.sources.lock().clone();
    let debug = x.debug.as_ref().map(|d| d.lock().clone());
    Ok((out, merge_sources(&sources), x.rows.load(Ordering::Relaxed), debug))
}

fn summary(q: &QueryReq) -> String {
    let s: Vec<String> = q.series.iter().map(|s| format!("{}.{}{} [{}]", s.dataset, s.agg, s.field.as_ref().map(|f| format!("({f})")).unwrap_or_default(), s.filter.as_deref().unwrap_or(""))).collect();
    format!("{} {}{}", if q.shape.is_empty() { "timeseries" } else { &q.shape }, s.join(", "), q.group_by.as_ref().filter(|g| !g.is_empty()).map(|g| format!(" by {}", g.join(","))).unwrap_or_default())
}

/// Answer one query, recording its latency.
pub fn answer(app: &App, q: &QueryReq, d: &BatchReq) -> J {
    let t0 = Instant::now();
    let res = exec(app, q, d);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    match res {
        Ok((mut out, source, rows, debug)) => {
            app.perf.record(ms, &source, || summary(q));
            out["meta"] = json!({"ms": num((ms * 1000.0).round() / 1000.0), "source": source, "rows": rows});
            if let Some(d) = debug {
                out["meta"]["statements"] = J::Array(d);
            }
            out
        }
        Err(e) => json!({"id": q.id, "error": format!("{e:#}")}),
    }
}

/// Answer one query in process without recording it in the latency statistics: the
/// server's own questions (alert evaluation) are not what the Performance page measures.
pub fn answer_quiet(app: &App, q: &QueryReq, d: &BatchReq) -> Result<J> {
    exec(app, q, d).map(|r| r.0)
}

pub async fn batch(app: Arc<App>, req: BatchReq) -> Result<J> {
    if req.queries.is_empty() || req.queries.len() > 64 {
        bail!("queries must have 1 to 64 entries");
    }
    let t0 = Instant::now();
    let req = Arc::new(req);
    let results = if req.queries.len() == 1 {
        let (app, req) = (app.clone(), req.clone());
        vec![tokio::task::spawn_blocking(move || answer(&app, &req.queries[0], &req)).await?]
    } else {
        let handles: Vec<_> = (0..req.queries.len())
            .map(|i| {
                let (app, req) = (app.clone(), req.clone());
                tokio::spawn(async move {
                    let _slot = match WIDGET_SLOTS.as_ref() {
                        Some(s) => s.acquire().await.ok(),
                        None => None,
                    };
                    tokio::task::spawn_blocking(move || answer(&app, &req.queries[i], &req)).await
                })
            })
            .collect();
        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            out.push(h.await??);
        }
        out
    };
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(json!({"ms": num((ms * 1000.0).round() / 1000.0), "results": results}))
}
