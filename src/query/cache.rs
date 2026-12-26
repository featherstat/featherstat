//! Three caches in front of DuckDB.
//!
//! The bucket cache keeps time-series results per (series, group, interval)
//! by bucket. Buckets that ended more than `FINAL_AFTER` ago never change, so
//! a live dashboard refreshing every few seconds only ever asks the database
//! for the last bucket or two. Data arriving later than that un-finalises the
//! buckets from its timestamp on, so only those are asked for again.
//!
//! The partial cache does the same for questions without time buckets that
//! had to scan raw rows: it keeps per-hour (or, for unique visitors, per-day)
//! partial aggregates for every group, so asking again — or asking for a
//! different range — only scans the hours not seen before.
//!
//! The result cache holds whole answers for a short time.

use crate::db::Table;
use crate::schema::Ms;
use ahash::{AHashMap, AHashSet};
use parking_lot::Mutex;
use std::sync::Arc;

pub const FINAL_AFTER: Ms = 60_000;
const MAX_SERIES: usize = 20_000;
const MAX_RESULTS: usize = 4_000;
const MAX_PARTIAL_ROWS: usize = 3_000_000;
/// A partial fetch with more rows than this is not worth keeping.
pub const PARTIAL_TOO_WIDE: usize = 400_000;

/// Cached buckets covering [from, to); those before `final_upto` are final.
struct Entry<T> {
    epoch: u64,
    from: Ms,
    to: Ms,
    final_upto: Ms,
    /// bucket size and alignment, to find the bucket a late row falls in
    step: Ms,
    off: Ms,
    data: AHashMap<Ms, T>,
    used: u64,
}

fn need_in<T>(map: &AHashMap<String, Entry<T>>, key: &str, epoch: u64, from: Ms, to: Ms) -> Option<(Ms, Ms)> {
    match map.get(key) {
        Some(e) if e.epoch == epoch => {
            let valid_to = e.to.min(e.final_upto);
            if from < e.from || from > valid_to {
                Some((from, to))
            } else if valid_to < to {
                Some((valid_to, to))
            } else {
                None
            }
        }
        _ => Some((from, to)),
    }
}

#[allow(clippy::too_many_arguments)]
fn put_in<T>(map: &mut AHashMap<String, Entry<T>>, tick: u64, key: &str, epoch: u64, from: Ms, to: Ms, final_upto: Ms, keep_from: Ms, step: (Ms, Ms), rows: impl Iterator<Item = (Ms, T)>) {
    let e = map.entry(key.to_string()).or_insert_with(|| Entry { epoch, from, to: from, final_upto: from, step: step.0, off: step.1, data: AHashMap::new(), used: tick });
    let contiguous = e.epoch == epoch && from <= e.to.min(e.final_upto) && from >= e.from;
    if contiguous {
        e.data.retain(|b, _| *b < from && *b >= keep_from);
        e.from = e.from.max(keep_from.min(from));
    } else {
        e.data.clear();
        e.from = from;
        e.epoch = epoch;
    }
    e.data.extend(rows);
    e.to = to;
    e.final_upto = final_upto;
    e.used = tick;
}

/// One group's partial aggregate in one bucket: (group values, v, n).
pub type PartRow = (Vec<String>, f64, f64);

struct Partials {
    map: AHashMap<String, Entry<Vec<PartRow>>>,
    tick: u64,
    too_wide: AHashSet<String>,
}

/// A statement that is running right now, for the others that want the same one: a
/// dashboard's widgets arrive together and several of them ask the same thing (the
/// "Pageviews" number and the pageviews line of a chart's total), so only the first
/// runs it and the rest take its result.
pub struct Flight {
    /// None = still running; Some(None) = it failed (run it yourself)
    slot: Mutex<Option<Option<Arc<Table>>>>,
    cv: parking_lot::Condvar,
}

impl Flight {
    pub fn wait(&self, max: std::time::Duration) -> Option<Arc<Table>> {
        let mut g = self.slot.lock();
        let until = std::time::Instant::now() + max;
        while g.is_none() {
            if self.cv.wait_until(&mut g, until).timed_out() {
                break;
            }
        }
        g.clone().flatten()
    }
}

pub struct Cache {
    series: Mutex<(AHashMap<String, Entry<(f64, f64)>>, u64)>,
    partials: Mutex<Partials>,
    results: Mutex<(AHashMap<String, (Ms, Arc<Table>, String)>, u64)>,
    flights: Mutex<AHashMap<String, Arc<Flight>>>,
}

impl Cache {
    pub fn new() -> Cache {
        Cache {
            series: Mutex::new((AHashMap::new(), 0)),
            partials: Mutex::new(Partials { map: AHashMap::new(), tick: 0, too_wide: AHashSet::new() }),
            results: Mutex::new((AHashMap::new(), 0)),
            flights: Mutex::new(AHashMap::new()),
        }
    }

    /// Announce that the statement behind `key` is about to run. True = the caller runs
    /// it and must `land` it (whatever happens); false = someone else already is: `wait`.
    pub fn takeoff(&self, key: &str) -> (Arc<Flight>, bool) {
        let mut g = self.flights.lock();
        if let Some(f) = g.get(key) {
            return (f.clone(), false);
        }
        let f = Arc::new(Flight { slot: Mutex::new(None), cv: parking_lot::Condvar::new() });
        g.insert(key.to_string(), f.clone());
        (f, true)
    }

    pub fn land(&self, key: &str, flight: &Flight, result: Option<Arc<Table>>) {
        self.flights.lock().remove(key);
        *flight.slot.lock() = Some(result);
        flight.cv.notify_all();
    }

    /// What must still be fetched to answer [from, to) for this key: None if
    /// the cache has it all, otherwise the span to query.
    pub fn need(&self, key: &str, epoch: u64, from: Ms, to: Ms) -> Option<(Ms, Ms)> {
        need_in(&self.series.lock().0, key, epoch, from, to)
    }

    /// Store freshly fetched buckets for [from, to). `keep_from` is the start
    /// of the window being served; older buckets are dropped.
    #[allow(clippy::too_many_arguments)]
    pub fn put(&self, key: &str, epoch: u64, from: Ms, to: Ms, final_upto: Ms, keep_from: Ms, step: (Ms, Ms), rows: impl Iterator<Item = (Ms, (f64, f64))>) {
        let mut g = self.series.lock();
        g.1 += 1;
        let tick = g.1;
        if g.0.len() >= MAX_SERIES {
            let cut = tick.saturating_sub(MAX_SERIES as u64 / 2);
            g.0.retain(|_, e| e.used >= cut);
        }
        put_in(&mut g.0, tick, key, epoch, from, to, final_upto, keep_from, step, rows);
    }

    /// The buckets of [from, to), or None if the entry no longer covers that range
    /// (another request for a different window replaced it in the meantime).
    pub fn read(&self, key: &str, epoch: u64, from: Ms, to: Ms, interval: Ms) -> Option<Vec<Option<(f64, f64)>>> {
        let mut g = self.series.lock();
        g.1 += 1;
        let tick = g.1;
        let n = ((to - from) / interval).max(0) as usize;
        let e = g.0.get_mut(key)?;
        if e.epoch != epoch || e.from > from || e.to < to {
            return None;
        }
        e.used = tick;
        Some((0..n).map(|i| e.data.get(&(from + i as Ms * interval)).copied()).collect())
    }

    pub fn part_need(&self, key: &str, epoch: u64, from: Ms, to: Ms) -> Option<(Ms, Ms)> {
        need_in(&self.partials.lock().map, key, epoch, from, to)
    }
    pub fn part_too_wide(&self, key: &str) -> bool {
        self.partials.lock().too_wide.contains(key)
    }
    pub fn part_mark_too_wide(&self, key: &str) {
        let mut g = self.partials.lock();
        if g.too_wide.len() > 5_000 {
            g.too_wide.clear();
        }
        g.too_wide.insert(key.to_string());
    }
    #[allow(clippy::too_many_arguments)]
    pub fn part_put(&self, key: &str, epoch: u64, from: Ms, to: Ms, final_upto: Ms, keep_from: Ms, step: (Ms, Ms), rows: AHashMap<Ms, Vec<PartRow>>) {
        let mut g = self.partials.lock();
        g.tick += 1;
        let tick = g.tick;
        let total: usize = g.map.values().map(|e| e.data.values().map(|v| v.len()).sum::<usize>()).sum();
        if total > MAX_PARTIAL_ROWS {
            // forget the least recently used half
            let mut used: Vec<u64> = g.map.values().map(|e| e.used).collect();
            used.sort();
            let cut = used[used.len() / 2];
            g.map.retain(|_, e| e.used > cut);
        }
        put_in(&mut g.map, tick, key, epoch, from, to, final_upto, keep_from, step, rows.into_iter());
    }
    /// Visit every cached row of the buckets in [from, to). False (and nothing visited)
    /// if the entry no longer covers that range.
    pub fn part_each(&self, key: &str, epoch: u64, from: Ms, to: Ms, step: Ms, f: &mut dyn FnMut(&PartRow)) -> bool {
        let mut g = self.partials.lock();
        g.tick += 1;
        let tick = g.tick;
        let Some(e) = g.map.get_mut(key) else { return false };
        if e.epoch != epoch || e.from > from || e.to < to {
            return false;
        }
        e.used = tick;
        let mut b = from;
        while b < to {
            if let Some(rows) = e.data.get(&b) {
                rows.iter().for_each(&mut *f);
            }
            b += step;
        }
        true
    }

    /// Rows for `dataset` arrived with timestamps as old as `ts`: the cached buckets from
    /// there on are no longer final. (Keys start with the dataset name.)
    pub fn invalidate_from(&self, dataset: &str, ts: Ms) {
        let prefix = format!("{dataset}|");
        fn cut<T>(map: &mut AHashMap<String, Entry<T>>, prefix: &str, ts: Ms) {
            for (_, e) in map.iter_mut().filter(|(k, _)| k.starts_with(prefix)) {
                e.final_upto = e.final_upto.min(crate::schema::floor_to(ts, e.step, e.off));
            }
        }
        cut(&mut self.series.lock().0, &prefix, ts);
        cut(&mut self.partials.lock().map, &prefix, ts);
    }

    pub fn result(&self, key: &str, now: Ms) -> Option<(Arc<Table>, String)> {
        let g = self.results.lock();
        g.0.get(key).filter(|(exp, _, _)| *exp > now).map(|(_, t, s)| (t.clone(), s.clone()))
    }

    pub fn put_result(&self, key: String, expires: Ms, table: Arc<Table>, source: String, now: Ms) {
        let mut g = self.results.lock();
        if g.0.len() >= MAX_RESULTS {
            g.0.retain(|_, (exp, _, _)| *exp > now);
            if g.0.len() >= MAX_RESULTS {
                g.0.clear();
            }
        }
        g.0.insert(key, (expires, table, source));
    }

    pub fn stats(&self) -> (usize, usize) {
        (self.series.lock().0.len() + self.partials.lock().map.len(), self.results.lock().0.len())
    }
}
