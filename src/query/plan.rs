//! Turning one series (dataset + aggregation + filter [+ groups, + buckets])
//! into one SQL statement, served from the smallest rollup that can answer
//! it, falling back to raw rows only for the parts a rollup cannot cover.

use crate::filter::{self, Expr};
use crate::rollup::Wm;
use crate::schema::*;
use ahash::AHashSet;
use anyhow::{anyhow, bail, Result};
use parking_lot::RwLock;

/// Property keys that are not rolled up (too many distinct values).
pub static PROPS_EXCLUDED: crate::app::PerApp<RwLock<AHashSet<String>>> = crate::app::PerApp::new();

/// The start of an open day that has taken events out of order (a row older than the
/// minute being rolled up: a backfill, a retried beacon), or `i64::MIN`. Within such a day
/// a visitor's "first seen today" count can sit in a later bucket than their earliest
/// event, so "unique visitors of today up to 14:00" cannot be read off the buckets before
/// 14:00: the planner counts the raw rows for that question instead. Totals of the whole
/// day so far, per-bucket counts and — once the day is over — every range are not affected.
/// Set by the writer (and kept in `meta_kv` as `unordered_day`).
pub static UNORDERED_DAY: crate::app::PerApp<Unordered> = crate::app::PerApp::new();

pub struct Unordered(pub std::sync::atomic::AtomicI64);
impl Default for Unordered {
    fn default() -> Self {
        Unordered(std::sync::atomic::AtomicI64::new(i64::MIN))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Agg {
    Count,
    Rate,
    Uniq,
    Sum,
    Avg,
    Min,
    Max,
    P(f64),
}

impl Agg {
    pub fn parse(s: &str) -> Result<Agg> {
        Ok(match s {
            "count" => Agg::Count,
            "rate" => Agg::Rate,
            "uniq" => Agg::Uniq,
            "sum" => Agg::Sum,
            "avg" => Agg::Avg,
            "min" => Agg::Min,
            "max" => Agg::Max,
            "p50" => Agg::P(0.5),
            "p75" => Agg::P(0.75),
            "p90" => Agg::P(0.9),
            "p95" => Agg::P(0.95),
            "p99" => Agg::P(0.99),
            other => bail!("unknown aggregation '{other}'"),
        })
    }
}

#[derive(Clone)]
pub struct Series {
    pub ds: &'static Dataset,
    pub ds_idx: usize,
    pub agg: Agg,
    pub field: Option<String>,
    pub filter: Expr,
    /// canonical text of the filter, for cache keys
    pub filter_key: String,
}

pub struct Ctx {
    pub off: Ms,
    pub wm: Wm,
    pub now: Ms,
    /// answer from raw rows only (used to check the rollups against the truth)
    pub raw_only: bool,
    /// which open database this is for (`App::uid`): planner state is kept per database
    pub app: u64,
}

pub struct Planned {
    pub sql: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq)]
struct Seg {
    /// None = the delta table
    level: Option<usize>,
    from: Ms,
    to: Ms,
}

struct Tier<'a> {
    off: Ms,
    wm: &'a Wm,
    segs: Vec<Seg>,
    raw: Vec<(Ms, Ms)>,
}

impl Tier<'_> {
    /// Cover [from, to) with the coarsest buckets available: `levels`
    /// descending, then the delta at `delta` granularity, then raw rows.
    fn cover(&mut self, levels: &[usize], delta: Option<usize>, from: Ms, to: Ms) {
        if from >= to {
            return;
        }
        match levels.split_first() {
            Some((&l, rest)) => {
                let step = LEVELS[l];
                let a = ceil_to(from, step, self.off);
                let b = floor_to(to, step, self.off).min(self.wm[l]);
                if a < b {
                    self.segs.push(Seg { level: Some(l), from: a, to: b });
                    self.cover(rest, delta, from, a);
                    self.cover(rest, delta, b, to);
                } else {
                    self.cover(rest, delta, from, to);
                }
            }
            None => match delta {
                Some(f) => {
                    let step = LEVELS[f];
                    let a = ceil_to(from, step, self.off).max(self.wm[f]);
                    let b = floor_to(to, step, self.off);
                    if a < b {
                        self.segs.push(Seg { level: None, from: a, to: b });
                        if from < a {
                            self.raw.push((from, a));
                        }
                        if b < to {
                            self.raw.push((b, to));
                        }
                    } else {
                        self.raw.push((from, to));
                    }
                }
                None => self.raw.push((from, to)),
            },
        }
    }
}

fn tier<'a>(ctx: &'a Ctx, r: &RollupDef, max_level: Option<usize>, from: Ms, to: Ms) -> Tier<'a> {
    let mut levels: Vec<usize> = r.levels.iter().copied().filter(|l| max_level.map(|m| *l <= m).unwrap_or(true)).collect();
    // Every table read costs a little, whatever its size. Between the finest level and the
    // coarsest one in play, only the hour level earns its place.
    if let (Some(&lo), Some(&hi)) = (levels.first(), levels.last()) {
        levels.retain(|&l| l == lo || l == hi || l == 2 || l == L_DAY);
    }
    levels.reverse();
    let delta = if levels.contains(&r.finest()) { Some(r.finest()) } else { None };
    let mut t = Tier { off: ctx.off, wm: &ctx.wm, segs: Vec::new(), raw: Vec::new() };
    t.cover(&levels, delta, from, to);
    // neighbouring spans of one table become one read
    t.segs.sort_by_key(|s| (s.level, s.from));
    let mut merged: Vec<Seg> = Vec::new();
    for s in t.segs.drain(..) {
        match merged.last_mut() {
            Some(last) if last.level == s.level && last.to == s.from => last.to = s.to,
            _ => merged.push(s),
        }
    }
    t.segs = merged;
    t
}

/// Does the rollup have every field the filter and the grouping need?
fn covers(ds: &Dataset, r: &RollupDef, fields: &[String]) -> bool {
    fields.iter().all(|f| if f == "\u{0}text" { r.dims.contains(&ds.text_field) } else { r.dims.contains(&f.as_str()) })
}

fn pick<'a>(ds: &'a Dataset, fields: &[String], ok: impl Fn(&RollupDef) -> bool) -> Option<&'a RollupDef> {
    ds.rollups.iter().filter(|r| covers(ds, r, fields) && ok(r)).min_by_key(|r| (r.dims.len(), r.finest()))
}

fn group_list(n: usize) -> String {
    (1..=n).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
}

fn label(r: &RollupDef, t: &Tier) -> String {
    let coarsest = t.segs.iter().filter_map(|s| s.level).max();
    let mut s = match coarsest {
        Some(l) => format!("rollup:{}/{}", r.id, LEVEL_NAMES[l]),
        None if !t.segs.is_empty() => format!("rollup:{}/live", r.id),
        None => "raw".into(),
    };
    if coarsest.is_some() && !t.raw.is_empty() {
        s += "+raw";
    }
    s
}

pub struct Shape<'a> {
    /// group-by field names
    pub groups: &'a [String],
    /// (interval, alignment offset) for time series; from/to must be aligned to it
    pub bucket: Option<(Ms, Ms)>,
    pub from: Ms,
    pub to: Ms,
    /// ORDER BY value (desc?) LIMIT n — tables and top-N
    pub order: Option<(bool, usize)>,
}

/// A question on events that involves exactly one free-form property — filtered at
/// the top level, grouped by, or both — restated over the (key, value) rollup.
fn props_rewrite(s: &Series, filt: &Expr, groups: &[String], app: u64) -> Option<(Series, Vec<String>)> {
    fn has_props(e: &Expr) -> bool {
        let mut f = Vec::new();
        e.fields(&mut f);
        f.iter().any(|x| x.starts_with("props."))
    }
    fn set(key: &mut Option<String>, k: &str) -> bool {
        match key {
            Some(existing) => existing == k,
            None => {
                *key = Some(k.to_string());
                true
            }
        }
    }
    fn tr(e: &Expr, key: &mut Option<String>) -> Option<Expr> {
        let is = |k: &str| Expr::In("pkey".into(), vec![k.to_string()]);
        Some(match e {
            Expr::And(v) => Expr::And(v.iter().map(|x| tr(x, key)).collect::<Option<Vec<_>>>()?),
            Expr::In(f, vals) if f.starts_with("props.") => {
                if !set(key, &f[6..]) || vals.iter().any(|v| v.is_empty()) {
                    return None;
                }
                Expr::And(vec![is(&f[6..]), Expr::In("pval".into(), vals.clone())])
            }
            Expr::Like(f, p) if f.starts_with("props.") => {
                if !set(key, &f[6..]) {
                    return None;
                }
                Expr::And(vec![is(&f[6..]), Expr::Like("pval".into(), p.clone())])
            }
            Expr::Exists(f) if f.starts_with("props.") => {
                if !set(key, &f[6..]) {
                    return None;
                }
                is(&f[6..])
            }
            Expr::Tuples(fs, tuples) if fs.iter().any(|f| f.starts_with("props.")) => {
                let mut names = Vec::new();
                for (i, f) in fs.iter().enumerate() {
                    if let Some(k) = f.strip_prefix("props.") {
                        if !set(key, k) || tuples.iter().any(|t| t[i].is_empty()) {
                            return None;
                        }
                        names.push("pval".to_string());
                    } else {
                        names.push(f.clone());
                    }
                }
                Expr::And(vec![is(key.as_deref()?), Expr::Tuples(names, tuples.clone())])
            }
            // a property under OR / NOT, or compared as a number, cannot be answered row-per-property
            other if has_props(other) => return None,
            other => other.clone(),
        })
    }
    if !matches!(s.agg, Agg::Count | Agg::Rate | Agg::Uniq | Agg::Sum | Agg::Avg | Agg::Min | Agg::Max) {
        return None;
    }
    match (&s.agg, s.field.as_deref()) {
        (Agg::Count | Agg::Rate, _) | (Agg::Uniq, None | Some("visitor_id")) | (_, Some("value")) => {}
        _ => return None,
    }
    let mut key = None;
    let mut filter = tr(filt, &mut key)?;
    let mut new_groups = Vec::new();
    let mut constrained = key.is_some();
    for g in groups {
        match g.strip_prefix("props.") {
            Some(k) => {
                if !set(&mut key, k) {
                    return None;
                }
                new_groups.push("pval".to_string());
            }
            None => new_groups.push(g.clone()),
        }
    }
    let key = key?;
    if PROPS_EXCLUDED.by(app).read().contains(&key) {
        return None;
    }
    if !constrained {
        filter = filter::and(filter, Expr::In("pkey".into(), vec![key]));
        constrained = true;
    }
    let _ = constrained;
    let ds = dataset("event_props")?;
    Some((Series { ds, ds_idx: crate::ingest::EVENT_PROPS, agg: s.agg, field: s.field.clone(), filter, filter_key: String::new() }, new_groups))
}

/// Plan one series. Output columns: [b,] groups…, v [, n] — the second value
/// column only for `avg` time series (sum and count, so buckets can be merged).
pub fn plan(s: &Series, shape: &Shape, extra: Option<&Expr>, ctx: &Ctx) -> Result<Planned> {
    let ds = s.ds;
    let filt = match extra {
        Some(e) => filter::and(s.filter.clone(), e.clone()),
        None => s.filter.clone(),
    };
    if ds.name == "events" && !ctx.raw_only {
        if let Some((s2, groups2)) = props_rewrite(s, &filt, shape.groups, ctx.app) {
            let shape2 = Shape { groups: &groups2, bucket: shape.bucket, from: shape.from, to: shape.to, order: shape.order };
            match plan(&s2, &shape2, None, ctx) {
                Ok(p) if p.source != "raw" => return Ok(p),
                _ => {}
            }
        }
    }
    let mut where_sql = filt.sql(ds)?;
    // grouping by a free-form key only looks at rows that have it
    for g in shape.groups {
        if let (col, FType::Json) = filter::resolve(ds, g)? {
            where_sql = format!("{where_sql} AND {col} IS NOT NULL");
        }
    }
    let mut fields = Vec::new();
    filt.fields(&mut fields);
    fields.extend(shape.groups.iter().cloned());
    let ng = shape.groups.len();
    let nb = shape.bucket.is_some() as usize;
    let two = shape.bucket.is_some();
    let gcols: Vec<String> = shape.groups.iter().map(|g| filter::resolve(ds, g).map(|x| x.0)).collect::<Result<_>>()?;
    let field = match (&s.agg, &s.field) {
        (Agg::Count | Agg::Rate, _) => None,
        (Agg::Uniq, None) => Some(ds.default_uniq.ok_or_else(|| anyhow!("uniq needs a field in dataset {}", ds.name))?.to_string()),
        (_, Some(f)) => Some(f.clone()),
        (a, None) => bail!("{a:?} needs a field"),
    };
    let order_sql = |expr: &str| match shape.order {
        Some((desc, n)) => format!(" ORDER BY {expr} {} NULLS LAST, {} LIMIT {n}", if desc { "DESC" } else { "ASC" }, if ng + nb > 0 { group_list(ng + nb) } else { "1".into() }),
        None => String::new(),
    };
    let group_sql = if ng + nb > 0 { format!(" GROUP BY {}", group_list(ng + nb)) } else { String::new() };
    let bexpr = |col: &str| shape.bucket.map(|(i, o)| format!("{} AS b, ", bucket_expr(col, i, o))).unwrap_or_default();
    let gsel = if ng > 0 { format!("{}, ", gcols.join(", ")) } else { String::new() };
    // levels usable for time buckets: they must nest inside the interval and share its alignment
    let max_level = |r: &RollupDef| -> Option<Option<usize>> {
        match shape.bucket {
            None => Some(None),
            Some((i, o)) => r.levels.iter().copied().filter(|&l| LEVELS[l] <= i && i % LEVELS[l] == 0 && (o - ctx.off) % LEVELS[l] == 0).max().map(Some),
        }
    };
    let simple_groups = shape.groups.iter().all(|g| ds.field(g).is_some());

    // ---- additive aggregates from rollups
    let simple_groups = simple_groups && !ctx.raw_only;
    if matches!(s.agg, Agg::Count | Agg::Rate | Agg::Sum | Agg::Avg | Agg::Min | Agg::Max) && simple_groups {
        let m = field.as_deref();
        let cand = pick(ds, &fields, |r| {
            (m.is_none() || r.measures.contains(&m.unwrap())) && !(ds.delta_rows && matches!(s.agg, Agg::Min | Agg::Max)) && max_level(r).is_some()
        });
        if let Some(r) = cand {
            let t = tier(ctx, r, max_level(r).unwrap(), shape.from, shape.to);
            if !t.segs.is_empty() && (ds.view_sql.is_none() || t.raw.is_empty()) {
                let (cols, raw_cols, agg, ord): (String, String, String, String) = match s.agg {
                    Agg::Count | Agg::Rate => ("cnt".into(), "1 AS cnt".into(), "sum(cnt)".into(), "sum(cnt)".into()),
                    Agg::Sum => {
                        let m = m.unwrap();
                        (format!("s_{m}"), format!("{m} AS s_{m}"), format!("sum(s_{m})"), format!("sum(s_{m})"))
                    }
                    Agg::Avg => {
                        let m = m.unwrap();
                        let ratio = format!("sum(s_{m}) / nullif(sum(n_{m}), 0)");
                        (
                            format!("s_{m}, n_{m}"),
                            format!("{m} AS s_{m}, CAST({m} IS NOT NULL AS BIGINT) AS n_{m}"),
                            if two { format!("sum(s_{m}), sum(n_{m})") } else { ratio.clone() },
                            ratio,
                        )
                    }
                    Agg::Min => {
                        let m = m.unwrap();
                        (format!("mn_{m}"), format!("{m} AS mn_{m}"), format!("min(mn_{m})"), format!("min(mn_{m})"))
                    }
                    _ => {
                        let m = m.unwrap();
                        (format!("mx_{m}"), format!("{m} AS mx_{m}"), format!("max(mx_{m})"), format!("max(mx_{m})"))
                    }
                };
                let mut parts = Vec::new();
                for seg in &t.segs {
                    let table = match seg.level {
                        Some(l) => r.table(ds, l),
                        None => r.delta(ds),
                    };
                    parts.push(format!("SELECT bucket, {gsel}{cols} FROM {table} WHERE bucket >= {} AND bucket < {} AND {where_sql}", seg.from, seg.to));
                }
                for (a, b) in &t.raw {
                    parts.push(format!("SELECT ts AS bucket, {gsel}{raw_cols} FROM {} WHERE ts >= {a} AND ts < {b} AND {where_sql}", ds.name));
                }
                let sql = format!("SELECT {}{gsel}{agg} FROM ({}){group_sql}{}", bexpr("bucket"), parts.join(" UNION ALL "), order_sql(&ord));
                return Ok(Planned { sql, source: label(r, &t) });
            }
        }
    }

    // ---- exact unique visitors from first-seen counts
    if s.agg == Agg::Uniq && simple_groups && field.as_deref() == ds.uniq_field && ds.uniq_field.is_some() {
        // First-seen counts are per rollup group. They add up to distinct visitors only if no
        // visitor can sit in two of the groups being summed: every dimension of the rollup must
        // be fixed to one value by the filter or be a group-by column. (Sites never share ids.)
        let mut pinned = Vec::new();
        filt.pinned(&mut pinned);
        let exact = |r: &RollupDef| r.dims.iter().all(|d| *d == "site" || pinned.iter().any(|p| p == d) || shape.groups.iter().any(|g| g == d));
        if let Some(r) = pick(ds, &fields, |r| r.uniq && exact(r)) {
            if let Some((interval, o)) = shape.bucket {
                // one bucket = one rollup bucket: the per-level first-seen counts are exact —
                // for whole buckets only. A range that starts or ends inside a bucket (the
                // ragged edges `Exec::table_partial` asks for per day) would sum the finer
                // tables' "first seen in the coarse bucket" counts over part of it: that
                // misses every visitor first seen in the part left out (and those counts are
                // not even kept for days recounted from raw rows). Such a slice is counted
                // from the raw rows below.
                let whole = shape.from == floor_to(shape.from, interval, o) && shape.to == floor_to(shape.to, interval, o);
                let k = r.levels.iter().copied().find(|&l| whole && LEVELS[l] == interval && (o - ctx.off) % interval == 0);
                if let Some(k) = k {
                    let t = tier(ctx, r, Some(k), shape.from, shape.to);
                    if t.raw.is_empty() && !t.segs.is_empty() {
                        let parts: Vec<String> = t
                            .segs
                            .iter()
                            .map(|seg| {
                                let table = match seg.level {
                                    Some(l) => r.table(ds, l),
                                    None => r.delta(ds),
                                };
                                format!("SELECT bucket, {gsel}u{k} AS u FROM {table} WHERE bucket >= {} AND bucket < {} AND {where_sql}", seg.from, seg.to)
                            })
                            .collect();
                        let sql = format!("SELECT {}{gsel}sum(u) FROM ({}){group_sql}", bexpr("bucket"), parts.join(" UNION ALL "));
                        return Ok(Planned { sql, source: label(r, &t) });
                    }
                }
            } else if let Some(p) = uniq_range(s, r, shape, &gsel, &where_sql, ctx) {
                let outer_group = if ng > 0 { format!(" GROUP BY {}", group_list(ng)) } else { String::new() };
                let sql = format!("SELECT {gsel}sum(v) FROM ({}){outer_group}{}", p.sql, order_sql("sum(v)"));
                return Ok(Planned { sql, source: p.source });
            }
        }
    }

    // ---- distinct values of a field some rollup has as a dimension (signed-in users, pages,
    // routes …): that rollup holds one row per value and bucket, so the distinct values of a
    // range are the distinct values of its rows — exact over any number of days, whatever
    // the field (no assumption that a value stays within a day). The ragged edges of a
    // range that is not on a bucket boundary are read from the raw rows in the same statement.
    if s.agg == Agg::Uniq && simple_groups && !ds.delta_rows && ds.view_sql.is_none() {
        if let Some(f) = field.as_deref().filter(|f| ds.field(f).map(|x| x.ty == FType::Str).unwrap_or(false)) {
            let mut need = fields.clone();
            need.push(f.to_string());
            if let Some(r) = pick(ds, &need, |r| max_level(r).is_some()) {
                let t = tier(ctx, r, max_level(r).unwrap(), shape.from, shape.to);
                if !t.segs.is_empty() {
                    let mut parts = Vec::new();
                    for seg in &t.segs {
                        let table = match seg.level {
                            Some(l) => r.table(ds, l),
                            None => r.delta(ds),
                        };
                        parts.push(format!("SELECT bucket, {gsel}{f} AS f FROM {table} WHERE bucket >= {} AND bucket < {} AND {where_sql}", seg.from, seg.to));
                    }
                    for (a, b) in &t.raw {
                        parts.push(format!("SELECT ts AS bucket, {gsel}{f} AS f FROM {} WHERE ts >= {a} AND ts < {b} AND {where_sql}", ds.name));
                    }
                    let sql = format!("SELECT {}{gsel}count(DISTINCT f) FROM ({}){group_sql}{}", bexpr("bucket"), parts.join(" UNION ALL "), order_sql("count(DISTINCT f)"));
                    return Ok(Planned { sql, source: label(r, &t) });
                }
            }
        }
    }

    // ---- percentiles from log-scale histograms
    if let (Agg::P(p), true) = (s.agg, simple_groups) {
        let m = field.clone().unwrap();
        if let Some(r) = pick(ds, &fields, |r| r.hist == Some(m.as_str()) && max_level(r).is_some()) {
            let t = tier(ctx, r, max_level(r).unwrap(), shape.from, shape.to);
            if !t.segs.is_empty() {
                let mut parts = Vec::new();
                for seg in &t.segs {
                    let table = match seg.level {
                        Some(l) => r.hist_table(ds, l),
                        None => r.hist_delta(ds),
                    };
                    parts.push(format!("SELECT bucket, {gsel}bin, cnt FROM {table} WHERE bucket >= {} AND bucket < {} AND {where_sql}", seg.from, seg.to));
                }
                for (a, b) in &t.raw {
                    parts.push(format!("SELECT ts AS bucket, {gsel}{} AS bin, 1 AS cnt FROM {} WHERE ts >= {a} AND ts < {b} AND {m} IS NOT NULL AND {where_sql}", bin_expr(&m), ds.name));
                }
                let keys = group_list(ng + nb);
                let part = if ng + nb > 0 { format!("PARTITION BY {}", (1..=ng + nb).map(|i| format!("k{i}")).collect::<Vec<_>>().join(", ")) } else { String::new() };
                // name the key columns k1..kn so the window can refer to them
                let mut ksel: Vec<String> = Vec::new();
                if let Some((i, o)) = shape.bucket {
                    ksel.push(format!("{} AS k1", bucket_expr("bucket", i, o)));
                }
                for (j, g) in gcols.iter().enumerate() {
                    ksel.push(format!("{g} AS k{}", j + 1 + nb));
                }
                let ksel_s = if ksel.is_empty() { String::new() } else { format!("{}, ", ksel.join(", ")) };
                let knames = if ng + nb > 0 { format!("{}, ", (1..=ng + nb).map(|i| format!("k{i}")).collect::<Vec<_>>().join(", ")) } else { String::new() };
                let gb = if ng + nb > 0 { format!(" GROUP BY {keys}") } else { String::new() };
                let val = bin_value("min(bin)");
                let sql = format!(
                    "WITH h AS (SELECT {ksel_s}bin, sum(cnt) AS c FROM ({}) GROUP BY {}), \
                     w AS (SELECT {knames}bin, sum(c) OVER ({part} ORDER BY bin) AS cum, sum(c) OVER ({part}) AS tot FROM h) \
                     SELECT {knames}{val} FROM w WHERE cum >= {p} * tot{gb}{}",
                    parts.join(" UNION ALL "),
                    group_list(ng + nb + 1),
                    order_sql(&val)
                );
                return Ok(Planned { sql, source: label(r, &t) });
            }
        }
    }

    // ---- raw rows
    let fexpr = match &field {
        Some(f) => {
            let (col, ty) = filter::resolve(ds, f)?;
            Some(if ty == FType::Json && s.agg != Agg::Uniq { format!("TRY_CAST({col} AS DOUBLE)") } else { col })
        }
        None => None,
    };
    let f = fexpr.as_deref().unwrap_or("");
    let (agg, ord) = match s.agg {
        Agg::Count | Agg::Rate => ("count(*)".to_string(), "count(*)".to_string()),
        Agg::Sum => (format!("sum({f})"), format!("sum({f})")),
        Agg::Avg => (if two { format!("sum({f}), count({f})") } else { format!("avg({f})") }, format!("avg({f})")),
        Agg::Min => (format!("min({f})"), format!("min({f})")),
        Agg::Max => (format!("max({f})"), format!("max({f})")),
        Agg::Uniq => (format!("count(DISTINCT {f})"), format!("count(DISTINCT {f})")),
        // nearest rank, the same definition the histograms answer with
        Agg::P(p) => (format!("quantile_disc({f}, {p})"), format!("quantile_disc({f}, {p})")),
    };
    let sql = format!(
        "SELECT {}{gsel}{agg} FROM {} WHERE ts >= {} AND ts < {} AND {where_sql}{group_sql}{}",
        bexpr("ts"),
        ds.name,
        shape.from,
        shape.to,
        order_sql(&ord)
    );
    Ok(Planned { sql, source: "raw".into() })
}

/// Unique visitors over an arbitrary range, as a UNION of pieces that each
/// yield (groups…, v) and add up: visitor ids change at every home-timezone
/// midnight, so days are independent.
///  - whole days, and today so far: sum of first-seen-in-day counts
///  - the tail of a closed day (range starts mid-day): last-seen counts
///  - the head of a closed day (range ends mid-day): first-seen counts
///  - anything else (a slice inside one day): count(DISTINCT) on raw rows
fn uniq_range(s: &Series, r: &RollupDef, shape: &Shape, gsel: &str, where_sql: &str, ctx: &Ctx) -> Option<Planned> {
    let ds = s.ds;
    let off = ctx.off;
    let uf = ds.uniq_field?;
    let (from, to) = (shape.from, shape.to);
    let live = to >= ctx.now - 5_000;
    let fine = LEVELS[r.finest()];
    let to_eff = if live { ceil_to(ctx.now + 1, fine, off) } else { to };
    if from >= to_eff {
        return None;
    }
    let closed = ctx.wm[L_DAY];
    let ng = shape.groups.len();
    let gb = if ng > 0 { format!(" GROUP BY {}", group_list(ng)) } else { String::new() };
    let mut pieces: Vec<String> = Vec::new();
    let mut used_raw = false;
    let mut used_rollup = false;
    let mut raw = |a: Ms, b: Ms, pieces: &mut Vec<String>| {
        pieces.push(format!("SELECT {gsel}count(DISTINCT {uf}) AS v FROM {} WHERE ts >= {a} AND ts < {b} AND {where_sql}{gb}", ds.name));
    };
    let fl = |col: &str, a: Ms, b: Ms| format!("SELECT {gsel}sum({col}) AS v FROM {} WHERE bucket >= {a} AND bucket < {b} AND {where_sql}{gb}", r.fl_table(ds));
    let mut tiered = |a: Ms, b: Ms, max: Option<usize>, pieces: &mut Vec<String>| -> bool {
        let t = tier(ctx, r, max, a, b);
        if !t.raw.is_empty() || t.segs.is_empty() {
            return t.raw.is_empty();
        }
        let parts: Vec<String> = t
            .segs
            .iter()
            .map(|seg| {
                let table = match seg.level {
                    Some(l) => r.table(ds, l),
                    None => r.delta(ds),
                };
                format!("SELECT {gsel}u{L_DAY} AS u FROM {table} WHERE bucket >= {} AND bucket < {} AND {where_sql}", seg.from, seg.to)
            })
            .collect();
        pieces.push(format!("SELECT {gsel}sum(u) AS v FROM ({}){gb}", parts.join(" UNION ALL ")));
        true
    };

    let mut cursor = from;
    let d0 = ceil_to(from, DAY, off);
    if from != d0 {
        let end = d0.min(to_eff);
        if end == d0 && d0 <= closed && from == floor_to(from, FL_STEP, off) {
            pieces.push(fl("vd", from, d0));
            used_rollup = true;
        } else {
            raw(from, end, &mut pieces);
            used_raw = true;
        }
        cursor = end;
    }
    if cursor < to_eff {
        let dn = if live { to_eff } else { floor_to(to_eff, DAY, off) };
        if cursor < dn {
            if !tiered(cursor, dn, None, &mut pieces) {
                return None;
            }
            used_rollup = true;
        }
        if dn < to_eff {
            // range ends inside a day, in the past
            if dn + DAY <= closed && to_eff == floor_to(to_eff, FL_STEP, off) {
                pieces.push(fl("fd", dn, to_eff));
                used_rollup = true;
            } else {
                // first-seen counts up to a point inside today: exact when the point is on a bucket
                // edge and the day's events arrived in order
                let unordered = UNORDERED_DAY.by(ctx.app).0.load(std::sync::atomic::Ordering::Relaxed) == dn;
                if unordered || to_eff != floor_to(to_eff, fine, off) || !tiered(dn, to_eff, Some(L_DAY - 1), &mut pieces) {
                    raw(dn, to_eff, &mut pieces);
                    used_raw = true;
                } else {
                    used_rollup = true;
                }
            }
        }
    }
    if pieces.is_empty() || (used_raw && ds.view_sql.is_some()) {
        return None;
    }
    let source = match (used_rollup, used_raw) {
        (true, true) => format!("rollup:{}/uniq+raw", r.id),
        (true, false) => format!("rollup:{}/uniq", r.id),
        _ => "raw".into(),
    };
    Some(Planned { sql: pieces.join(" UNION ALL "), source })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(now: Ms) -> Ctx {
        Ctx { off: 0, wm: crate::rollup::target_wm(now, 0), now, raw_only: false, app: 0 }
    }
    fn series(ds: &str, agg: Agg, field: Option<&str>, f: &str) -> Series {
        let d = dataset(ds).unwrap();
        Series { ds: d, ds_idx: 0, agg, field: field.map(String::from), filter: filter::parse(f).unwrap(), filter_key: f.into() }
    }

    #[test]
    fn tiers_cover_the_range_exactly_once() {
        let now = 1_766_500_000_000 + 7 * HOUR + 13 * MIN + 20_000;
        let c = ctx(now);
        let r = &dataset("events").unwrap().rollups[0];
        let (from, to) = (now - 3 * DAY - 5 * MIN - 7_000, now);
        let t = tier(&c, r, None, from, to);
        let mut spans: Vec<(Ms, Ms)> = t.segs.iter().map(|s| (s.from, s.to)).chain(t.raw.iter().copied()).collect();
        spans.sort();
        assert_eq!(spans.first().unwrap().0, from);
        assert_eq!(spans.last().unwrap().1, to);
        for w in spans.windows(2) {
            assert_eq!(w[0].1, w[1].0, "gap or overlap in {spans:?}");
        }
        assert!(t.segs.iter().any(|s| s.level == Some(L_DAY)));
        assert!(t.segs.iter().any(|s| s.level.is_none()));
    }

    #[test]
    fn picks_rollups() {
        let now = 1_766_500_000_000;
        let c = ctx(now);
        let s = series("events", Agg::Count, None, "name:pageview");
        let g = vec!["country".to_string()];
        let p = plan(&s, &Shape { groups: &g, bucket: Some((HOUR, 0)), from: floor_to(now - 7 * DAY, HOUR, 0), to: ceil_to(now, HOUR, 0), order: None }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:country/1h"), "{}", p.source);
        assert!(p.sql.contains("r_events_country_1h"));
        // one free-form property → the (key, value) rollup
        let s = series("events", Agg::Count, None, "props.plan:pro");
        let p = plan(&s, &Shape { groups: &[], bucket: None, from: floor_to(now - DAY, 15 * MIN, 0), to: ceil_to(now + DAY, DAY, 0), order: None }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:kv"), "{}", p.source);
        assert!(p.sql.contains("pkey = 'plan'") && p.sql.contains("pval = 'pro'"), "{}", p.sql);
        // a property mixed with another dimension, or negated, needs the raw rows
        for f in ["props.plan:pro country:IN", "-props.plan:pro", "props.plan:pro OR name:signup", "props.seats:>5"] {
            let s = series("events", Agg::Count, None, f);
            let p = plan(&s, &Shape { groups: &[], bucket: None, from: now - DAY, to: now, order: None }, None, &c).unwrap();
            assert_eq!(p.source, "raw", "{f}");
        }
        // unique visitors add up only when every rollup dimension is fixed or grouped
        let s = series("events", Agg::Uniq, None, "country:(IN OR AE)");
        let p = plan(&s, &Shape { groups: &[], bucket: None, from: now - DAY, to: now, order: None }, None, &c).unwrap();
        assert_eq!(p.source, "raw");
        let s = series("events", Agg::Uniq, None, "");
        let g = vec!["country".to_string()];
        let p = plan(&s, &Shape { groups: &g, bucket: None, from: floor_to(now - 7 * DAY, DAY, 0), to: now, order: None }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:v_country/uniq"), "{}", p.source);
        // two dimensions at once → the cube
        let s = series("events", Agg::Count, None, "country:IN device:mobile");
        let p = plan(&s, &Shape { groups: &[], bucket: None, from: now - 30 * DAY, to: now, order: None }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:cube"), "{}", p.source);
        // percentiles
        let s = series("requests", Agg::P(0.95), Some("duration_ms"), "service:backend");
        let p = plan(&s, &Shape { groups: &[], bucket: Some((MIN, 0)), from: floor_to(now - HOUR, MIN, 0), to: ceil_to(now, MIN, 0), order: None }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:svc"), "{}", p.source);
        // distinct signed-in users: from the per-user rollup, as one distinct count over the range
        let s = series("events", Agg::Uniq, Some("user_id"), "user_id:*");
        let p = plan(&s, &Shape { groups: &[], bucket: None, from: floor_to(now - 30 * DAY, HOUR, 0), to: ceil_to(now + DAY, DAY, 0), order: None }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:user/1d"), "{}", p.source);
        assert!(p.sql.starts_with("SELECT count(DISTINCT f) FROM (") && p.sql.contains("r_events_user_1d") && !p.sql.contains("FROM events"), "{}", p.sql);
        let p = plan(&s, &Shape { groups: &[], bucket: Some((HOUR, 0)), from: floor_to(now - 7 * DAY, HOUR, 0), to: ceil_to(now, HOUR, 0), order: None }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:user/1h"), "{}", p.source);
        // … and a range off the bucket grid reads only its edge from the raw rows
        let p = plan(&s, &Shape { groups: &[], bucket: None, from: now - DAY - 7 * MIN, to: now - 3 * MIN, order: None }, None, &c).unwrap();
        assert!(p.source.ends_with("+raw") && p.sql.contains("r_events_user_1h"), "{} {}", p.source, p.sql);
        // sessions are stored as deltas (a retracted state leaves a row that counts nothing): raw rows there
        let s = series("sessions", Agg::Uniq, Some("entry_path"), "");
        let p = plan(&s, &Shape { groups: &[], bucket: None, from: now - DAY, to: now, order: None }, None, &c).unwrap();
        assert_eq!(p.source, "raw");
        // uniques over 30 days
        let s = series("events", Agg::Uniq, None, "name:pageview");
        let g = vec!["path".to_string()];
        let p = plan(&s, &Shape { groups: &g, bucket: None, from: now - 30 * DAY, to: now, order: Some((true, 10)) }, None, &c).unwrap();
        assert!(p.source.starts_with("rollup:path/uniq"), "{}", p.source);
    }

    /// Per-bucket unique visitors come from the first-seen counts only for whole buckets.
    /// Part of a day asked "per day" (the ragged edge of a multi-day range) must not be
    /// answered by summing the finer tables' first-seen-in-day counts over that part:
    /// it misses whoever was first seen earlier in the day. (Seen on the demo as a property
    /// question over three days coming out about 0.5% short once the day had taken a late event.)
    #[test]
    fn unique_visitors_of_part_of_a_bucket_are_not_summed_from_first_seen_counts() {
        let now = 1_766_500_000_000 + 7 * HOUR + 13 * MIN + 20_000;
        let c = ctx(now);
        let d0 = floor_to(now, DAY, 0);
        for (ds, f) in [("events", "name:report_viewed props.kind:funnel"), ("events", "name:pageview"), ("event_props", "name:report_viewed pkey:kind pval:funnel")] {
            let s = series(ds, Agg::Uniq, None, f);
            // whole days: the day table (and today's finer ones)
            for (from, to) in [(d0 - 3 * DAY, d0), (d0 - 2 * DAY, d0 + DAY)] {
                let p = plan(&s, &Shape { groups: &[], bucket: Some((DAY, 0)), from, to, order: None }, None, &c).unwrap();
                assert!(p.source.starts_with("rollup:"), "{ds} {f}: {}", p.source);
                assert!(p.sql.contains("u3 AS u"), "{}", p.sql);
            }
            // the tail of a closed day, the head of one, the head of today, a slice inside a day
            for (from, to) in [(d0 - 3 * DAY + 21 * HOUR, d0 - 2 * DAY), (d0 - 2 * DAY, d0 - 2 * DAY + 5 * HOUR), (d0, d0 + 7 * HOUR), (d0 - DAY + 2 * HOUR, d0 - DAY + 9 * HOUR), (d0 - 3 * DAY + 21 * HOUR, d0)] {
                let p = plan(&s, &Shape { groups: &[], bucket: Some((DAY, 0)), from, to, order: None }, None, &c).unwrap();
                assert_eq!(p.source, "raw", "{ds} {f} [{from}, {to})");
                assert!(!p.sql.contains("u3"), "{}", p.sql);
            }
            // the same per hour
            let p = plan(&s, &Shape { groups: &[], bucket: Some((HOUR, 0)), from: d0 - DAY + 15 * MIN, to: d0 - DAY + 3 * HOUR, order: None }, None, &c).unwrap();
            assert_eq!(p.source, "raw", "{ds} {f}");
            let p = plan(&s, &Shape { groups: &[], bucket: Some((HOUR, 0)), from: d0 - DAY, to: d0 - DAY + 3 * HOUR, order: None }, None, &c).unwrap();
            assert!(p.source.starts_with("rollup:"), "{ds} {f}: {}", p.source);
        }
    }
}
