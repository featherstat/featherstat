//! Rollup maintenance. Every flush aggregates the staged rows into small
//! "delta" tables at each rollup's finest level; a job that runs about once a
//! minute merges closed buckets down the chain 1m → 15m → 1h → 1d. Queries
//! read each level only below its watermark and the finer levels (and
//! finally the delta) above it, so results are complete at all times.
//!
//! Unique visitors are exact, not sketched: rows carry "first seen in this
//! bucket" counts for their own and every coarser level (set from in-memory
//! seen-sets at ingest), which add up within a bucket. Visitor ids rotate at
//! the home-timezone midnight, so day counts add up across days too.

use crate::schema::*;
use anyhow::Result;
use duckdb::Connection;

pub type Wm = [Ms; 4];

/// One additive chain of tables: the base aggregates of a rollup, or its histogram.
struct Chain {
    delta: String,
    tables: Vec<(usize, String)>,
    keys: Vec<String>,
    vals: Box<dyn Fn(usize) -> Vec<(String, &'static str)>>,
}

fn chains(ds: &'static Dataset) -> Vec<Chain> {
    let mut out = Vec::new();
    for r in &ds.rollups {
        out.push(Chain {
            delta: r.delta(ds),
            tables: r.levels.iter().map(|&l| (l, r.table(ds, l))).collect(),
            keys: r.dims.iter().map(|d| d.to_string()).collect(),
            vals: Box::new(move |l| r.value_cols(l)),
        });
        if r.hist.is_some() {
            let mut keys: Vec<String> = r.dims.iter().map(|d| d.to_string()).collect();
            keys.push("bin".into());
            out.push(Chain {
                delta: r.hist_delta(ds),
                tables: r.levels.iter().map(|&l| (l, r.hist_table(ds, l))).collect(),
                keys,
                vals: Box::new(|_| vec![("cnt".to_string(), "sum")]),
            });
        }
    }
    out
}

fn merge_select(bucket: &str, keys: &[String], vals: &[(String, &'static str)]) -> (String, String) {
    let mut sel = vec![format!("{bucket} AS bucket")];
    sel.extend(keys.iter().cloned());
    sel.extend(vals.iter().map(|(c, f)| format!("{f}({c}) AS {c}")));
    let group: Vec<String> = (1..=keys.len() + 1).map(|i| i.to_string()).collect();
    (sel.join(", "), group.join(", "))
}

/// Index of a uniq rollup's bit in the first-seen masks.
pub fn uniq_bit(ds: &Dataset, r: &RollupDef) -> usize {
    ds.rollups.iter().filter(|x| x.uniq).position(|x| x.id == r.id).unwrap()
}

/// Statements that aggregate `source` (a table or subquery with the raw
/// columns, plus m0..m3 / _new when `staged`) into the delta tables.
pub fn flush_sql(ds: &'static Dataset, source: &str, off: Ms, staged: bool) -> Vec<String> {
    let mut out = Vec::new();
    for r in &ds.rollups {
        let f = r.finest();
        let bucket = bucket_expr("ts", LEVELS[f], off);
        let mut sel = vec![format!("{bucket} AS bucket")];
        sel.extend(r.dims.iter().map(|d| d.to_string()));
        let delta_rows = ds.delta_rows && staged;
        sel.push(if delta_rows { "sum(_new) AS cnt".into() } else { "count(*) AS cnt".into() });
        if r.uniq {
            let bit = uniq_bit(ds, r);
            for l in f..LEVELS.len() {
                sel.push(if staged { format!("sum((m{l} >> {bit}) & 1) AS u{l}") } else { format!("0 AS u{l}") });
            }
        }
        for m in r.measures {
            sel.push(format!("sum({m})"));
            sel.push(if delta_rows { "sum(_new)".into() } else { format!("count({m})") });
            if ds.delta_rows {
                sel.push("NULL".into());
                sel.push("NULL".into());
            } else {
                sel.push(format!("min({m})"));
                sel.push(format!("max({m})"));
            }
        }
        let group: Vec<String> = (1..=r.dims.len() + 1).map(|i| i.to_string()).collect();
        out.push(format!("INSERT INTO {} SELECT {} FROM {source} GROUP BY {}", r.delta(ds), sel.join(", "), group.join(", ")));
        if let Some(h) = r.hist {
            let mut sel = vec![format!("{bucket} AS bucket")];
            sel.extend(r.dims.iter().map(|d| d.to_string()));
            sel.push(format!("{} AS bin", bin_expr(h)));
            sel.push("count(*) AS cnt".into());
            let group: Vec<String> = (1..=r.dims.len() + 2).map(|i| i.to_string()).collect();
            out.push(format!("INSERT INTO {} SELECT {} FROM {source} WHERE {h} IS NOT NULL GROUP BY {}", r.hist_delta(ds), sel.join(", "), group.join(", ")));
        }
    }
    out
}

/// First/last-seen-in-day counts per 15 minutes for days in [from, to).
fn fl_sql(ds: &'static Dataset, r: &RollupDef, from: Ms, to: Ms, off: Ms) -> String {
    let dims = r.dims.join(", ");
    let uf = ds.uniq_field.unwrap();
    let day = bucket_expr("ts", DAY, off);
    let g: Vec<String> = (1..=r.dims.len() + 1).map(|i| i.to_string()).collect();
    format!(
        "INSERT INTO {t} WITH x AS (SELECT {day} AS d, {dims}, {uf} AS v, min(ts) AS mn, max(ts) AS mx FROM {raw} GROUP BY ALL) \
         SELECT b, {dims}, sum(f), sum(l) FROM (SELECT {bmn} AS b, {dims}, 1 AS f, 0 AS l FROM x UNION ALL SELECT {bmx} AS b, {dims}, 0 AS f, 1 AS l FROM x) GROUP BY {g} ORDER BY {g}",
        t = r.fl_table(ds),
        raw = raw_range(ds, from, to),
        bmn = bucket_expr("mn", FL_STEP, off),
        bmx = bucket_expr("mx", FL_STEP, off),
        g = g.join(", "),
    )
}

pub fn target_wm(now: Ms, off: Ms) -> Wm {
    let t = now - 10_000;
    [floor_to(t, LEVELS[0], off), floor_to(t, LEVELS[1], off), floor_to(t, LEVELS[2], off), floor_to(t, LEVELS[3], off)]
}

/// Advance the watermarks from `old` to `new`: fold late rows in, compact the
/// deltas, and materialise the coarser levels. Runs inside an open
/// transaction; the caller commits.
pub fn advance(conn: &Connection, old: &Wm, new: &Wm, off: Ms, late: &dyn Fn(&str) -> bool) -> Result<()> {
    for ds in DATASETS.iter() {
        for c in chains(ds) {
            let f = c.tables[0].0;
            if late(ds.name) {
                for (k, table) in &c.tables {
                    let b = bucket_expr("bucket", LEVELS[*k], off);
                    let (sel, group) = merge_select(&b, &c.keys, &(c.vals)(*k));
                    conn.execute_batch(&format!(
                        "INSERT INTO {table} SELECT {sel} FROM {} WHERE bucket < {} AND {b} < {} GROUP BY {group}",
                        c.delta, old[f], old[*k]
                    ))?;
                }
            }
            if new[f] > old[f] || late(ds.name) {
                let (sel, group) = merge_select("bucket", &c.keys, &(c.vals)(f));
                conn.execute_batch(&format!(
                    "INSERT INTO {} SELECT {sel} FROM {} WHERE bucket >= {} AND bucket < {} GROUP BY {group}; DELETE FROM {} WHERE bucket < {};",
                    c.tables[0].1, c.delta, old[f], new[f], c.delta, new[f]
                ))?;
            }
            for w in c.tables.windows(2) {
                let (k, table) = &w[1];
                if new[*k] > old[*k] {
                    let b = bucket_expr("bucket", LEVELS[*k], off);
                    let (sel, group) = merge_select(&b, &c.keys, &(c.vals)(*k));
                    conn.execute_batch(&format!(
                        "INSERT INTO {table} SELECT {sel} FROM {} WHERE bucket >= {} AND bucket < {} GROUP BY {group}",
                        w[0].1, old[*k], new[*k]
                    ))?;
                }
            }
        }
        if new[L_DAY] > old[L_DAY] {
            for r in ds.rollups.iter().filter(|r| r.uniq) {
                conn.execute_batch(&fl_sql(ds, r, old[L_DAY], new[L_DAY], off))?;
            }
            // the day is over: store it clustered (not after a long outage — that would be one huge rewrite)
            if !ds.cluster.is_empty() && ds.view_sql.is_none() && new[L_DAY] - old[L_DAY] <= 3 * DAY {
                let range = format!("ts >= {} AND ts < {}", old[L_DAY], new[L_DAY]);
                conn.execute_batch(&format!(
                    "CREATE OR REPLACE TEMP TABLE _cluster AS SELECT * FROM {t} WHERE {range} ORDER BY {keys}, ts; DELETE FROM {t} WHERE {range}; INSERT INTO {t} SELECT * FROM _cluster; DROP TABLE _cluster;",
                    t = ds.name,
                    keys = ds.cluster.join(", ")
                ))?;
            }
        }
    }
    conn.execute_batch(&format!(
        "DELETE FROM meta_kv WHERE k = 'wm'; INSERT INTO meta_kv VALUES ('wm', '{}');",
        serde_json::to_string(&new.to_vec()).unwrap()
    ))?;
    Ok(())
}

/// Throw every rollup away and rebuild history (everything before `upto`,
/// which must be a home-aligned day start) straight from the raw tables.
/// The caller then replays the rows at or after `upto` through the normal
/// ingest path so the in-progress buckets get their first-seen flags.
///
/// One day of one dataset at a time, each in its own transaction: memory stays
/// that of one day however much history there is (in a single transaction a
/// database of 64 million events ran out of a 3 GB memory limit half-way, see
/// docs/CAPACITY.md). The rollups are therefore incomplete while this runs —
/// the caller keeps `App::rebuilding` set, and a rebuild that does not finish
/// is started again on the next start (`rebuild_pending`).
pub fn rebuild_history(conn: &Connection, upto: Ms, off: Ms, progress: &dyn Fn(&str)) -> Result<()> {
    let tx = |sql: &dyn Fn() -> Result<()>| -> Result<()> {
        conn.execute_batch("BEGIN TRANSACTION;")?;
        match sql() {
            Ok(()) => Ok(conn.execute_batch("COMMIT;")?),
            Err(e) => {
                conn.execute_batch("ROLLBACK;").ok();
                Err(e)
            }
        }
    };
    for ds in DATASETS.iter() {
        // Raw rows may have been expired while their rollups live on: rebuild only from the
        // first day the raw table still has (expiry removes whole days).
        let source = if ds.view_sql.is_some() { "events" } else { ds.name };
        let first = crate::db::run(conn, &format!("SELECT min(ts) FROM {source}"))?.rows.first().and_then(|r| r[0].as_i64());
        let Some(first) = first else { continue };
        let lo = floor_to(first, DAY, off);
        tx(&|| {
            for c in chains(ds) {
                conn.execute_batch(&format!("DELETE FROM {};", c.delta))?;
                for (_, t) in &c.tables {
                    conn.execute_batch(&format!("DELETE FROM {t} WHERE bucket >= {lo};"))?;
                }
            }
            for r in ds.rollups.iter().filter(|r| r.uniq) {
                conn.execute_batch(&format!("DELETE FROM {} WHERE bucket >= {lo};", r.fl_table(ds)))?;
            }
            Ok(())
        })?;
        let days = ((upto - lo) / DAY).max(0);
        let mut day = lo;
        while day < upto {
            progress(&format!("{}: day {} of {days}", ds.name, (day - lo) / DAY + 1));
            tx(&|| rebuild_range(conn, ds, day, (day + DAY).min(upto), off))?;
            day += DAY;
        }
    }
    let wm: Wm = [upto; 4];
    conn.execute_batch(&format!(
        "BEGIN TRANSACTION; DELETE FROM meta_kv WHERE k = 'wm'; INSERT INTO meta_kv VALUES ('wm', '{}'); COMMIT;",
        serde_json::to_string(&wm.to_vec()).unwrap()
    ))?;
    Ok(())
}

/// Rebuild the rollups of one dataset for the closed days in [lo, hi) (home-aligned day
/// starts, below every watermark) straight from the raw rows — what `rebuild_history`
/// does for all of history, for a few days. Used after raw rows of those days were
/// deleted on purpose (an erasure): the aggregates must not keep counting them. The
/// caller has folded late rows in first (nothing for these days waits in a delta table)
/// and runs this inside its transaction.
pub fn rebuild_range(conn: &Connection, ds: &'static Dataset, lo: Ms, hi: Ms, off: Ms) -> Result<()> {
    for c in chains(ds) {
        for (_, t) in &c.tables {
            conn.execute_batch(&format!("DELETE FROM {t} WHERE bucket >= {lo} AND bucket < {hi};"))?;
        }
    }
    for r in &ds.rollups {
        for &l in r.levels {
            let bucket = bucket_expr("ts", LEVELS[l], off);
            let mut sel = vec![format!("{bucket} AS bucket")];
            sel.extend(r.dims.iter().map(|d| d.to_string()));
            sel.push("count(*)".into());
            if r.uniq {
                sel.push(format!("count(DISTINCT {})", ds.uniq_field.unwrap()));
                for _ in l + 1..LEVELS.len() {
                    sel.push("0".into());
                }
            }
            for m in r.measures {
                sel.push(format!("sum({m})"));
                sel.push(if ds.delta_rows { "count(*)".into() } else { format!("count({m})") });
                if ds.delta_rows {
                    sel.push("NULL".into());
                    sel.push("NULL".into());
                } else {
                    sel.push(format!("min({m})"));
                    sel.push(format!("max({m})"));
                }
            }
            let group: Vec<String> = (1..=r.dims.len() + 1).map(|i| i.to_string()).collect();
            conn.execute_batch(&format!("INSERT INTO {} SELECT {} FROM {} GROUP BY {} ORDER BY {}", r.table(ds, l), sel.join(", "), raw_range(ds, lo, hi), group.join(", "), group.join(", ")))?;
            if let Some(h) = r.hist {
                let mut sel = vec![format!("{bucket} AS bucket")];
                sel.extend(r.dims.iter().map(|d| d.to_string()));
                sel.push(format!("{} AS bin", bin_expr(h)));
                sel.push("count(*)".into());
                let group: Vec<String> = (1..=r.dims.len() + 2).map(|i| i.to_string()).collect();
                conn.execute_batch(&format!(
                    "INSERT INTO {} SELECT {} FROM {} WHERE {h} IS NOT NULL GROUP BY {} ORDER BY {}",
                    r.hist_table(ds, l),
                    sel.join(", "),
                    raw_range(ds, lo, hi),
                    group.join(", "),
                    group.join(", ")
                ))?;
            }
        }
        if r.uniq {
            conn.execute_batch(&format!("DELETE FROM {} WHERE bucket >= {lo} AND bucket < {hi};", r.fl_table(ds)))?;
            conn.execute_batch(&fl_sql(ds, r, lo, hi, off))?;
        }
    }
    Ok(())
}

/// Empty the in-progress part of one dataset's rollups: everything at or after `from`
/// (the day watermark) in the level tables, and the delta tables. The caller then puts
/// the rows of that stretch through the normal flush path again and lets the rollup
/// job fold them in as late rows.
pub fn clear_from(conn: &Connection, ds: &'static Dataset, from: Ms) -> Result<()> {
    for c in chains(ds) {
        conn.execute_batch(&format!("DELETE FROM {};", c.delta))?;
        for (_, t) in &c.tables {
            conn.execute_batch(&format!("DELETE FROM {t} WHERE bucket >= {from};"))?;
        }
    }
    Ok(())
}
