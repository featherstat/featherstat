//! The write path. HTTP handlers turn payloads into rows and hand them to
//! `App::ingest`; one writer thread drains the buffers twice a second into
//! DuckDB (raw rows + rollup deltas in one transaction) and advances the
//! rollup watermarks.

use crate::app::App;
use crate::enrich;
use crate::journal::{Extra, Ticket};
use crate::protect::Reason;
use crate::rollup;
use crate::schema::*;
use ahash::{AHashMap, AHashSet};
use anyhow::{anyhow, Result};
use duckdb::types::Value as DV;
use duckdb::Connection;
use serde_json::Value as J;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

pub const EVENTS: usize = 0;
pub const SESSIONS: usize = 1;
pub const REQUESTS: usize = 2;
pub const LOGS: usize = 3;
pub const METRICS: usize = 4;
pub const CHECKS: usize = 5;
pub const EVENT_PROPS: usize = 6;
pub const SPANS: usize = 7;
pub const NDS: usize = 8;

/// Property values longer than this are text, not dimensions: they are not rolled up.
const MAX_PROP_VALUE: usize = 200;

/// The most a browser beacon may backdate itself (`a`, its age when it finally got through).
pub const MAX_BEACON_AGE: Ms = HOUR;

/// A journal larger than this asks for a checkpoint ahead of the five-minute schedule, so it can be cut.
const JOURNAL_CHECKPOINT_BYTES: u64 = 64 << 20;

/// Column positions in an events row (order of `schema::DATASETS[0].fields`).
pub mod ev {
    pub const SITE: usize = 0;
    pub const NAME: usize = 1;
    pub const VISITOR: usize = 2;
    pub const SESSION: usize = 3;
    pub const USER: usize = 4;
    pub const PLATFORM: usize = 5;
    pub const HOSTNAME: usize = 6;
    pub const PATH: usize = 7;
    pub const REFERRER: usize = 8;
    pub const SOURCE: usize = 9;
    pub const CHANNEL: usize = 10;
    pub const UTM_SOURCE: usize = 11;
    pub const UTM_MEDIUM: usize = 12;
    pub const UTM_CAMPAIGN: usize = 13;
    pub const COUNTRY: usize = 14;
    pub const REGION: usize = 15;
    pub const CITY: usize = 16;
    pub const DEVICE: usize = 17;
    pub const BROWSER: usize = 18;
    pub const OS: usize = 19;
    pub const LANG: usize = 20;
    pub const LAT: usize = 21;
    pub const LNG: usize = 22;
    pub const VALUE: usize = 23;
    pub const DURATION: usize = 24;
    pub const SCROLL: usize = 25;
    pub const PROPS: usize = 26;
    /// the source (part of the project) that sent the event
    pub const ORIGIN: usize = 27;
    pub const N: usize = 28;
}

#[derive(Clone, Debug)]
pub enum Val {
    S(String),
    N(Option<f64>),
    I(i64),
    J(Option<String>),
}

#[derive(Clone, Debug)]
pub struct Row {
    pub ts: Ms,
    pub v: Vec<Val>,
}

impl Row {
    pub fn s(&self, i: usize) -> &str {
        match &self.v[i] {
            Val::S(s) => s,
            _ => "",
        }
    }
    pub fn i(&self, i: usize) -> i64 {
        match &self.v[i] {
            Val::I(x) => *x,
            _ => 0,
        }
    }
    pub fn n(&self, i: usize) -> Option<f64> {
        match &self.v[i] {
            Val::N(x) => *x,
            _ => None,
        }
    }
    pub fn set_s(&mut self, i: usize, s: &str) {
        self.v[i] = Val::S(s.to_string());
    }
    fn values(&self) -> Vec<DV> {
        let mut out = Vec::with_capacity(self.v.len() + 5);
        out.push(DV::BigInt(self.ts));
        for v in &self.v {
            out.push(match v {
                Val::S(s) => DV::Text(s.clone()),
                Val::N(Some(f)) => DV::Double(*f),
                Val::N(None) | Val::J(None) => DV::Null,
                Val::I(i) => DV::BigInt(*i),
                Val::J(Some(s)) => DV::Text(s.clone()),
            });
        }
        out
    }
    /// The row as a JSON object keyed by field name (ids as strings).
    pub fn json(&self, ds: &Dataset) -> serde_json::Map<String, J> {
        let mut m = serde_json::Map::with_capacity(self.v.len() + 1);
        m.insert("ts".into(), J::from(self.ts));
        for (f, v) in ds.fields.iter().zip(&self.v) {
            m.insert(
                f.name.to_string(),
                match v {
                    Val::S(s) => J::String(s.clone()),
                    Val::N(n) => crate::db::opt_num(*n),
                    Val::I(i) => {
                        if f.ty == FType::Id && f.name != "end_ts" {
                            J::String(i.to_string())
                        } else {
                            J::from(*i)
                        }
                    }
                    Val::J(Some(s)) => serde_json::from_str(s).unwrap_or(J::Null),
                    Val::J(None) => J::Object(Default::default()),
                },
            );
        }
        m
    }
}

pub(crate) fn empty_row(ds_idx: usize, ts: Ms) -> Row {
    let v = DATASETS[ds_idx]
        .fields
        .iter()
        .map(|f| match f.ty {
            FType::Str | FType::Text => Val::S(String::new()),
            FType::Num => Val::N(None),
            FType::Id => Val::I(0),
            FType::Json => Val::J(None),
        })
        .collect();
    Row { ts, v }
}

// ------------------------------------------------------------ first-seen flags

struct Gen {
    bucket: Ms,
    set: AHashSet<u64>,
    touch: u64,
    /// wall-clock time of the flush that last used it
    wall: Ms,
}

/// Remembers which (rollup group, visitor) pairs were already seen in the
/// current bucket of each level, so each staged event can carry "first in
/// this minute / quarter / hour / day" bits per rollup.
pub struct Flagger {
    off: Ms,
    visitor: usize,
    rollups: Vec<(usize, Vec<usize>, usize)>,
    sets: [Vec<Gen>; 4],
    tick: u64,
    wall: Ms,
    buf: Vec<u8>,
}

/// Buckets remembered per level (an hour of minutes: a tracker retries a beacon for that
/// long). A set that is not there when a row needs it is filled from the stored rows of
/// its bucket first (`Writer::prime`), so letting one go costs time, never exactness.
/// The same at every level on purpose: every row uses one
/// bucket of each level, so with equal caps (and `sweep` treating a finer bucket no
/// better than the coarser one around it) a key that is still in a finer set is always
/// still in the coarser ones — which is what lets `masks` stop at the first level that
/// has seen the key.
const GEN_CAP: [usize; 4] = [64, 64, 64, 64];
/// How long after its end a bucket's set is kept for late rows (a tracker retries a beacon
/// for an hour). A day's set is the bulk of the writer's memory: yesterday's goes two
/// hours into today — events that still arrive for it are counted by `Writer::repair`.
const GEN_GRACE: [Ms; 4] = [2 * HOUR, 2 * HOUR, 2 * HOUR, 2 * HOUR];
/// … unless rows for it arrived this recently (a backfill in progress keeps its sets).
const GEN_IDLE: Ms = 10 * MIN;

impl Flagger {
    /// For dataset `ds_idx`, whose visitor id sits at column `visitor`.
    pub fn new(off: Ms, ds_idx: usize, visitor: usize) -> Flagger {
        let ds = &DATASETS[ds_idx];
        let rollups = ds
            .rollups
            .iter()
            .filter(|r| r.uniq)
            .map(|r| (rollup::uniq_bit(ds, r), r.dims.iter().map(|d| ds.fields.iter().position(|f| f.name == *d).unwrap()).collect(), r.finest()))
            .collect();
        Flagger { off, visitor, rollups, sets: Default::default(), tick: 0, wall: 0, buf: Vec::with_capacity(256) }
    }

    /// Entries held in the first-seen sets (memory: about 8 bytes each, plus table slack).
    pub fn entries(&self) -> usize {
        self.sets.iter().flat_map(|g| g.iter()).map(|g| g.set.len()).sum()
    }

    /// Once per flush: note the time, and let go of the sets of buckets that ended long
    /// ago and that nothing has arrived for lately. A row for such a bucket that shows up
    /// later starts an empty set (its visitor counts as new in that bucket again).
    pub fn sweep(&mut self, now: Ms) {
        self.wall = now;
        for l in 0..4 {
            self.sets[l].retain(|g| g.bucket + LEVELS[l] + GEN_GRACE[l] >= now || g.wall + GEN_IDLE >= now);
        }
    }

    /// Like `sweep` for a start-up replay: sets of buckets that ended long ago go at once.
    pub fn trim(&mut self, now: Ms) {
        for l in 0..4 {
            self.sets[l].retain(|g| g.bucket + LEVELS[l] + GEN_GRACE[l] >= now);
        }
    }

    /// The level-`l` buckets of `ts` (finest first) that no set is held for.
    pub fn missing(&self, ts: Ms) -> [Option<Ms>; 4] {
        let mut out = [None; 4];
        for l in 0..4 {
            let bucket = floor_to(ts, LEVELS[l], self.off);
            if !self.sets[l].iter().any(|g| g.bucket == bucket) {
                out[l] = Some(bucket);
            }
        }
        out
    }

    fn slot(&mut self, l: usize, bucket: Ms) -> usize {
        let gens = &mut self.sets[l];
        let i = match gens.iter().position(|g| g.bucket == bucket) {
            Some(i) => i,
            None => {
                if gens.len() >= GEN_CAP[l] {
                    let oldest = gens.iter().enumerate().min_by_key(|(_, g)| g.touch).map(|(i, _)| i).unwrap();
                    gens.swap_remove(oldest);
                }
                gens.push(Gen { bucket, set: AHashSet::new(), touch: 0, wall: 0 });
                gens.len() - 1
            }
        };
        gens[i].touch = self.tick;
        gens[i].wall = self.wall;
        i
    }

    /// Start the set of one level-`l` bucket from the rows of that bucket that are already
    /// stored, so that the rows still to come are judged against them.
    pub fn prime(&mut self, l: usize, bucket: Ms, rows: &[Row]) {
        self.tick += 1;
        let i = self.slot(l, bucket);
        for row in rows {
            let visitor = row.i(self.visitor);
            for (bit, dims, finest) in &self.rollups {
                if *finest > l {
                    continue;
                }
                self.buf.clear();
                self.buf.push(*bit as u8);
                self.buf.extend_from_slice(&visitor.to_le_bytes());
                for d in dims {
                    self.buf.extend_from_slice(row.s(*d).as_bytes());
                    self.buf.push(0);
                }
                self.sets[l][i].set.insert(xxhash_rust::xxh3::xxh3_64(&self.buf));
            }
        }
    }

    pub fn masks(&mut self, row: &Row) -> [i64; 4] {
        let mut m = [0i64; 4];
        self.tick += 1;
        let visitor = row.i(self.visitor);
        // locate the generation of each level once per row
        let mut gi = [0usize; 4];
        for l in 0..4 {
            gi[l] = self.slot(l, floor_to(row.ts, LEVELS[l], self.off));
        }
        for (bit, dims, finest) in &self.rollups {
            self.buf.clear();
            self.buf.push(*bit as u8);
            self.buf.extend_from_slice(&visitor.to_le_bytes());
            for d in dims {
                self.buf.extend_from_slice(row.s(*d).as_bytes());
                self.buf.push(0);
            }
            let h = xxhash_rust::xxh3::xxh3_64(&self.buf);
            // buckets nest: seen in this minute means seen in this quarter, hour and day
            for l in *finest..4 {
                if !self.sets[l][gi[l]].set.insert(h) {
                    break;
                }
                m[l] |= 1 << bit;
            }
        }
        m
    }
}

// -------------------------------------------------------------------- sessions

pub const SESSION_GAP: Ms = 30 * MIN;

struct Sess {
    id: i64,
    start: Ms,
    last: Ms,
    touched_wall: Ms,
    /// site, visitor … platform, in sessions-row order (strings only)
    site: String,
    visitor: i64,
    user_id: String,
    entry: String,
    exit: String,
    source: String,
    channel: String,
    referrer: String,
    utm_source: String,
    utm_medium: String,
    utm_campaign: String,
    country: String,
    region: String,
    city: String,
    device: String,
    browser: String,
    os: String,
    platform: String,
    origin: String,
    pageviews: u32,
    events: u32,
    interactions: u32,
    synced: Option<Row>,
    dirty: bool,
}

impl Sess {
    fn row(&self) -> Row {
        let bounce = (self.pageviews <= 1 && self.interactions == 0) as i64 as f64;
        Row {
            ts: self.start,
            v: vec![
                Val::I(self.id),
                Val::I(self.last),
                Val::S(self.site.clone()),
                Val::I(self.visitor),
                Val::S(self.user_id.clone()),
                Val::S(self.entry.clone()),
                Val::S(self.exit.clone()),
                Val::S(self.source.clone()),
                Val::S(self.channel.clone()),
                Val::S(self.referrer.clone()),
                Val::S(self.utm_source.clone()),
                Val::S(self.utm_medium.clone()),
                Val::S(self.utm_campaign.clone()),
                Val::S(self.country.clone()),
                Val::S(self.region.clone()),
                Val::S(self.city.clone()),
                Val::S(self.device.clone()),
                Val::S(self.browser.clone()),
                Val::S(self.os.clone()),
                Val::S(self.platform.clone()),
                Val::N(Some((self.last - self.start) as f64)),
                Val::N(Some(self.pageviews as f64)),
                Val::N(Some(self.events as f64)),
                Val::N(Some(bounce)),
                Val::S(self.origin.clone()),
            ],
        }
    }
}

impl Sess {
    /// A session as the sessions table holds it (the inverse of `row`).
    fn from_row(r: Row) -> Sess {
        let (pageviews, events) = (r.n(21).unwrap_or(0.0) as u32, r.n(22).unwrap_or(0.0) as u32);
        Sess {
            id: r.i(0),
            start: r.ts,
            last: r.i(1),
            touched_wall: r.i(1),
            site: r.s(2).into(),
            visitor: r.i(3),
            user_id: r.s(4).into(),
            entry: r.s(5).into(),
            exit: r.s(6).into(),
            source: r.s(7).into(),
            channel: r.s(8).into(),
            referrer: r.s(9).into(),
            utm_source: r.s(10).into(),
            utm_medium: r.s(11).into(),
            utm_campaign: r.s(12).into(),
            country: r.s(13).into(),
            region: r.s(14).into(),
            city: r.s(15).into(),
            device: r.s(16).into(),
            browser: r.s(17).into(),
            os: r.s(18).into(),
            platform: r.s(19).into(),
            origin: if r.v.len() > 24 { r.s(24).into() } else { String::new() },
            pageviews,
            // `events` counts pageviews and interactions
            events,
            interactions: events.saturating_sub(pageviews),
            synced: Some(r),
            dirty: false,
        }
    }
}

#[derive(Default)]
pub struct Sessionizer {
    by_visitor: AHashMap<i64, Sess>,
    closed: Vec<Sess>,
}

pub struct SessionSync {
    /// (row, +1 / -1): asserted and retracted states for the rollups
    pub deltas: Vec<(Row, i64)>,
    pub states: Vec<Row>,
    pub ids: Vec<i64>,
}

impl Sessionizer {
    /// Take up the sessions a previous run left open (rows of the sessions table), so a
    /// visitor in the middle of a visit carries on in the same session after a restart.
    pub fn restore(&mut self, rows: Vec<Row>) -> usize {
        for r in rows {
            let s = Sess::from_row(r);
            if !matches!(self.by_visitor.get(&s.visitor), Some(old) if old.last >= s.last) {
                self.by_visitor.insert(s.visitor, s);
            }
        }
        self.by_visitor.len()
    }

    /// Assign the event to a session (starting one if needed), and copy the
    /// session's attribution onto the event.
    pub fn touch(&mut self, e: &mut Row, wall: Ms) {
        let visitor = e.i(ev::VISITOR);
        let fresh = match self.by_visitor.get(&visitor) {
            Some(s) => e.ts - s.last > SESSION_GAP || e.ts < s.start - SESSION_GAP,
            None => true,
        };
        if fresh {
            let mut id_buf = [0u8; 16];
            id_buf[..8].copy_from_slice(&visitor.to_le_bytes());
            id_buf[8..].copy_from_slice(&e.ts.to_le_bytes());
            let s = Sess {
                id: (xxhash_rust::xxh3::xxh3_64(&id_buf) >> 1) as i64,
                start: e.ts,
                last: e.ts,
                touched_wall: wall,
                site: e.s(ev::SITE).into(),
                visitor,
                user_id: e.s(ev::USER).into(),
                entry: e.s(ev::PATH).into(),
                exit: e.s(ev::PATH).into(),
                source: e.s(ev::SOURCE).into(),
                channel: e.s(ev::CHANNEL).into(),
                referrer: e.s(ev::REFERRER).into(),
                utm_source: e.s(ev::UTM_SOURCE).into(),
                utm_medium: e.s(ev::UTM_MEDIUM).into(),
                utm_campaign: e.s(ev::UTM_CAMPAIGN).into(),
                country: e.s(ev::COUNTRY).into(),
                region: e.s(ev::REGION).into(),
                city: e.s(ev::CITY).into(),
                device: e.s(ev::DEVICE).into(),
                browser: e.s(ev::BROWSER).into(),
                os: e.s(ev::OS).into(),
                platform: e.s(ev::PLATFORM).into(),
                origin: e.s(ev::ORIGIN).into(),
                pageviews: 0,
                events: 0,
                interactions: 0,
                synced: None,
                dirty: true,
            };
            if let Some(old) = self.by_visitor.insert(visitor, s) {
                if old.dirty {
                    self.closed.push(old);
                }
            }
        }
        let s = self.by_visitor.get_mut(&visitor).unwrap();
        s.last = s.last.max(e.ts);
        s.touched_wall = wall;
        s.dirty = true;
        let name = e.s(ev::NAME);
        if name == "pageview" {
            s.pageviews += 1;
            s.events += 1;
            s.exit = e.s(ev::PATH).into();
        } else if name != "engage" && name != "web_vital" {
            s.events += 1;
            s.interactions += 1;
        }
        if s.user_id.is_empty() && !e.s(ev::USER).is_empty() {
            s.user_id = e.s(ev::USER).into();
        }
        e.v[ev::SESSION] = Val::I(s.id);
        if e.s(ev::USER).is_empty() && !s.user_id.is_empty() {
            e.v[ev::USER] = Val::S(s.user_id.clone());
        }
        for (i, v) in [
            (ev::SOURCE, &s.source),
            (ev::CHANNEL, &s.channel),
            (ev::REFERRER, &s.referrer),
            (ev::UTM_SOURCE, &s.utm_source),
            (ev::UTM_MEDIUM, &s.utm_medium),
            (ev::UTM_CAMPAIGN, &s.utm_campaign),
        ] {
            e.v[i] = Val::S(v.clone());
        }
    }

    /// Forget the open sessions `gone(session id, user id, visitor id)` says to (an erasure):
    /// they are not written again, and the visitor's next event starts a new session.
    pub fn forget(&mut self, gone: impl Fn(i64, &str, i64) -> bool) -> usize {
        let before = self.by_visitor.len() + self.closed.len();
        self.by_visitor.retain(|_, s| !gone(s.id, &s.user_id, s.visitor));
        self.closed.retain(|s| !gone(s.id, &s.user_id, s.visitor));
        before - self.by_visitor.len() - self.closed.len()
    }

    pub fn open(&self) -> usize {
        self.by_visitor.len()
    }

    /// Sessions touched within `within` ms, of one project / source.
    pub fn active_in(&self, wall: Ms, within: Ms, site: Option<&str>, origin: Option<&str>) -> usize {
        self.by_visitor.values().filter(|s| wall - s.last <= within && site.map(|p| p == s.site).unwrap_or(true) && origin.map(|o| o == s.origin).unwrap_or(true)).count()
    }
    pub fn active(&self, wall: Ms, within: Ms) -> usize {
        self.by_visitor.values().filter(|s| wall - s.last <= within).count()
    }

    /// Everything that changed since the last call, and forget idle sessions.
    pub fn sync(&mut self, wall: Ms) -> SessionSync {
        let mut out = SessionSync { deltas: Vec::new(), states: Vec::new(), ids: Vec::new() };
        let mut emit = |s: &mut Sess, out: &mut SessionSync| {
            let row = s.row();
            if let Some(old) = s.synced.take() {
                let mut neg = old;
                for i in 20..24 {
                    if let Val::N(Some(x)) = neg.v[i] {
                        neg.v[i] = Val::N(Some(-x));
                    }
                }
                out.deltas.push((neg, -1));
            }
            out.deltas.push((row.clone(), 1));
            out.ids.push(s.id);
            out.states.push(row.clone());
            s.synced = Some(row);
            s.dirty = false;
        };
        for mut s in std::mem::take(&mut self.closed) {
            emit(&mut s, &mut out);
        }
        for s in self.by_visitor.values_mut().filter(|s| s.dirty) {
            emit(s, &mut out);
        }
        self.by_visitor.retain(|_, s| wall - s.touched_wall <= SESSION_GAP + 5 * MIN);
        out
    }
}

// -------------------------------------------------------- payloads → rows

fn js<'a>(o: &'a J, k: &str) -> &'a str {
    o.get(k).and_then(|v| v.as_str()).unwrap_or("")
}
fn jn(o: &J, k: &str) -> Option<f64> {
    let v: Option<f64> = match o.get(k) {
        Some(J::Number(n)) => n.as_f64(),
        Some(J::String(s)) => s.parse().ok(),
        Some(J::Bool(b)) => Some(*b as i64 as f64),
        _ => None,
    };
    // "NaN" and "inf" parse as numbers; one of them in a sum poisons every total it is part of
    v.filter(|x| x.is_finite())
}
/// A number that must lie in a range to mean anything (a scroll depth, a latitude).
fn jn_in(o: &J, k: &str, lo: f64, hi: f64) -> Option<f64> {
    jn(o, k).filter(|x| *x >= lo && *x <= hi)
}
fn jts(o: &J, now: Ms) -> Ms {
    match o.get("ts") {
        Some(J::Number(n)) => {
            let t = n.as_f64().unwrap_or(now as f64);
            // seconds vs milliseconds
            let t = if t < 1e11 { (t * 1000.0) as Ms } else { t as Ms };
            // a clock that runs ahead must not put rows in the future
            if t > now + 5 * MIN || t <= 0 { now } else { t }
        }
        _ => now,
    }
}
fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s[..end].to_string()
    }
}
/// Limits on a free-form object (event props, log attrs, metric tags).
pub const MAX_KEYS: usize = 64;
pub const MAX_KEY_LEN: usize = 128;
/// A nested array or object larger than this (as JSON text) is dropped.
const MAX_NESTED: usize = 4096;

/// The object at `k` as JSON text, within limits: at most 64 keys of at most 128 bytes,
/// strings cut to `max_str` bytes, oversized nested values dropped.
fn jobj(o: &J, k: &str, max_str: usize) -> Option<String> {
    let Some(J::Object(m)) = o.get(k) else { return None };
    if m.is_empty() {
        return None;
    }
    let fits = m.len() <= MAX_KEYS
        && m.iter().all(|(k, v)| {
            !k.is_empty()
                && k.len() <= MAX_KEY_LEN
                && match v {
                    J::String(s) => s.len() <= max_str,
                    J::Array(_) | J::Object(_) => false,
                    _ => true,
                }
        });
    if fits {
        return Some(J::Object(m.clone()).to_string());
    }
    let mut out = serde_json::Map::new();
    for (k, v) in m {
        if out.len() >= MAX_KEYS {
            break;
        }
        if k.is_empty() || k.len() > MAX_KEY_LEN {
            continue;
        }
        match v {
            J::String(s) => {
                out.insert(k.clone(), J::String(clip(s, max_str)));
            }
            J::Array(_) | J::Object(_) => {
                if v.to_string().len() <= MAX_NESTED {
                    out.insert(k.clone(), v.clone());
                }
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    if out.is_empty() { None } else { Some(J::Object(out).to_string()) }
}

/// An event name: 1–120 bytes, no control characters, none of `< > " \ \``.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 120 && name.trim() == name && !name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '\\' | '`'))
}

/// A short code-like value (language tag, country): letters, digits, `-`, `_`; anything else is dropped.
fn code(s: &str, max: usize) -> &str {
    if s.len() <= max && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') { s } else { "" }
}

/// A beacon's page URL may be at most this long.
pub const MAX_URL: usize = 2048;

/// Idempotency keys and beacon ids already stored: key → (journal position, expires at,
/// rows stored under it). Kept in memory, journaled with the rows they belong to and
/// written to `meta_idem` in the same transaction, so the memory survives a restart.
#[derive(Default)]
pub struct Idem {
    map: AHashMap<u64, (u64, Ms, u32)>,
}

/// More keys than this are not remembered: the ones that expire soonest go first.
const MAX_IDEM_KEYS: usize = 2_000_000;

impl Idem {
    pub fn len(&self) -> usize {
        self.map.len()
    }
    fn get(&self, key: u64, now: Ms) -> Option<(u64, u32)> {
        self.map.get(&key).filter(|e| e.1 > now).map(|e| (e.0, e.2))
    }
    fn put(&mut self, key: u64, lsn: u64, exp: Ms, n: u32, now: Ms) {
        if self.map.len() >= MAX_IDEM_KEYS {
            self.sweep(now);
            if self.map.len() >= MAX_IDEM_KEYS {
                let mut exps: Vec<Ms> = self.map.values().map(|e| e.1).collect();
                let mid = exps.len() / 2;
                let cut = *exps.select_nth_unstable(mid).1;
                self.map.retain(|_, e| e.1 > cut);
            }
        }
        self.map.insert(key, (lsn, exp, n));
    }
    pub fn sweep(&mut self, now: Ms) {
        self.map.retain(|_, e| e.1 > now);
    }
}

/// A key for the idempotency memory from its parts (a namespace, the sender's key …).
pub fn idem_key(parts: &[&[u8]]) -> u64 {
    let mut buf = Vec::with_capacity(64);
    for p in parts {
        buf.extend_from_slice(&(p.len() as u32).to_le_bytes());
        buf.extend_from_slice(p);
    }
    xxhash_rust::xxh3::xxh3_64(&buf)
}

/// What `App::ingest_once` did.
pub struct Once {
    pub ticket: Ticket,
    pub stored: usize,
    /// rows not stored because they (or the whole request) were already here
    pub duplicates: usize,
    /// the whole request was a repeat: how many rows the first copy stored
    pub replay_of: Option<u32>,
}

/// What the HTTP layer knows about the caller of `/e`.
#[derive(Default)]
pub struct Client {
    pub ip: String,
    pub ua: String,
    pub country: String,
    pub region: String,
    pub city: String,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    /// the `Origin` and `Referer` request headers: where the browser says the script runs
    pub origin: String,
    pub referer: String,
    /// `Sec-GPC: 1` / `DNT: 1`
    pub gpc: bool,
    pub dnt: bool,
    /// a header by which the caller says it is a machine (`protect::machine_header`)
    pub machine: Option<&'static str>,
}

impl App {
    /// A browser beacon (docs/API.md §9, `POST /e`). Err = dropped, and why.
    pub fn event_from_beacon(&self, b: &J, c: &Client, now: Ms) -> Result<Row, Reason> {
        let name = js(b, "n");
        let url = js(b, "u");
        if !b.is_object() || name.is_empty() || url.is_empty() {
            return Err(Reason::Malformed);
        }
        if !valid_name(name) {
            return Err(Reason::BadName);
        }
        let site = if js(b, "s").is_empty() { "default" } else { js(b, "s") };
        if site.len() > 64 || site.chars().any(|c| c.is_control()) {
            return Err(Reason::Malformed);
        }
        if url.len() > MAX_URL || url.chars().any(|c| c.is_control()) {
            return Err(Reason::BadUrl);
        }
        let u = enrich::parse_url(url);
        if u.host.len() > 253 || !u.host.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'[' | b']')) {
            return Err(Reason::BadUrl);
        }
        // whose numbers these are: a registered site may say which pages count
        let cfg = self.protect.settings();
        let sites = self.protect.sites();
        let known = sites.get(site);
        match known {
            Some(s) if !s.origin_ok(&u.host, &c.origin, &c.referer) => return Err(Reason::Origin),
            None if cfg.ingest.known_sites_only => return Err(Reason::UnknownSite),
            _ => {}
        }
        // the visitor's browser asked not to be recorded
        if (c.gpc && known.and_then(|s| s.honor_gpc).unwrap_or(cfg.ingest.honor_gpc)) || (c.dnt && known.and_then(|s| s.honor_dnt).unwrap_or(cfg.ingest.honor_dnt)) {
            return Err(Reason::OptOut);
        }
        let ua = enrich::parse_ua(&c.ua);
        if cfg.ingest.filter_bots && ua.bot {
            return Err(Reason::Bot);
        }
        if cfg.ingest.filter_datacenter && c.machine.is_some() {
            return Err(Reason::Datacenter);
        }
        if cfg.ingest.filter_referrer_spam && !js(b, "r").is_empty() {
            let rh = enrich::parse_url(js(b, "r")).host;
            if enrich::spam_referrer(&rh) || cfg.ingest.blocked_referrers.iter().any(|d| rh == *d || rh.ends_with(&format!(".{d}"))) {
                return Err(Reason::ReferrerSpam);
            }
        }
        let (us, um, uc) = (enrich::query_param(&u.query, "utm_source"), enrich::query_param(&u.query, "utm_medium"), enrich::query_param(&u.query, "utm_campaign"));
        let us = if us.is_empty() { enrich::query_param(&u.query, "ref") } else { us };
        let src = enrich::classify(js(b, "r"), &u.host, &us, &um);
        // a beacon the tracker had to retry says how old it is (`a`, ms); believed up to an hour
        let age = jn(b, "a").filter(|a| a.is_finite() && *a > 0.0).map(|a| a.min(MAX_BEACON_AGE as f64) as Ms).unwrap_or(0);
        let ts = now - age;
        let (salt, _) = self.salt(now);
        let day = floor_to(ts, DAY, self.off) / DAY;
        let mut r = empty_row(EVENTS, ts);
        r.set_s(ev::SITE, site);
        r.set_s(ev::NAME, name);
        r.v[ev::VISITOR] = Val::I(enrich::visitor_id(&salt, day, site, &[&c.ip, &c.ua]));
        let uid = js(b, "uid");
        r.set_s(ev::USER, if uid.chars().any(|c| c.is_control()) { "" } else { &uid[..clip(uid, 128).len()] });
        r.set_s(ev::PLATFORM, "web");
        r.set_s(ev::HOSTNAME, &u.host);
        r.set_s(ev::PATH, &u.path);
        r.set_s(ev::REFERRER, &src.referrer_host);
        r.set_s(ev::SOURCE, &src.source);
        r.set_s(ev::CHANNEL, src.channel);
        r.set_s(ev::UTM_SOURCE, &clip(&us, 128));
        r.set_s(ev::UTM_MEDIUM, &clip(&um, 128));
        r.set_s(ev::UTM_CAMPAIGN, &clip(&uc, 128));
        let country = if c.country.is_empty() || c.country == "XX" { enrich::country_from_tz(js(b, "t")).to_string() } else { c.country.clone() };
        r.set_s(ev::COUNTRY, &country);
        r.set_s(ev::REGION, &c.region);
        r.set_s(ev::CITY, &c.city);
        r.set_s(ev::DEVICE, ua.device);
        r.set_s(ev::BROWSER, ua.browser);
        r.set_s(ev::OS, ua.os);
        r.set_s(ev::LANG, code(js(b, "l"), 16));
        r.v[ev::LAT] = Val::N(c.lat.filter(|x| x.abs() <= 90.0).map(|x| (x * 10.0).round() / 10.0));
        r.v[ev::LNG] = Val::N(c.lng.filter(|x| x.abs() <= 180.0).map(|x| (x * 10.0).round() / 10.0));
        r.v[ev::VALUE] = Val::N(jn(b, "v"));
        // (a tab left open reports at most a day; a negative duration is a broken clock)
        r.v[ev::DURATION] = Val::N(jn_in(b, "d", 0.0, DAY as f64));
        r.v[ev::SCROLL] = Val::N(jn_in(b, "sc", 0.0, 100.0));
        r.v[ev::PROPS] = Val::J(jobj(b, "p", 2048));
        Ok(r)
    }

    /// A server-side event (docs/API.md §9, `POST /api/ingest/events`).
    pub fn event_from_server(&self, o: &J, now: Ms) -> Result<Row> {
        let name = js(o, "name");
        if name.is_empty() {
            return Err(anyhow!("event without a name"));
        }
        if !valid_name(name) {
            return Err(anyhow!("event name is longer than 120 bytes or has control characters"));
        }
        let ts = jts(o, now);
        let site = if js(o, "site").is_empty() { "default" } else { js(o, "site") };
        if site.len() > 64 || site.chars().any(|c| c.is_control()) {
            return Err(anyhow!("site is longer than 64 bytes or has control characters"));
        }
        let ua_s = js(o, "ua");
        let ua = enrich::parse_ua(ua_s);
        let host = js(o, "hostname");
        let (us, um, uc) = (js(o, "utm_source"), js(o, "utm_medium"), js(o, "utm_campaign"));
        let src = enrich::classify(js(o, "referrer"), host, us, um);
        let (salt, _) = self.salt(now);
        let day = floor_to(ts, DAY, self.off) / DAY;
        let user = js(o, "user_id");
        let visitor = match (o.get("visitor"), js(o, "ip")) {
            (Some(J::String(v)), _) if !v.is_empty() => enrich::visitor_id(&salt, day, site, &[v]),
            (Some(J::Number(v)), _) => enrich::visitor_id(&salt, day, site, &[&v.to_string()]),
            (_, ip) if !ip.is_empty() => enrich::visitor_id(&salt, day, site, &[ip, ua_s]),
            _ if !user.is_empty() => enrich::visitor_id(&salt, day, site, &[user]),
            _ => enrich::visitor_id(&salt, day, site, &["anonymous"]),
        };
        let or = |a: &str, b: &str| if a.is_empty() { b.to_string() } else { a.to_string() };
        let mut r = empty_row(EVENTS, ts);
        r.set_s(ev::SITE, site);
        r.set_s(ev::NAME, name);
        r.v[ev::VISITOR] = Val::I(visitor);
        r.set_s(ev::USER, &clip(user, 128));
        r.set_s(ev::PLATFORM, &clip(&or(js(o, "platform"), "server"), 32));
        r.set_s(ev::HOSTNAME, &clip(host, 253));
        r.set_s(ev::PATH, &clip(js(o, "path"), 512));
        r.set_s(ev::REFERRER, &clip(&src.referrer_host, 253));
        r.set_s(ev::SOURCE, &clip(&or(js(o, "source"), &src.source), 128));
        r.set_s(ev::CHANNEL, &clip(&or(js(o, "channel"), src.channel), 32));
        r.set_s(ev::UTM_SOURCE, &clip(us, 128));
        r.set_s(ev::UTM_MEDIUM, &clip(um, 128));
        r.set_s(ev::UTM_CAMPAIGN, &clip(uc, 128));
        r.set_s(ev::COUNTRY, &clip(&or(js(o, "country"), enrich::country_from_tz(js(o, "tz"))), 8));
        r.set_s(ev::REGION, &clip(js(o, "region"), 128));
        r.set_s(ev::CITY, &clip(js(o, "city"), 128));
        r.set_s(ev::DEVICE, &clip(&or(js(o, "device"), if ua_s.is_empty() { "" } else { ua.device }), 32));
        r.set_s(ev::BROWSER, &clip(&or(js(o, "browser"), if ua_s.is_empty() { "" } else { ua.browser }), 64));
        r.set_s(ev::OS, &clip(&or(js(o, "os"), if ua_s.is_empty() { "" } else { ua.os }), 64));
        r.set_s(ev::LANG, &clip(js(o, "lang"), 16));
        r.v[ev::LAT] = Val::N(jn_in(o, "lat", -90.0, 90.0));
        r.v[ev::LNG] = Val::N(jn_in(o, "lng", -180.0, 180.0));
        r.v[ev::VALUE] = Val::N(jn(o, "value"));
        r.v[ev::DURATION] = Val::N(jn(o, "duration_ms"));
        r.v[ev::SCROLL] = Val::N(jn(o, "scroll"));
        r.v[ev::PROPS] = Val::J(jobj(o, "props", 2048));
        Ok(r)
    }

    pub fn request_row(o: &J, now: Ms) -> Result<Row> {
        let status = jn(o, "status").unwrap_or(0.0);
        let mut r = empty_row(REQUESTS, jts(o, now));
        r.set_s(0, &clip(if js(o, "service").is_empty() { "unknown" } else { js(o, "service") }, 64));
        r.set_s(1, &clip(js(o, "host"), 128));
        r.set_s(2, &clip(if js(o, "kind").is_empty() { "http" } else { js(o, "kind") }, 16));
        r.set_s(3, &clip(js(o, "method"), 16));
        r.set_s(4, &clip(js(o, "route"), 256));
        r.v[5] = Val::N(Some(status));
        r.set_s(6, match status as i64 / 100 {
            1 => "1xx",
            2 => "2xx",
            3 => "3xx",
            4 => "4xx",
            5 => "5xx",
            _ => "other",
        });
        r.v[7] = Val::N(jn(o, "duration_ms"));
        r.v[8] = Val::N(jn(o, "bytes"));
        Ok(r)
    }

    pub fn log_row(o: &J, now: Ms) -> Result<Row> {
        let mut r = empty_row(LOGS, jts(o, now));
        r.set_s(0, &clip(if js(o, "service").is_empty() { "unknown" } else { js(o, "service") }, 64));
        r.set_s(1, &clip(js(o, "host"), 128));
        let level = js(o, "level").to_ascii_lowercase();
        r.set_s(2, match level.as_str() {
            "warning" => "warn",
            "err" | "fatal" | "critical" => "error",
            "trace" => "debug",
            "" => "info",
            other => &other[..clip(other, 16).len()],
        });
        r.set_s(3, &clip(js(o, "message"), 8192));
        r.v[4] = Val::J(jobj(o, "attrs", 8192));
        Ok(r)
    }

    pub fn metric_row(o: &J, now: Ms) -> Result<Row> {
        let name = js(o, "name");
        let value = jn(o, "value").ok_or_else(|| anyhow!("metric without a numeric value"))?;
        if name.is_empty() {
            return Err(anyhow!("metric without a name"));
        }
        let mut r = empty_row(METRICS, jts(o, now));
        r.set_s(0, &clip(name, 200));
        r.set_s(1, &clip(js(o, "host"), 128));
        r.set_s(2, &clip(js(o, "service"), 64));
        r.v[3] = Val::N(Some(value));
        r.v[4] = Val::J(jobj(o, "tags", 512));
        Ok(r)
    }

    pub fn check_row(monitor: &str, url: &str, ok: bool, status: i64, latency_ms: f64, error: &str, now: Ms) -> Row {
        let mut r = empty_row(CHECKS, now);
        r.set_s(0, monitor);
        r.set_s(1, url);
        r.v[2] = Val::N(Some(ok as i64 as f64));
        r.v[3] = Val::N(Some(status as f64));
        r.v[4] = Val::N(Some(latency_ms));
        r.set_s(5, error);
        r
    }

    /// Take a browser beacon's event. The tracker retries a beacon it got no answer for and
    /// names each one (`i`); one that is already here is not stored again — its ticket is
    /// the first copy's. The memory of ids is journaled with the events, so it holds
    /// across a restart for as long as the tracker keeps trying.
    pub fn ingest_beacon(&self, b: &J, row: Row) -> Once {
        let id = js(b, "i");
        if id.is_empty() || id.len() > 40 {
            return self.ingest_once(EVENTS, vec![row], None, Vec::new(), 0, None);
        }
        let key = idem_key(&[b"beacon", &row.i(ev::VISITOR).to_le_bytes(), id.as_bytes()]);
        self.ingest_once(EVENTS, vec![row], Some(key), Vec::new(), MAX_BEACON_AGE + 10 * MIN, None)
    }

    /// Was something stored under this idempotency key already? Its ticket (to wait until
    /// that copy is durable) and how many rows it stored.
    pub fn replayed(&self, key: u64) -> Option<(Ticket, u32)> {
        self.protect.idem.lock().get(key, crate::app::now_ms()).map(|(lsn, n)| (Ticket { lsn, err: None }, n))
    }

    /// `ingest`, at most once: `req_key` names the whole batch (an `Idempotency-Key`), and
    /// `row_keys` (empty, or one per row) names single rows. What was stored under a key
    /// before — in this run or, through the journal and `meta_idem`, a previous one — is
    /// not stored again. Keys are remembered for `ttl` ms. `bridge` is a stream reader's position
    /// to commit together with these rows.
    pub fn ingest_once(&self, ds: usize, mut rows: Vec<Row>, req_key: Option<u64>, row_keys: Vec<Option<u64>>, ttl: Ms, bridge: Option<(String, String)>) -> Once {
        if req_key.is_none() && bridge.is_none() && row_keys.iter().all(|k| k.is_none()) {
            let stored = rows.len();
            let ticket = self.ingest(ds, rows);
            return Once { stored: if ticket.err.is_some() { 0 } else { stored }, ticket, duplicates: 0, replay_of: None };
        }
        let now = crate::app::now_ms();
        // (held across the ingest, so two copies arriving together cannot both get in)
        let mut idem = self.protect.idem.lock();
        if let Some((lsn, n)) = req_key.and_then(|k| idem.get(k, now)) {
            return Once { ticket: Ticket { lsn, err: None }, stored: 0, duplicates: rows.len(), replay_of: Some(n) };
        }
        let mut extra = Extra { keys: Vec::new(), bridge };
        let (mut duplicates, mut dup_lsn) = (0, 0);
        if row_keys.len() == rows.len() && row_keys.iter().any(|k| k.is_some()) {
            let mut fresh = Vec::with_capacity(rows.len());
            for (row, key) in rows.into_iter().zip(row_keys) {
                if let Some(k) = key {
                    if let Some((lsn, _)) = idem.get(k, now) {
                        duplicates += 1;
                        dup_lsn = dup_lsn.max(lsn);
                        continue;
                    }
                    if extra.keys.iter().any(|e| e.0 == k) {
                        duplicates += 1;
                        continue;
                    }
                    extra.keys.push((k, now + ttl, 1));
                }
                fresh.push(row);
            }
            rows = fresh;
        }
        if rows.is_empty() {
            // nothing new: the position still moves on, with whatever is committed next
            if let Some(pos) = extra.bridge.take() {
                let _b = self.buffers.lock();
                self.protect.pending.lock().bridge = Some(pos);
            }
            return Once { ticket: Ticket { lsn: dup_lsn, err: None }, stored: 0, duplicates, replay_of: None };
        }
        if let Some(e) = self.journal.refusing() {
            return Once { ticket: Ticket { lsn: 0, err: Some(e) }, stored: 0, duplicates, replay_of: None };
        }
        let stored = rows.len();
        if let Some(k) = req_key {
            extra.keys.push((k, now + ttl, stored as u32));
        }
        let keys = extra.keys.clone();
        let lsn = self.accept(ds, rows, None, extra);
        for (k, exp, n) in keys {
            idem.put(k, lsn, exp, n, now);
        }
        Once { ticket: Ticket { lsn, err: None }, stored, duplicates, replay_of: None }
    }

    /// Accept rows for a dataset: events are sessionised, everything is queued for the
    /// journal and handed to the writer. The answer is only a promise until
    /// `durable(ticket)` has returned Ok — acknowledge the sender after that.
    pub fn ingest(&self, ds: usize, rows: Vec<Row>) -> Ticket {
        if rows.is_empty() {
            return Ticket { lsn: 0, err: None };
        }
        if let Some(e) = self.journal.refusing() {
            return Ticket { lsn: 0, err: Some(e) };
        }
        Ticket { lsn: self.accept(ds, rows, None, Extra::default()), err: None }
    }

    /// Wait until the rows behind `ticket` would survive a crash (at once with
    /// `FEATHERSTAT_ACK=fast`). Err = they may not have been stored: answer 503.
    pub async fn durable(&self, ticket: Ticket) -> Result<(), String> {
        if let Some(e) = ticket.err {
            return Err(e);
        }
        if self.journal.fast {
            return Ok(());
        }
        self.journal.wait(ticket.lsn).await
    }

    /// A record of the cluster's log, written by another node or by an earlier run of this
    /// one. The database may already have it (`journal_applied`); its session state can be
    /// older, then the events are only counted into the sessions again.
    pub fn replay(&self, lsn: u64, ds: usize, rows: Vec<Row>, extra: Extra) {
        let now = crate::app::now_ms();
        if lsn <= self.journal.applied0 {
            // (the position moves under the lock: `prepare` reads both)
            let mut sess = self.sessions.lock();
            if self.journal.replayed.fetch_max(lsn, Ordering::SeqCst) < lsn && ds == EVENTS {
                for mut r in rows {
                    sess.touch(&mut r, now);
                }
            }
            return;
        }
        if self.journal.replayed.fetch_max(lsn, Ordering::SeqCst) >= lsn {
            return;
        }
        {
            let mut idem = self.protect.idem.lock();
            for (k, exp, n) in &extra.keys {
                idem.put(*k, 0, *exp, *n, now);
            }
        }
        self.accept(ds, rows, Some(lsn), extra);
    }

    /// `replayed` = None: arriving now (scrub it, journal it, show it live); otherwise a
    /// journal record being replayed, at its position (0 = this server's own journal). `extra` is journaled with the rows and committed in their transaction.
    fn accept(&self, ds: usize, mut rows: Vec<Row>, replayed: Option<u64>, extra: Extra) -> u64 {
        let fresh = replayed.is_none();
        let wall = crate::app::now_ms();
        // rows built without their trailing fields (project, source) — a caller that has
        // none to give, a journal written before the fields existed — get them empty
        let width = DATASETS[ds].fields.len();
        for r in rows.iter_mut() {
            if r.v.len() < width {
                r.v.resize(width, Val::S(String::new()));
                if !fresh {
                    // (journaled by a version before sources: its source is what it says of its sender)
                    crate::projects::stamp(ds, r, None, None);
                }
            }
        }
        if fresh {
            // before anything else sees the rows: what is scrubbed here never reaches the
            // journal, the database, a backup or the live tail
            let scrub = self.protect.scrubber();
            for r in rows.iter_mut() {
                scrub.row(ds, r);
            }
        }
        let mut props: Vec<Row> = Vec::new();
        if ds == EVENTS {
            let excluded = crate::query::plan::PROPS_EXCLUDED.of(self).read();
            for r in rows.iter() {
                let Val::J(Some(text)) = &r.v[ev::PROPS] else { continue };
                let Ok(J::Object(map)) = serde_json::from_str::<J>(text) else { continue };
                for (k, v) in map {
                    let val = match v {
                        J::String(s) => s,
                        J::Number(n) => n.to_string(),
                        J::Bool(b) => b.to_string(),
                        _ => continue,
                    };
                    if val.len() > MAX_PROP_VALUE || excluded.contains(&k) {
                        continue;
                    }
                    props.push(Row { ts: r.ts, v: vec![r.v[ev::SITE].clone(), r.v[ev::NAME].clone(), Val::S(k), Val::S(val), r.v[ev::VISITOR].clone(), r.v[ev::VALUE].clone()] });
                }
            }
        }
        // Lock order: sessions, buffers, journal. Holding the session lock until the rows
        // are queued makes journal order the order the sessionizer saw, which is what lets a
        // replay rebuild the same sessions; the writer takes both locks to cut a batch.
        let mut sess = if ds == EVENTS { Some(self.sessions.lock()) } else { None };
        if let Some(sess) = sess.as_mut() {
            for r in rows.iter_mut() {
                sess.touch(r, wall);
            }
        }
        if fresh {
            self.live.observe(ds, &rows, wall);
        }
        let mut b = self.buffers.lock();
        let lsn = match replayed {
            None => self.journal.append(ds, &rows, &extra),
            Some(at) => {
                self.journal.replicated(at);
                at
            }
        };
        if !extra.is_empty() {
            // (lock order: buffers, then pending — the writer cuts both at once)
            let mut p = self.protect.pending.lock();
            p.keys.extend(extra.keys);
            if extra.bridge.is_some() {
                p.bridge = extra.bridge;
            }
        }
        self.journal.backlog.fetch_add(rows.len(), Ordering::Relaxed);
        b[ds].extend(rows);
        b[EVENT_PROPS].extend(props);
        lsn
    }

    /// Today's salt (created on first use each home-timezone day).
    ///
    /// It lives in `<db>.salt`, a file of its own next to the database, and nowhere else:
    /// not in the database (so not in any backup of it) and not in the journal. With the
    /// salt, a visitor id can be tested against a guessed address; without it, it cannot.
    /// When the day changes the file is overwritten with the new salt, and the old one
    /// is gone.
    pub fn salt(&self, now: Ms) -> ([u8; 16], i64) {
        let day = floor_to(now, DAY, self.off) / DAY;
        let mut g = self.salt.lock();
        if g.0 != day {
            let path = if self.cfg.db_path == ":memory:" { None } else { Some(format!("{}.salt", self.cfg.db_path)) };
            let hex = |s: &str| -> Option<[u8; 16]> {
                let s = s.trim();
                if s.len() != 32 || !s.is_ascii() {
                    return None;
                }
                let mut out = [0u8; 16];
                for i in 0..16 {
                    out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
                }
                Some(out)
            };
            let on_file = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| {
                let (d, h) = t.trim().split_once(' ')?;
                if d.parse::<i64>().ok()? == day { hex(h) } else { None }
            });
            // (a database written by an earlier version kept today's salt in meta_kv: carry it over once)
            let legacy_key = format!("salt:{day}");
            let salt = on_file.or_else(|| self.db.kv_get(&legacy_key).and_then(|h| hex(&h))).unwrap_or_else(rand::random);
            if on_file.is_none() {
                if let Some(p) = &path {
                    let text = format!("{day} {}\n", salt.iter().map(|b| format!("{b:02x}")).collect::<String>());
                    if let Err(e) = write_private(p, &text) {
                        tracing::error!("could not write the visitor salt to {p}: {e} (visitor ids will change if the server restarts today)");
                    }
                }
            }
            // no salt, of any day, stays in the database
            self.db.write("DELETE FROM meta_kv WHERE k LIKE 'salt:%'", &[]).ok();
            *g = (day, salt);
        }
        (g.1, day)
    }

    /// The day's salt as the leading node of a cluster has it.
    pub fn set_salt(&self, day: i64, salt: [u8; 16]) -> std::io::Result<()> {
        let mut g = self.salt.lock();
        if *g != (day, salt) {
            write_private(&format!("{}.salt", self.cfg.db_path), &format!("{day} {}\n", salt.iter().map(|b| format!("{b:02x}")).collect::<String>()))?;
            *g = (day, salt);
        }
        Ok(())
    }
}

/// Replace `path` with `text`, readable by the owner only. The previous content is
/// overwritten in place first, so the old salt does not linger in an unlinked file.
fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(false).mode(0o600).open(path)?;
    f.write_all(text.as_bytes())?;
    f.set_len(text.len() as u64)?;
    f.sync_all()
}

// ------------------------------------------------------------------ the writer

/// What the writer thread is doing, for `/api/health` (`writer`), the self-metrics and
/// `tools/loadtest.py`. Times are microseconds, summed since the server started.
#[derive(Default)]
pub struct WriterStats {
    pub flushes: AtomicU64,
    pub rows: AtomicU64,
    /// cutting the batch: first-seen flags, session sync, row conversion
    pub prepare_us: AtomicU64,
    /// waiting for the journal to hold the batch
    pub wait_us: AtomicU64,
    /// appending to the stage tables
    pub stage_us: AtomicU64,
    /// the transaction: raw inserts, rollup deltas, commit
    pub sql_us: AtomicU64,
    pub last_flush_us: AtomicU64,
    /// longest flush since the last time the stats were read
    pub max_flush_us: AtomicU64,
    pub last_rows: AtomicU64,
    /// the rollup job (when it had something to do)
    pub advances: AtomicU64,
    pub advance_us: AtomicU64,
    pub max_advance_us: AtomicU64,
    pub checkpoints: AtomicU64,
    pub checkpoint_us: AtomicU64,
    /// closed days recounted after late events
    pub repairs: AtomicU64,
    pub repair_us: AtomicU64,
    /// in-memory state: open sessions, first-seen entries, idempotency keys
    pub sessions: AtomicU64,
    pub seen: AtomicU64,
}

pub static WSTATS: LazyLock<WriterStats> = LazyLock::new(WriterStats::default);

pub fn writer_stats_json(app: &App) -> J {
    let w = &*WSTATS;
    let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
    let ms = |a: &AtomicU64| (g(a) as f64 / 10.0).round() / 100.0;
    serde_json::json!({
        "flushes": g(&w.flushes),
        "rows": g(&w.rows),
        "prepare_ms": ms(&w.prepare_us),
        "journal_wait_ms": ms(&w.wait_us),
        "stage_ms": ms(&w.stage_us),
        "sql_ms": ms(&w.sql_us),
        "last_flush_ms": ms(&w.last_flush_us),
        "max_flush_ms": (w.max_flush_us.swap(0, Ordering::Relaxed) as f64 / 10.0).round() / 100.0,
        "last_flush_rows": g(&w.last_rows),
        "rollup_runs": g(&w.advances),
        "rollup_ms": ms(&w.advance_us),
        "max_rollup_ms": (w.max_advance_us.swap(0, Ordering::Relaxed) as f64 / 10.0).round() / 100.0,
        "checkpoints": g(&w.checkpoints),
        "checkpoint_ms": ms(&w.checkpoint_us),
        "late_day_recounts": g(&w.repairs),
        "late_day_recount_ms": ms(&w.repair_us),
        "open_sessions": g(&w.sessions),
        "first_seen_entries": g(&w.seen),
        "idempotency_keys": app.protect.idem.lock().len(),
        "flush_interval_ms": app.cfg.flush_ms,
    })
}

/// `FEATHERSTAT_WRITER_PROFILE=1`: run the statements of each flush one by one and log
/// where the time went every 20 flushes (slower; for finding out what to make faster).
static PROFILE: LazyLock<bool> = LazyLock::new(|| std::env::var("FEATHERSTAT_WRITER_PROFILE").map(|v| v == "1" || v == "true").unwrap_or(false));

fn append(conn: &Connection, table: &str, rows: &[Vec<DV>]) -> Result<()> {
    let mut a = conn.appender(table)?;
    for r in rows {
        a.append_row(duckdb::appender_params_from_iter(r.iter()))?;
    }
    a.flush()?;
    Ok(())
}

/// The stage tables are temporary tables of the writer's connection: what is staged is
/// neither written to DuckDB's write-ahead log nor synced, and emptying one is a
/// catalog operation. (They used to be ordinary tables; those are dropped on start.)
fn stage_create(table: &str) -> Option<String> {
    static DDL: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
        let mut v: Vec<(String, String)> = stage_ddl()
            .lines()
            .filter_map(|l| {
                let rest = l.strip_prefix("CREATE TABLE IF NOT EXISTS ")?;
                let name = rest.split(' ').next()?.to_string();
                Some((name, format!("CREATE OR REPLACE TEMP TABLE {rest}")))
            })
            .collect();
        v.push((IDEM_STAGE.to_string(), format!("CREATE OR REPLACE TEMP TABLE {IDEM_STAGE} (k BIGINT, exp BIGINT, n INTEGER);")));
        v
    });
    DDL.iter().find(|(n, _)| n == table).map(|(_, sql)| sql.clone())
}

const IDEM_STAGE: &str = "stage_idem";
/// `meta_kv` key: "1" while the rollups are known to be incomplete (set by `Db::open` when
/// it drops them for a changed layout, and by `Writer::rebuild` for as long as it runs).
pub const REBUILD_PENDING: &str = "rebuild_pending";
const DIRTY_DAYS: &str = "dirty_days";
/// A closed day that got late events is recounted once none has arrived for this long …
const REPAIR_QUIET: Ms = 30_000;
/// … or this long after the first one, whichever comes first (a backfill that never pauses).
const REPAIR_MAX_WAIT: Ms = 10 * MIN;

/// Stored rows of a dataset in [from, to), as ingest rows (free-form JSON left out).
fn load_rows(conn: &Connection, ds: &Dataset, from: Ms, to: Ms) -> Result<Vec<Row>> {
    let cols: Vec<String> = ds.fields.iter().map(|f| if f.ty == FType::Json { format!("NULL AS {}", f.name) } else { f.name.to_string() }).collect();
    let t = crate::db::run(conn, &format!("SELECT ts, {} FROM {} ORDER BY ts", cols.join(", "), raw_range(ds, from, to)))?;
    Ok(t.rows.into_iter().map(|r| table_row(ds, r)).collect())
}

/// Empty stage tables (all of them with None).
fn stage_reset<'a>(conn: &Connection, tables: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut sql = String::new();
    for t in tables {
        if let Some(c) = stage_create(t) {
            sql += &c;
            sql.push('\n');
        }
    }
    if !sql.is_empty() {
        conn.execute_batch(&sql)?;
    }
    Ok(())
}

fn stage_tables() -> Vec<String> {
    let mut v: Vec<String> = DATASETS.iter().map(|ds| format!("stage_{}", ds.name)).collect();
    v.push("stage_sstate".into());
    v.push(IDEM_STAGE.into());
    v
}

fn raw_insert(ds: &Dataset) -> String {
    let cols: Vec<String> = ds.fields.iter().map(|f| if f.ty == FType::Json { format!("CAST({} AS JSON)", f.name) } else { f.name.to_string() }).collect();
    format!("INSERT INTO {} SELECT ts, {} FROM stage_{}", ds.name, cols.join(", "), ds.name)
}

/// One flush, staged: everything `commit` needs, so that a failed commit can be tried again
/// with the same first-seen flags and session deltas.
struct Prepared {
    staged: Vec<(String, Vec<Vec<DV>>)>,
    touched: [bool; NDS],
    session_ids: Vec<i64>,
    total: usize,
    /// journal position this batch brings the database to
    lsn: u64,
    /// the batch also carries the session state as of `lsn`
    /// The session state is in here too, as of this position.
    synced: Option<u64>,
    /// a stream reader's position as of `lsn`: (meta_kv key, value)
    bridge: Option<(String, String)>,
    /// idempotency keys are staged with this batch
    idem: bool,
    /// the list of closed days whose unique counts must be recounted changed with this batch
    dirty: Option<String>,
    /// an open day took events out of order for the first time (`plan::UNORDERED_DAY`)
    unordered: Option<Ms>,
}

/// Database rows of a dataset (`SELECT ts, <fields>`) as ingest rows.
fn table_row(ds: &Dataset, r: Vec<crate::db::V>) -> Row {
    let mut it = r.into_iter();
    let ts = it.next().and_then(|v| v.as_i64()).unwrap_or(0);
    let v = ds
        .fields
        .iter()
        .zip(it)
        .map(|(f, v)| match f.ty {
            FType::Str | FType::Text => Val::S(v.key()),
            FType::Num => Val::N(v.as_f64()),
            FType::Id => Val::I(v.as_i64().unwrap_or(0)),
            FType::Json => Val::J(None),
        })
        .collect();
    Row { ts, v }
}

pub struct Writer {
    pub(crate) app: Arc<App>,
    pub(crate) conn: Connection,
    pub(crate) flagger: Flagger,
    pub(crate) prop_flagger: Flagger,
    pub(crate) late: [bool; NDS],
    /// oldest late row per dataset since the last rollup job (i64::MAX = none)
    pub(crate) late_from: [Ms; NDS],
    pub(crate) last_session_sync: Ms,
    last_idem_sweep: std::time::Instant,
    /// a batch whose commit failed, and since when it has been failing
    retry: Option<(Prepared, std::time::Instant)>,
    /// statement label → (microseconds, runs), in profile mode
    profile: AHashMap<String, (u64, u64)>,
    /// per dataset: the raw insert and the rollup-delta statements of a flush
    flush_stmts: Vec<Vec<String>>,
    flushes: u64,
    /// When the previous batch was cut: a bucket that began before then may have rows in
    /// the database that a new first-seen set for it has to start from.
    last_cut: Ms,
    /// Closed days that got events after they closed: day start → (first, latest) arrival.
    /// Their unique counts and first/last-seen tables are recounted from the raw rows by
    /// `repair` (kept in `meta_kv` under `dirty_days` until then).
    dirty: std::collections::BTreeMap<Ms, (Ms, Ms)>,
}

impl Writer {
    pub fn new(app: Arc<App>) -> Result<Writer> {
        let conn = app.db.connect()?;
        let stages = stage_tables();
        for t in stages.iter().filter(|t| t.as_str() != IDEM_STAGE) {
            conn.execute_batch(&format!("DROP TABLE IF EXISTS main.{t};"))?;
        }
        conn.execute_batch("DELETE FROM meta_idem_stage;").ok();
        stage_reset(&conn, stages.iter().map(|s| s.as_str()))?;
        conn.set_prepared_statement_cache_capacity(512);
        let flush_stmts: Vec<Vec<String>> = DATASETS
            .iter()
            .enumerate()
            .map(|(i, ds)| {
                let mut v = Vec::new();
                if i != SESSIONS && ds.view_sql.is_none() {
                    v.push(raw_insert(ds));
                }
                v.extend(rollup::flush_sql(ds, &format!("stage_{}", ds.name), app.off, true));
                v
            })
            .collect();
        let flagger = Flagger::new(app.off, EVENTS, ev::VISITOR);
        let prop_flagger = Flagger::new(app.off, EVENT_PROPS, 4);
        if let Some(day) = app.db.kv_get("unordered_day").and_then(|s| s.parse::<Ms>().ok()) {
            crate::query::plan::UNORDERED_DAY.of(&app).0.store(day, Ordering::SeqCst);
        }
        let dirty = app.db.kv_get(DIRTY_DAYS).and_then(|s| serde_json::from_str::<Vec<Ms>>(&s).ok()).unwrap_or_default().into_iter().map(|d| (d, (0, 0))).collect();
        // Late rows wait in the delta tables until the rollup job folds them in, and which
        // datasets have some is only known in memory: a previous run may have stopped (or
        // died) between writing them and folding them. Look once at every dataset.
        Ok(Writer { app, conn, flagger, prop_flagger, late: [true; NDS], late_from: [Ms::MAX; NDS], last_session_sync: 0, last_idem_sweep: std::time::Instant::now(), retry: None, profile: AHashMap::new(), flush_stmts, flushes: 0, last_cut: crate::app::now_ms(), dirty })
    }

    /// Startup, before the writer thread runs: put back what a previous run had in memory.
    /// Open sessions come from the sessions table, the first-seen sets from today's events,
    /// and whatever the journal holds beyond the database is applied — once: the database
    /// records the journal position in the same transaction as the rows.
    pub fn recover(&mut self) -> Result<()> {
        let app = self.app.clone();
        let now = crate::app::now_ms();
        let recs = app.journal.take_replay();
        let applied = app.journal.applied0;
        if app.db.kv_get(REBUILD_PENDING).as_deref() == Some("1") {
            // the rollup layout changed, or a rebuild was asked for, and it did not get to the end
            tracing::warn!("a rebuild of the rollups did not finish: starting it again");
            app.rebuild_requested.store(true, Ordering::SeqCst);
            app.rebuilding.store(true, Ordering::SeqCst);
        }
        if app.db.kv_get("erase_pending").as_deref() == Some("1") {
            // the server died in the middle of an erasure: the raw rows are right, the rollups may not be
            tracing::warn!("an erasure was interrupted: rebuilding the rollups from the raw rows");
            app.rebuild_requested.store(true, Ordering::SeqCst);
            app.rebuilding.store(true, Ordering::SeqCst);
            app.db.kv_set("erase_pending", "0").ok();
        }
        // what was already stored under an idempotency key or a beacon id: from the table,
        // and (below) from the journal records the table does not cover yet
        {
            let known = crate::db::run(&self.conn, &format!("SELECT k, exp, n FROM meta_idem WHERE exp > {now}"))?;
            let mut idem = app.protect.idem.lock();
            for r in &known.rows {
                idem.put(r[0].as_i64().unwrap_or(0) as u64, 0, r[1].as_i64().unwrap_or(0), r[2].as_i64().unwrap_or(0) as u32, now);
            }
        }
        let oldest = recs.iter().filter(|r| r.ds == EVENTS).flat_map(|r| r.rows.iter().map(|x| x.ts)).min().unwrap_or(now).min(now);
        // (in a cluster the records come later, from the replicated log: they can go back to
        // when this node was last running)
        let oldest = match &app.cluster {
            Some(_) => crate::db::scalar_i64(&self.conn, &format!("SELECT coalesce(max(ts), {now}) FROM events WHERE ts <= {now}"))?.min(oldest),
            None => oldest,
        };
        // sessions that could still take an event: now, or when the oldest journaled event arrived
        let since = oldest - SESSION_GAP - 5 * MIN;
        let ds = &DATASETS[SESSIONS];
        let cols: Vec<&str> = ds.fields.iter().map(|f| f.name).collect();
        let open = crate::db::run(&self.conn, &format!("SELECT ts, {} FROM sessions WHERE ts >= {} AND end_ts >= {since}", cols.join(", "), since - 2 * DAY))?;
        let sessions = app.sessions.lock().restore(open.rows.into_iter().map(|r| table_row(ds, r)).collect());
        let day0 = floor_to(now, DAY, app.off);
        let primed = self.replay_today(floor_to(oldest, DAY, app.off).clamp(day0 - DAY, day0), false)?;
        if primed > 0 || sessions > 0 {
            tracing::info!("restored {sessions} open sessions; primed unique-visitor state from {primed} recent events");
        }
        let (mut records, mut rows, mut resessioned) = (0, 0, 0);
        for rec in recs {
            if rec.lsn > applied {
                records += 1;
                rows += rec.rows.len();
                {
                    let mut idem = app.protect.idem.lock();
                    for (k, exp, n) in &rec.extra.keys {
                        idem.put(*k, 0, *exp, *n, now);
                    }
                }
                app.accept(rec.ds, rec.rows, Some(0), rec.extra);
            } else if rec.ds == EVENTS {
                // already stored, but the stored session state is older: count them in again
                let mut sess = app.sessions.lock();
                for mut r in rec.rows {
                    resessioned += 1;
                    sess.touch(&mut r, now);
                }
            }
        }
        if records > 0 || resessioned > 0 {
            self.last_session_sync = 0;
            self.flush()?;
            tracing::info!("journal replay: {rows} rows in {records} records were acknowledged but not yet in the database and are now; {resessioned} events re-applied to session state");
        }
        if records > 0 || resessioned > 0 {
            app.journal.replayed.fetch_max(app.journal.enqueued(), Ordering::SeqCst);
        }
        // fold in late rows (replayed just now, or stranded by the previous run) before the first question is answered
        self.advance(false)?;
        Ok(())
    }

    /// Load today's events into the seen-sets (after a restart), or — with
    /// `write` — also rebuild today's rollup deltas from them.
    pub fn replay_today(&mut self, from: Ms, write: bool) -> Result<usize> {
        let n = self.replay(EVENTS, from, write)?;
        self.replay(EVENT_PROPS, from, write)?;
        Ok(n)
    }

    pub(crate) fn replay(&mut self, ds_idx: usize, from: Ms, write: bool) -> Result<usize> {
        let ds = &DATASETS[ds_idx];
        let now = crate::app::now_ms();
        let mut n = 0;
        let mut t = from;
        while t <= now {
            let rows = load_rows(&self.conn, ds, t, t + HOUR)?;
            t += HOUR;
            if rows.is_empty() {
                continue;
            }
            n += rows.len();
            // (only the sets a late row could still need are kept while reading a whole day back)
            self.flagger.trim(now);
            self.prop_flagger.trim(now);
            let mut staged = Vec::with_capacity(if write { rows.len() } else { 0 });
            for row in rows {
                let m = if ds_idx == EVENTS { self.flagger.masks(&row) } else { self.prop_flagger.masks(&row) };
                if write {
                    let mut vals = row.values();
                    vals.extend(m.iter().map(|x| DV::BigInt(*x)));
                    staged.push(vals);
                }
            }
            if write {
                let stage = format!("stage_{}", ds.name);
                append(&self.conn, &stage, &staged)?;
                self.conn.execute_batch("BEGIN TRANSACTION;")?;
                for sql in rollup::flush_sql(ds, &stage, self.app.off, true) {
                    self.conn.execute_batch(&sql)?;
                }
                self.conn.execute_batch("COMMIT;")?;
                stage_reset(&self.conn, std::iter::once(stage.as_str()))?;
            }
        }
        Ok(n)
    }

    /// Rebuild every rollup from the raw tables.
    pub fn rebuild(&mut self) -> Result<()> {
        let off = self.app.off;
        let now = crate::app::now_ms();
        let day0 = floor_to(now, DAY, off);
        let t0 = std::time::Instant::now();
        // Not one transaction (see `rollup::rebuild_history`): if this does not get to the
        // end — a crash, a full disk — the next start does it again.
        self.app.db.kv_set(REBUILD_PENDING, "1")?;
        rollup::rebuild_history(&self.conn, day0, off, &|what| tracing::info!("rebuilding {what}"))?;
        let n = self.rebuild_today(day0)?;
        self.conn.execute_batch("CHECKPOINT;")?;
        self.app.db.kv_set(REBUILD_PENDING, "0")?;
        self.app.bump_all();
        tracing::info!("rollups rebuilt in {:.1}s ({n} of today's events replayed)", t0.elapsed().as_secs_f64());
        Ok(())
    }

    /// The open day's rollups from its raw rows (the level tables at or after `day0` and
    /// the delta tables are empty when this is called): everything but events straight
    /// from the table, events through the ingest path so they get their first-seen flags.
    fn rebuild_today(&mut self, day0: Ms) -> Result<usize> {
        let off = self.app.off;
        self.conn.execute_batch("BEGIN TRANSACTION;")?;
        let today = (|| -> Result<()> {
            for (i, ds) in DATASETS.iter().enumerate() {
                if i != EVENTS && i != EVENT_PROPS {
                    for sql in rollup::flush_sql(ds, &format!("(SELECT * FROM {} WHERE ts >= {day0})", ds.name), off, false) {
                        self.conn.execute_batch(&sql)?;
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = today {
            self.conn.execute_batch("ROLLBACK;").ok();
            return Err(e);
        }
        self.conn.execute_batch("COMMIT;")?;
        *self.app.wm.write() = [day0; 4];
        self.flagger = Flagger::new(off, EVENTS, ev::VISITOR);
        self.prop_flagger = Flagger::new(off, EVENT_PROPS, 4);
        let n = self.replay_today(day0, true)?;
        self.advance(true)?;
        Ok(n)
    }

    /// Rebuild the rollups of some days from the raw rows: `spans` = (dataset, first ts,
    /// last ts) of rows that were written into the raw tables behind the writer's back (a
    /// project import). Closed days are recounted one at a time (`rollup::rebuild_range`),
    /// the open day like a full rebuild does it. Call after `recover` (nothing waits in
    /// the delta tables, the watermarks are current). `rebuild_pending` is set while this
    /// runs: if it does not get to the end, the next start rebuilds everything.
    pub fn rebuild_days(&mut self, spans: &[(usize, Ms, Ms)]) -> Result<()> {
        let off = self.app.off;
        let day0 = floor_to(crate::app::now_ms(), DAY, off);
        let t0 = std::time::Instant::now();
        self.app.db.kv_set(REBUILD_PENDING, "1")?;
        let mut days = 0;
        for &(ds_idx, lo, hi) in spans {
            let ds = &DATASETS[ds_idx];
            let mut day = floor_to(lo, DAY, off);
            while day <= hi && day < day0 {
                self.conn.execute_batch("BEGIN TRANSACTION;")?;
                if let Err(e) = rollup::rebuild_range(&self.conn, ds, day, day + DAY, off) {
                    self.conn.execute_batch("ROLLBACK;").ok();
                    return Err(e);
                }
                self.conn.execute_batch("COMMIT;")?;
                days += 1;
                day += DAY;
            }
        }
        if spans.iter().any(|s| s.2 >= day0) {
            self.conn.execute_batch("BEGIN TRANSACTION;")?;
            let cleared = DATASETS.iter().try_for_each(|ds| rollup::clear_from(&self.conn, ds, day0));
            if let Err(e) = cleared {
                self.conn.execute_batch("ROLLBACK;").ok();
                return Err(e);
            }
            self.conn.execute_batch("COMMIT;")?;
            *self.app.wm.write() = [day0; 4];
            self.conn.execute_batch(&format!("DELETE FROM meta_kv WHERE k = 'wm'; INSERT INTO meta_kv VALUES ('wm', '{}');", serde_json::to_string(&vec![day0; 4]).unwrap()))?;
            self.flagger = Flagger::new(off, EVENTS, ev::VISITOR);
            self.prop_flagger = Flagger::new(off, EVENT_PROPS, 4);
            self.rebuild_today(day0)?;
        }
        self.conn.execute_batch("CHECKPOINT;")?;
        self.app.db.kv_set(REBUILD_PENDING, "0")?;
        self.app.bump_all();
        tracing::info!("rollups of {days} dataset-day(s) rebuilt in {:.1}s", t0.elapsed().as_secs_f64());
        Ok(())
    }

    pub(crate) fn advance(&mut self, force_late: bool) -> Result<()> {
        let now = crate::app::now_ms();
        let old = *self.app.wm.read();
        let target = rollup::target_wm(now, self.app.off);
        let mut new = old;
        for l in 0..4 {
            new[l] = old[l].max(target[l]);
        }
        let any_late = force_late || self.late.iter().any(|x| *x);
        if new == old && !any_late {
            return Ok(());
        }
        let late = self.late;
        self.conn.execute_batch("BEGIN TRANSACTION;")?;
        let res = rollup::advance(&self.conn, &old, &new, self.app.off, &|name| force_late || late[DATASETS.iter().position(|d| d.name == name).unwrap()]);
        if let Err(e) = res {
            self.conn.execute_batch("ROLLBACK;").ok();
            return Err(e);
        }
        {
            // readers plan against the watermarks; switch them and the data together
            let mut wm = self.app.wm.write();
            self.conn.execute_batch("COMMIT;")?;
            *wm = new;
        }
        // Late rows only show in answers from here on. An answer worked out between their
        // flush and this commit missed them: make sure none of those is kept.
        for i in 0..NDS {
            if self.late[i] || self.late_from[i] != Ms::MAX {
                if self.late_from[i] != Ms::MAX {
                    self.app.cache.invalidate_from(DATASETS[i].name, self.late_from[i]);
                }
                self.app.versions[i].fetch_add(1, Ordering::SeqCst);
            }
        }
        self.late_from = [Ms::MAX; NDS];
        self.late = [false; NDS];
        if new[L_DAY] > old[L_DAY] {
            self.exclude_wide_props(old[L_DAY]).ok();
            self.expire(new[L_DAY]);
        }
        Ok(())
    }

    fn dirty_json(&self) -> String {
        serde_json::to_string(&self.dirty.keys().collect::<Vec<_>>()).unwrap_or_else(|_| "[]".into())
    }

    /// Events that arrive for a day that is already over (an import, a backlog after an
    /// outage, a beacon retried across midnight) cannot be counted the way live ones are:
    /// the in-memory first-seen sets of that day are gone, and its first/last-seen tables
    /// were written when it closed. So the day is recounted — every level of every events
    /// rollup, straight from the raw rows, exactly what a rebuild does for it — once no
    /// late event has arrived for it for half a minute (at the latest ten minutes after the
    /// first). One day per call, between two flushes; until then its unique-visitor counts
    /// are a first guess (see `prepare`) and its first/last-seen tables lack the late
    /// visitors (counts and sums are exact at once: those add up).
    pub(crate) fn repair(&mut self) -> Result<bool> {
        if self.dirty.is_empty() || self.late[EVENTS] || self.late[EVENT_PROPS] {
            // (late rows are folded into the level tables first: the recount replaces them)
            return Ok(false);
        }
        let now = crate::app::now_ms();
        let closed = self.app.wm.read()[L_DAY];
        let due = self.dirty.iter().find(|(d, (first, last))| **d + DAY <= closed && (now - *last >= REPAIR_QUIET || now - *first >= REPAIR_MAX_WAIT)).map(|(d, _)| *d);
        let Some(day) = due else { return Ok(false) };
        // raw rows past their retention are gone (or about to be): nothing to recount from
        let kept = self.app.protect.retention_days("events").map(|n| day >= closed - n.max(1) * DAY).unwrap_or(true);
        let t0 = std::time::Instant::now();
        let before = self.dirty.remove(&day);
        let off = self.app.off;
        self.conn.execute_batch("BEGIN TRANSACTION;")?;
        let res = (|| -> Result<()> {
            if kept {
                rollup::rebuild_range(&self.conn, &DATASETS[EVENTS], day, day + DAY, off)?;
                rollup::rebuild_range(&self.conn, &DATASETS[EVENT_PROPS], day, day + DAY, off)?;
            }
            self.conn.execute_batch(&format!("DELETE FROM meta_kv WHERE k = '{DIRTY_DAYS}'; INSERT INTO meta_kv VALUES ('{DIRTY_DAYS}', '{}'); COMMIT;", self.dirty_json()))?;
            Ok(())
        })();
        if let Err(e) = res {
            self.conn.execute_batch("ROLLBACK;").ok();
            if let Some(b) = before {
                self.dirty.insert(day, b);
            }
            return Err(e);
        }
        for i in [EVENTS, EVENT_PROPS] {
            self.app.cache.invalidate_from(DATASETS[i].name, day);
            self.app.versions[i].fetch_add(1, Ordering::SeqCst);
            self.app.bump(i);
        }
        WSTATS.repairs.fetch_add(1, Ordering::Relaxed);
        WSTATS.repair_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
        tracing::info!("recounted the unique visitors of a closed day that got late events ({:.1}s; {} more waiting)", t0.elapsed().as_secs_f64(), self.dirty.len());
        Ok(true)
    }

    /// Delete raw rows past their dataset's retention (settings `retention`, by default
    /// `FEATHERSTAT_RAW_RETENTION_DAYS` for all). Raw rows expire by whole home-timezone
    /// days; the rollups built from them stay. Runs when a day closes, and on request.
    pub(crate) fn expire(&mut self, day_wm: Ms) -> J {
        let mut report = serde_json::Map::new();
        let mut any = false;
        for ds in DATASETS.iter().filter(|d| d.view_sql.is_none()) {
            let Some(days) = self.app.protect.retention_days(ds.name) else { continue };
            let cutoff = day_wm - days.max(1) * DAY;
            let res = (|| -> Result<i64> {
                let n = crate::db::scalar_i64(&self.conn, &format!("SELECT count(*) FROM {} WHERE ts < {cutoff}", ds.name))?;
                if n > 0 {
                    self.conn.execute_batch(&format!("DELETE FROM {} WHERE ts < {cutoff};", ds.name))?;
                }
                Ok(n)
            })();
            match res {
                Ok(n) => {
                    any |= n > 0;
                    report.insert(ds.name.to_string(), serde_json::json!({"days": days, "cutoff": cutoff, "deleted": n}));
                }
                Err(e) => {
                    tracing::error!("expiring old {} rows failed: {e}", ds.name);
                    report.insert(ds.name.to_string(), serde_json::json!({"days": days, "cutoff": cutoff, "error": e.to_string()}));
                }
            }
        }
        if any {
            self.app.bump_all();
            // hand the freed blocks back to the file's free list (and, when they are at its end, to the disk)
            self.conn.execute_batch("CHECKPOINT;").ok();
        }
        let out = serde_json::json!({"at": crate::app::now_ms(), "datasets": report});
        *self.app.protect.retention_status.lock() = out.clone();
        out
    }

    /// A property with tens of thousands of distinct values a day is an identifier, not a
    /// dimension: rolling it up would store about as much as the raw rows. Stop, and let
    /// questions about it read the raw rows instead.
    fn exclude_wide_props(&mut self, since: Ms) -> Result<()> {
        let r = &DATASETS[EVENT_PROPS].rollups[0];
        let t = crate::db::run(&self.conn, &format!("SELECT pkey FROM {} WHERE bucket >= {since} GROUP BY pkey, bucket HAVING count(*) > 50000", r.table(&DATASETS[EVENT_PROPS], L_DAY)))?;
        if t.rows.is_empty() {
            return Ok(());
        }
        let mut set = crate::query::plan::PROPS_EXCLUDED.of(&self.app).write();
        for row in &t.rows {
            set.insert(row[0].key());
        }
        let list: Vec<&String> = set.iter().collect();
        self.app.db.kv_set("props_excluded", &serde_json::to_string(&list)?)?;
        Ok(())
    }

    /// Cut a batch: everything buffered, the journal position it corresponds to and (every
    /// two seconds) the session changes, taken at one instant. None = nothing to write.
    fn prepare(&mut self) -> Option<Prepared> {
        let app = self.app.clone();
        let now = crate::app::now_ms();
        self.flagger.sweep(now);
        self.prop_flagger.sweep(now);
        let due = now - self.last_session_sync >= 2000;
        let (mut batch, lsn, sess_lsn, sync, pending): (Vec<Vec<Row>>, u64, u64, Option<SessionSync>, crate::protect::Pending) = {
            let mut sess = app.sessions.lock();
            let mut b = app.buffers.lock();
            let batch = b.iter_mut().map(std::mem::take).collect();
            app.journal.backlog.store(0, Ordering::Relaxed);
            let pending = std::mem::take(&mut *app.protect.pending.lock());
            let lsn = app.journal.enqueued();
            // Just after a start the rows can be ahead of the session state: the cluster's log
            // is still counting events the database has into the sessions again.
            let counted = app.journal.replayed.load(Ordering::SeqCst);
            let sess_lsn = if app.cluster.is_some() && counted < app.journal.applied0 { counted } else { lsn };
            (batch, lsn, sess_lsn, if due { Some(sess.sync(now)) } else { None }, pending)
        };
        if due {
            self.last_session_sync = now;
        }
        let total: usize = batch.iter().map(|b| b.len()).sum();
        let has_sessions = sync.as_ref().map(|s| !s.deltas.is_empty()).unwrap_or(false);
        // (a sync with nothing to say still moves the recorded session position up to the rows')
        if total == 0 && !has_sessions && !(due && app.journal.settled() < sess_lsn) && pending.keys.is_empty() && pending.bridge.is_none() {
            return None;
        }
        let mut p = Prepared { staged: Vec::new(), touched: [false; NDS], session_ids: Vec::new(), total, lsn, synced: due.then_some(sess_lsn), bridge: pending.bridge, idem: !pending.keys.is_empty(), dirty: None, unordered: None };
        if p.idem {
            p.staged.push((IDEM_STAGE.into(), pending.keys.iter().map(|(k, exp, n)| vec![DV::BigInt(*k as i64), DV::BigInt(*exp), DV::Int(*n as i32)]).collect()));
        }
        let (wm0, closed) = {
            let wm = app.wm.read();
            (wm[0], wm[L_DAY])
        };
        let mut dirty_changed = false;
        let mut unordered: Option<Ms> = None;
        for (i, rows) in batch.iter_mut().enumerate() {
            if rows.is_empty() {
                continue;
            }
            p.touched[i] = true;
            let min_ts = rows.iter().map(|r| r.ts).min().unwrap();
            if min_ts < wm0 {
                self.late[i] = true;
                self.late_from[i] = self.late_from[i].min(min_ts);
            }
            if min_ts < now - crate::query::cache::FINAL_AFTER {
                app.cache.invalidate_from(DATASETS[i].name, min_ts);
                self.late_from[i] = self.late_from[i].min(min_ts);
            }
            let table = format!("stage_{}", DATASETS[i].name);
            let staged: Vec<Vec<DV>> = if i == EVENTS || i == EVENT_PROPS {
                // flags depend on arrival order within a visitor; keep time order for backfills
                rows.sort_by_key(|r| r.ts);
                let flagger = if i == EVENTS { &mut self.flagger } else { &mut self.prop_flagger };
                let (conn, last_cut, off) = (&self.conn, self.last_cut, app.off);
                let dirty = &mut self.dirty;
                // stored rows last read to start a first-seen set: (from, to, rows in time order)
                let mut read: Option<(Ms, Ms, Vec<Row>)> = None;
                rows.iter()
                    .map(|r| {
                        let m = if r.ts < closed {
                            // A day that is over cannot be counted exactly row by row: it is
                            // recounted from its raw rows once the late ones are in (`repair`).
                            // Until then the flags are a first guess — right for visitors the
                            // day has not seen, one too many for those it has.
                            let e = dirty.entry(floor_to(r.ts, DAY, off)).or_insert_with(|| {
                                dirty_changed = true;
                                (now, now)
                            });
                            e.1 = now;
                            if e.0 == 0 {
                                e.0 = now;
                            }
                            flagger.masks(r)
                        } else {
                            if r.ts < wm0 {
                                let day = floor_to(r.ts, DAY, off);
                                if crate::query::plan::UNORDERED_DAY.of(&self.app).0.swap(day, Ordering::SeqCst) != day {
                                    unordered = Some(day);
                                }
                            }
                            // a bucket of an open day whose set was let go (or never made by
                            // this process): start it from what is stored for that bucket
                            // (coarsest first: the rows read for an hour also start its
                            // quarter-hours and minutes)
                            let missing = flagger.missing(r.ts);
                            for l in (0..4).rev() {
                                let Some(bucket) = missing[l] else { continue };
                                let end = bucket + LEVELS[l];
                                if bucket >= last_cut {
                                    flagger.prime(l, bucket, &[]);
                                    continue;
                                }
                                if !matches!(&read, Some((a, b, _)) if *a <= bucket && end <= *b) {
                                    read = Some((bucket, end, load_rows(conn, &DATASETS[i], bucket, end).unwrap_or_default()));
                                }
                                let rows = &read.as_ref().unwrap().2;
                                let (x, y) = (rows.partition_point(|s| s.ts < bucket), rows.partition_point(|s| s.ts < end));
                                flagger.prime(l, bucket, &rows[x..y]);
                            }
                            flagger.masks(r)
                        };
                        let mut v = r.values();
                        v.extend(m.iter().map(|x| DV::BigInt(*x)));
                        v
                    })
                    .collect()
            } else {
                rows.iter().map(|r| r.values()).collect()
            };
            *rows = Vec::new();
            p.staged.push((table, staged));
        }
        if let Some(s) = sync {
            if !s.deltas.is_empty() {
                p.touched[SESSIONS] = true;
                let min_ts = s.deltas.iter().map(|(r, _)| r.ts).min().unwrap();
                if min_ts < wm0 {
                    self.late[SESSIONS] = true;
                    self.late_from[SESSIONS] = self.late_from[SESSIONS].min(min_ts);
                }
                if min_ts < now - crate::query::cache::FINAL_AFTER {
                    app.cache.invalidate_from("sessions", min_ts);
                    self.late_from[SESSIONS] = self.late_from[SESSIONS].min(min_ts);
                }
                p.staged.push((
                    "stage_sessions".into(),
                    s.deltas
                        .iter()
                        .map(|(r, n)| {
                            let mut v = r.values();
                            v.push(DV::BigInt(*n));
                            v
                        })
                        .collect(),
                ));
                p.staged.push(("stage_sstate".into(), s.states.iter().map(|r| r.values()).collect()));
                p.session_ids = s.ids;
            }
        }
        if dirty_changed {
            p.dirty = Some(self.dirty_json());
        }
        p.unordered = unordered;
        self.last_cut = now;
        Some(p)
    }

    /// Raw rows, rollup deltas and the journal position, in one transaction.
    fn commit(&mut self, p: &Prepared) -> Result<()> {
        let res = (|| -> Result<()> {
            let t0 = std::time::Instant::now();
            for (table, rows) in &p.staged {
                append(&self.conn, table, rows)?;
            }
            WSTATS.stage_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
            let t0 = std::time::Instant::now();
            // The statements of a flush are the same every time (which ones depends only on
            // the datasets touched), so they are prepared once and kept: planning a hundred
            // small statements used to cost more than running them. `Some` = text that
            // changes from flush to flush and is run as it is.
            let mut stmts: Vec<(&str, Option<String>)> = Vec::with_capacity(128);
            for i in 0..NDS {
                if !p.touched[i] {
                    continue;
                }
                if i == SESSIONS {
                    let ids: Vec<String> = p.session_ids.iter().map(|x| x.to_string()).collect();
                    stmts.push(("", Some(format!("DELETE FROM sessions WHERE session_id IN ({})", ids.join(",")))));
                    stmts.push(("INSERT INTO sessions SELECT * FROM stage_sstate", None));
                }
                for s in &self.flush_stmts[i] {
                    stmts.push((s.as_str(), None));
                }
            }
            // the idempotency keys and a stream reader's position are stored with the rows
            // they belong to: a crash cannot keep one without the other
            if p.idem {
                stmts.push(("INSERT INTO meta_idem SELECT * FROM stage_idem", None));
            }
            if let Some((k, v)) = &p.bridge {
                let (k, v) = (crate::db::quote(k), crate::db::quote(v));
                stmts.push(("", Some(format!("DELETE FROM meta_kv WHERE k = {k}"))));
                stmts.push(("", Some(format!("INSERT INTO meta_kv VALUES ({k}, {v})"))));
            }
            if let Some(day) = p.unordered {
                stmts.push(("", Some("DELETE FROM meta_kv WHERE k = 'unordered_day'".into())));
                stmts.push(("", Some(format!("INSERT INTO meta_kv VALUES ('unordered_day', '{day}')"))));
            }
            if let Some(days) = &p.dirty {
                stmts.push(("", Some(format!("DELETE FROM meta_kv WHERE k = '{DIRTY_DAYS}'"))));
                stmts.push(("", Some(format!("INSERT INTO meta_kv VALUES ('{DIRTY_DAYS}', '{days}')"))));
            }
            // exactly-once: a replay after a crash starts after this position
            stmts.push(("", Some(format!("UPDATE meta_kv SET v = '{}' WHERE k = 'journal_applied'", p.lsn))));
            if let Some(at) = p.synced {
                stmts.push(("", Some(format!("UPDATE meta_kv SET v = '{}' WHERE k = 'journal_sess'", at))));
            }
            self.conn.execute_batch("BEGIN TRANSACTION;")?;
            for (fixed, dynamic) in &stmts {
                let t = std::time::Instant::now();
                match dynamic {
                    Some(sql) => self.conn.execute_batch(sql)?,
                    None => {
                        self.conn.prepare_cached(fixed)?.execute([])?;
                    }
                }
                if *PROFILE {
                    let words: Vec<&str> = dynamic.as_deref().unwrap_or(fixed).split_whitespace().take(3).collect();
                    let e = self.profile.entry(words.join(" ")).or_default();
                    e.0 += t.elapsed().as_micros() as u64;
                    e.1 += 1;
                }
            }
            let t = std::time::Instant::now();
            self.conn.execute_batch("COMMIT;")?;
            if *PROFILE {
                let e = self.profile.entry("COMMIT".into()).or_default();
                e.0 += t.elapsed().as_micros() as u64;
                e.1 += 1;
            }
            WSTATS.sql_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
            Ok(())
        })();
        if res.is_err() {
            self.conn.execute_batch("ROLLBACK;").ok();
        }
        // Staged rows are gone either way: a failed batch is staged again when it is retried.
        // Emptying with DELETE keeps the prepared statements valid; the deleted rows are
        // really let go of by making the tables anew now and then (and after a failure).
        let t0 = std::time::Instant::now();
        self.flushes += 1;
        if res.is_err() || self.flushes % 256 == 0 {
            stage_reset(&self.conn, stage_tables().iter().map(|s| s.as_str())).ok();
        } else {
            for (t, _) in &p.staged {
                let done = self.conn.prepare_cached(&format!("DELETE FROM {t}")).and_then(|mut s| s.execute([]));
                if done.is_err() {
                    stage_reset(&self.conn, std::iter::once(t.as_str())).ok();
                }
            }
        }
        WSTATS.stage_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
        res
    }

    pub(crate) fn flush(&mut self) -> Result<usize> {
        let app = self.app.clone();
        let t_flush = std::time::Instant::now();
        let (p, failing_since) = match self.retry.take() {
            Some((p, since)) => (p, Some(since)),
            None => match self.prepare() {
                Some(p) => (p, None),
                None => return Ok(0),
            },
        };
        WSTATS.prepare_us.fetch_add(t_flush.elapsed().as_micros() as u64, Ordering::Relaxed);
        let t_wait = std::time::Instant::now();
        // The journal must hold these rows before the database does: after a crash the
        // session state is rebuilt from journal records the database already has.
        let there = app.journal.wait_blocking(p.lsn, std::time::Duration::from_secs(2));
        if !there && app.cluster.is_some() {
            // In a cluster that is a hard rule: what the majority does not have must not be
            // in this node's database either.
            self.retry = Some((p, std::time::Instant::now()));
            anyhow::bail!("waiting for a majority of the nodes");
        }
        WSTATS.wait_us.fetch_add(t_wait.elapsed().as_micros() as u64, Ordering::Relaxed);
        if let Err(e) = self.commit(&p) {
            let since = failing_since.unwrap_or_else(std::time::Instant::now);
            // Keep the batch and try again (a full disk comes back). A batch that still fails
            // after five minutes while the journal is healthy is the batch's fault: let it go
            // rather than stop taking data for good.
            if since.elapsed().as_secs() < 300 || app.journal.refusing().is_some() {
                self.retry = Some((p, since));
                return Err(e);
            }
            if let Some(c) = &app.cluster {
                // (the log has the rows; going on without them would leave this node different)
                c.restart("the database could not be written for five minutes");
            }
            tracing::error!("giving up on a batch of {} rows after five minutes of failed writes; run `featherstat rebuild` once the cause is fixed", p.total);
            return Err(e);
        }
        app.journal.committed(p.lsn, p.synced);
        for (i, t) in p.touched.iter().enumerate() {
            if *t {
                app.versions[i].fetch_add(1, Ordering::SeqCst);
            }
        }
        if p.touched[EVENTS] {
            app.versions[EVENT_PROPS].fetch_add(1, Ordering::SeqCst);
        }
        app.ingested.fetch_add(p.total as u64, Ordering::Relaxed);
        let us = t_flush.elapsed().as_micros() as u64;
        let w = &*WSTATS;
        w.flushes.fetch_add(1, Ordering::Relaxed);
        w.rows.fetch_add(p.total as u64, Ordering::Relaxed);
        w.last_rows.store(p.total as u64, Ordering::Relaxed);
        w.last_flush_us.store(us, Ordering::Relaxed);
        w.max_flush_us.fetch_max(us, Ordering::Relaxed);
        w.seen.store((self.flagger.entries() + self.prop_flagger.entries()) as u64, Ordering::Relaxed);
        w.sessions.store(app.sessions.lock().open() as u64, Ordering::Relaxed);
        if *PROFILE && w.flushes.load(Ordering::Relaxed) % 20 == 0 {
            let mut v: Vec<(String, (u64, u64))> = self.profile.drain().collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1 .0));
            let total: u64 = v.iter().map(|x| x.1 .0).sum();
            let top: Vec<String> = v.iter().take(40).map(|(k, (us, n))| format!("{:>8.1} ms {n:>4}x {k}", *us as f64 / 1000.0)).collect();
            tracing::info!("writer profile, last 20 flushes: {:.1} ms in statements\n{}", total as f64 / 1000.0, top.join("\n"));
        }
        Ok(p.total)
    }

    /// CHECKPOINT, and let go of the journal the database no longer needs.
    pub(crate) fn checkpoint(&mut self) {
        let settled = self.app.journal.settled();
        let t0 = std::time::Instant::now();
        match self.conn.execute_batch("CHECKPOINT;") {
            Ok(()) => self.app.journal.release(settled),
            Err(e) => tracing::debug!("checkpoint skipped: {e}"),
        }
        WSTATS.checkpoints.fetch_add(1, Ordering::Relaxed);
        WSTATS.checkpoint_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    pub fn run(mut self) {
        let mut last_checkpoint = std::time::Instant::now();
        loop {
            let t0 = std::time::Instant::now();
            if let Err(e) = self.flush() {
                tracing::error!("flush failed: {e:#}");
            }
            let t_adv = std::time::Instant::now();
            let wm_before = self.app.wm.read()[0];
            if let Err(e) = self.advance(false) {
                tracing::error!("rollup job failed: {e:#}");
            }
            if self.app.wm.read()[0] != wm_before {
                let us = t_adv.elapsed().as_micros() as u64;
                WSTATS.advances.fetch_add(1, Ordering::Relaxed);
                WSTATS.advance_us.fetch_add(us, Ordering::Relaxed);
                WSTATS.max_advance_us.fetch_max(us, Ordering::Relaxed);
            }
            if let Err(e) = self.repair() {
                tracing::error!("recounting a day after late events failed (it will be tried again): {e:#}");
            }
            if self.app.rebuild_requested.swap(false, Ordering::SeqCst) {
                self.app.rebuilding.store(true, Ordering::SeqCst);
                if let Err(e) = self.rebuild() {
                    tracing::error!("rebuild failed: {e:#}");
                }
                self.app.rebuilding.store(false, Ordering::SeqCst);
            }
            // erasures and on-demand retention runs: between two flushes, like a backup
            let jobs = std::mem::take(&mut *self.app.protect.jobs.lock());
            for job in jobs {
                match job {
                    crate::protect::Job::Erase(req, reply) => {
                        let res = crate::privacy::erase(&mut self, &req).map_err(|e| format!("{e:#}"));
                        if let Err(e) = &res {
                            tracing::error!("erasure failed: {e}");
                        }
                        reply.send(res).ok();
                    }
                    crate::protect::Job::Settle(copy, reply) => {
                        self.last_session_sync = 0;
                        let res = self.flush().and_then(|_| crate::backup::settle(&self.app, &self.conn, copy.as_deref()));
                        last_checkpoint = std::time::Instant::now();
                        reply.send(res.map(|_| ()).map_err(|e| format!("{e:#}"))).ok();
                    }
                    crate::protect::Job::Retention(reply) => {
                        let wm = self.app.wm.read()[L_DAY];
                        reply.send(Ok(self.expire(wm))).ok();
                    }
                }
            }
            if self.last_idem_sweep.elapsed().as_secs() >= 60 {
                self.last_idem_sweep = std::time::Instant::now();
                let now = crate::app::now_ms();
                // within a minute of the home-timezone midnight the salt file is overwritten,
                // whether or not a visitor has shown up yet: yesterday's salt is gone
                self.app.salt(now);
                self.app.protect.idem.lock().sweep(now);
                if let Err(e) = self.conn.execute_batch(&format!("DELETE FROM meta_idem WHERE exp <= {now};")) {
                    tracing::debug!("pruning idempotency keys: {e}");
                }
            }
            if self.app.backup.due() {
                // the copy should hold the session state that goes with its rows
                self.last_session_sync = 0;
                if let Err(e) = self.flush() {
                    tracing::error!("flush failed: {e:#}");
                }
                crate::backup::run(&self.app, &self.conn);
                last_checkpoint = std::time::Instant::now();
            }
            let since = last_checkpoint.elapsed().as_secs();
            if since > 300 || (since >= 10 && self.app.journal.disk_bytes() > JOURNAL_CHECKPOINT_BYTES) {
                self.checkpoint();
                last_checkpoint = std::time::Instant::now();
            }
            if self.app.shutdown.load(Ordering::SeqCst) {
                // leave the session state in the table: the next start picks the open sessions up from there
                self.last_session_sync = 0;
                if let Err(e) = self.flush() {
                    if self.app.cluster.is_some() {
                        tracing::info!("the last rows are left to the replicated log: {e:#}");
                    } else {
                        tracing::error!("final flush failed (the journal still has the rows): {e:#}");
                    }
                }
                self.checkpoint();
                self.app.stopped.store(true, Ordering::SeqCst);
                return;
            }
            let spent = t0.elapsed();
            let tick = std::time::Duration::from_millis(self.app.cfg.flush_ms);
            if spent < tick {
                std::thread::sleep(tick - spent);
            }
        }
    }
}

/// A server without a network or a disk: for tests in this and other modules.
#[cfg(test)]
pub fn test_app() -> Arc<App> {
    Arc::new(App::new(test_cfg()).unwrap())
}

#[cfg(test)]
pub fn test_cfg() -> crate::app::Config {
    crate::app::Config {
        port: 0,
        bind: "127.0.0.1".into(),
        db_path: ":memory:".into(),
        web_dir: "web/dist".into(),
        threads: 2,
        memory_mb: 512,
        flush_ms: 500,
        tz_offset_min: 0,
        ingest_token: None,
        password: None,
        raw_retention_days: None,
        dur: Default::default(),
        auth: Default::default(),
        protect: Default::default(),
        demo: false,
        invite_days: 7,
        cluster: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retried_requests_and_rows_are_stored_once() {
        let app = test_app();
        let mut w = Writer::new(app.clone()).unwrap();
        let now = crate::app::now_ms();
        let rows = |n: usize| -> Vec<Row> { (0..n).map(|i| App::log_row(&serde_json::json!({"service": "s", "message": format!("m{i}")}), now).unwrap()).collect() };
        let count = |w: &Writer, table: &str| crate::db::scalar_i64(&w.conn, &format!("SELECT count(*) FROM {table}")).unwrap();
        // a whole request under one key
        let a = app.ingest_once(LOGS, rows(2), Some(1), Vec::new(), 60_000, None);
        assert_eq!((a.stored, a.duplicates, a.replay_of), (2, 0, None));
        let b = app.ingest_once(LOGS, rows(2), Some(1), Vec::new(), 60_000, None);
        assert_eq!((b.stored, b.duplicates, b.replay_of), (0, 2, Some(2)));
        assert_eq!(b.ticket.lsn, a.ticket.lsn, "the repeat waits for the first copy's record");
        // rows with ids: within one batch, and across batches
        let c = app.ingest_once(LOGS, rows(3), None, vec![Some(10), Some(11), Some(10)], 60_000, None);
        assert_eq!((c.stored, c.duplicates), (2, 1));
        let d = app.ingest_once(LOGS, rows(3), None, vec![Some(11), None, Some(12)], 60_000, None);
        assert_eq!((d.stored, d.duplicates), (2, 1));
        // another key, another request; no key, no memory
        assert_eq!(app.ingest_once(LOGS, rows(1), Some(2), Vec::new(), 60_000, None).stored, 1);
        assert_eq!(app.ingest_once(LOGS, rows(1), None, Vec::new(), 60_000, None).stored, 1);
        assert_eq!(app.ingest_once(LOGS, rows(1), None, Vec::new(), 60_000, None).stored, 1);
        w.flush().unwrap();
        assert_eq!(count(&w, "logs"), 2 + 2 + 2 + 3);
        // the keys were committed with the rows …
        assert_eq!(count(&w, "meta_idem"), 5);
        assert_eq!(count(&w, IDEM_STAGE), 0);
        // … so a new process (nothing in memory) still knows them
        *app.protect.idem.lock() = Idem::default();
        w.recover().unwrap();
        let e = app.ingest_once(LOGS, rows(2), Some(1), Vec::new(), 60_000, None);
        assert_eq!((e.stored, e.replay_of), (0, Some(2)));
        let f = app.ingest_once(LOGS, rows(2), None, vec![Some(12), Some(13)], 60_000, None);
        assert_eq!((f.stored, f.duplicates), (1, 1));
        // a key is forgotten when its window has passed
        assert_eq!(app.ingest_once(LOGS, rows(1), Some(3), Vec::new(), -1, None).stored, 1);
        assert_eq!(app.ingest_once(LOGS, rows(1), Some(3), Vec::new(), 60_000, None).stored, 1);
        // the reader's position rides along and lands in the same commit
        let g = app.ingest_once(LOGS, rows(1), None, vec![Some(20)], 60_000, Some(("bridge:test".into(), "{\"seq\":7}".into())));
        assert_eq!(g.stored, 1);
        assert_eq!(app.db.kv_get("bridge:test"), None);
        w.flush().unwrap();
        assert_eq!(app.db.kv_get("bridge:test").as_deref(), Some("{\"seq\":7}"));
        // … and moves on even when the rows were all here already
        let h = app.ingest_once(LOGS, rows(1), None, vec![Some(20)], 60_000, Some(("bridge:test".into(), "{\"seq\":8}".into())));
        assert_eq!((h.stored, h.duplicates), (0, 1));
        app.ingest(LOGS, rows(1));
        w.flush().unwrap();
        assert_eq!(app.db.kv_get("bridge:test").as_deref(), Some("{\"seq\":8}"));
    }

    /// The flush statements are prepared once and the stage tables are made anew every
    /// 256 flushes: the statements must go on working across that, and nothing staged may
    /// be written twice or left behind.
    #[test]
    fn flushes_keep_working_across_stage_resets() {
        let app = test_app();
        let mut w = Writer::new(app.clone()).unwrap();
        let now = crate::app::now_ms();
        for i in 0..600 {
            app.ingest(LOGS, vec![App::log_row(&serde_json::json!({"service": "s", "level": if i % 3 == 0 { "error" } else { "info" }, "message": format!("m{i}")}), now).unwrap()]);
            if i % 2 == 0 {
                let mut e = app.event_from_server(&serde_json::json!({"name": "pageview", "visitor": format!("v{}", i % 7), "path": "/p", "props": {"plan": "pro"}}), now).unwrap();
                e.ts = now;
                app.ingest(EVENTS, vec![e]);
            }
            if i % 50 == 0 {
                w.last_session_sync = 0;
            }
            assert!(w.flush().unwrap() >= 1);
        }
        w.last_session_sync = 0;
        w.flush().unwrap();
        let n = |sql: &str| crate::db::scalar_i64(&w.conn, sql).unwrap();
        assert_eq!(n("SELECT count(*) FROM logs"), 600);
        assert_eq!(n("SELECT count(*) FROM events"), 300);
        assert_eq!(n("SELECT sum(cnt) FROM d_logs_lvl"), 600);
        assert_eq!(n("SELECT sum(cnt) FROM d_logs_lvl WHERE level = 'error'"), 200);
        assert_eq!(n("SELECT sum(cnt) FROM d_events_all"), 300);
        assert_eq!(n("SELECT sum(u3) FROM d_events_all"), 7, "seven visitors, each new once today");
        assert_eq!(n("SELECT sum(cnt) FROM d_event_props_kv WHERE pkey = 'plan'"), 300);
        assert_eq!(n("SELECT count(*) FROM sessions"), 7);
        assert_eq!(n("SELECT sum(cnt) FROM d_sessions_all"), 7);
        for t in stage_tables() {
            assert_eq!(n(&format!("SELECT count(*) FROM {t}")), 0, "{t}");
        }
        // the stage tables are the connection's own: none in the database file
        assert_eq!(n("SELECT count(*) FROM information_schema.tables WHERE table_catalog <> 'temp' AND table_name LIKE 'stage\\_%' ESCAPE '\\'"), 0);
    }

    #[test]
    fn rows_are_scrubbed_before_anything_else_sees_them() {
        let app = test_app();
        let mut w = Writer::new(app.clone()).unwrap();
        let now = crate::app::now_ms();
        let ev = app.event_from_server(&serde_json::json!({"name": "signup", "user_id": "Ann@Example.com", "visitor": "v", "path": "/welcome/ann@example.com", "props": {"email": "ann@example.com", "password": "x1", "plan": "pro"}}), now).unwrap();
        app.ingest(EVENTS, vec![ev]);
        w.flush().unwrap();
        let t = crate::db::run(&w.conn, "SELECT user_id, path, CAST(props AS VARCHAR) FROM events").unwrap();
        assert_eq!(t.rows[0][0].key(), crate::scrub::Scrubber::pseudonym("ann@example.com"));
        assert_eq!(t.rows[0][1].key(), "/welcome/[email]");
        assert_eq!(serde_json::from_str::<J>(&t.rows[0][2].key()).unwrap(), serde_json::json!({"email": "[email]", "plan": "pro"}));
        // the derived property rows and the session carry the cleaned values too
        let props = crate::db::run(&w.conn, "SELECT pkey, pval FROM event_props ORDER BY 1").unwrap();
        assert_eq!(props.rows.iter().map(|r| (r[0].key(), r[1].key())).collect::<Vec<_>>(), vec![("email".to_string(), "[email]".to_string()), ("plan".to_string(), "pro".to_string())]);
        w.last_session_sync = 0;
        w.flush().unwrap();
        let s = crate::db::run(&w.conn, "SELECT user_id, entry_path FROM sessions").unwrap();
        assert_eq!((s.rows[0][0].key(), s.rows[0][1].key()), (crate::scrub::Scrubber::pseudonym("ann@example.com"), "/welcome/[email]".to_string()));
    }

    #[test]
    fn payload_limits() {
        let app = test_app();
        let now = crate::app::now_ms();
        assert!(valid_name("Sign Up: step 2") && valid_name("页面") && valid_name("it's"));
        for bad in ["", " padded", "a\nb", "<script>", "a\"b", &"x".repeat(121)] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(app.event_from_server(&serde_json::json!({"name": "ok"}), now).is_ok());
        assert!(app.event_from_server(&serde_json::json!({"name": "a\u{7}b"}), now).is_err());
        assert!(app.event_from_server(&serde_json::json!({"name": "ok", "site": "s".repeat(65)}), now).is_err());
        // numbers that are not numbers, and ranges
        let r = app.event_from_server(&serde_json::json!({"name": "ok", "value": "NaN", "duration_ms": "inf", "lat": 91, "lng": -181, "scroll": 50}), now).unwrap();
        assert_eq!((r.n(ev::VALUE), r.n(ev::DURATION), r.n(ev::LAT), r.n(ev::LNG), r.n(ev::SCROLL)), (None, None, None, None, Some(50.0)));
        assert!(App::metric_row(&serde_json::json!({"name": "m", "value": "Infinity"}), now).is_err());
        // free-form objects: 64 keys, long strings cut, oversized nested values dropped
        let mut big = serde_json::Map::new();
        for i in 0..100 {
            big.insert(format!("k{i:03}"), serde_json::json!(i));
        }
        let kept: J = serde_json::from_str(&jobj(&serde_json::json!({"p": big}), "p", 100).unwrap()).unwrap();
        assert_eq!(kept.as_object().unwrap().len(), MAX_KEYS);
        let o = serde_json::json!({"p": {"long": "é".repeat(200), "": 1, "k".repeat(200): 1, "nested": {"a": "b".repeat(5000)}, "small": [1, 2], "n": 1.5, "b": true}});
        let kept: J = serde_json::from_str(&jobj(&o, "p", 100).unwrap()).unwrap();
        assert_eq!(kept["long"].as_str().unwrap().len(), 100);
        assert_eq!(kept.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), vec!["long", "small", "n", "b"]);
        // beacons: reasons
        let c = Client { ip: "1.2.3.4".into(), ua: "Mozilla/5.0 (Macintosh) Safari/605".into(), ..Default::default() };
        let b = |v: J| app.event_from_beacon(&v, &c, now).err();
        assert_eq!(b(serde_json::json!({"n": "pageview", "u": "https://x.io/"})), None);
        assert_eq!(b(serde_json::json!({"n": "pageview"})), Some(Reason::Malformed));
        assert_eq!(b(serde_json::json!([1])), Some(Reason::Malformed));
        assert_eq!(b(serde_json::json!({"n": "a\tb", "u": "https://x.io/"})), Some(Reason::BadName));
        assert_eq!(b(serde_json::json!({"n": "pageview", "u": format!("https://x.io/{}", "a".repeat(MAX_URL))})), Some(Reason::BadUrl));
        assert_eq!(b(serde_json::json!({"n": "pageview", "u": "https://x.io<script>/"})), Some(Reason::BadUrl));
        assert_eq!(b(serde_json::json!({"n": "pageview", "u": "https://x.io/", "r": "https://semalt.com/"})), Some(Reason::ReferrerSpam));
        let gpc = Client { gpc: true, ..Client { ip: c.ip.clone(), ua: c.ua.clone(), ..Default::default() } };
        assert_eq!(app.event_from_beacon(&serde_json::json!({"n": "pageview", "u": "https://x.io/"}), &gpc, now).err(), Some(Reason::OptOut));
        let dnt = Client { dnt: true, ip: c.ip.clone(), ua: c.ua.clone(), ..Default::default() };
        assert!(app.event_from_beacon(&serde_json::json!({"n": "pageview", "u": "https://x.io/"}), &dnt, now).is_ok(), "DNT is not honoured unless asked");
        let bot = Client { ip: c.ip.clone(), ua: "curl/8.1".into(), ..Default::default() };
        assert_eq!(app.event_from_beacon(&serde_json::json!({"n": "pageview", "u": "https://x.io/"}), &bot, now).err(), Some(Reason::Bot));
        // a beacon's duration and scroll are bounded, its page query never stored
        let r = app.event_from_beacon(&serde_json::json!({"n": "engage", "u": "https://x.io/cb?code=abc&utm_source=mail&email=a@b.io", "d": -5, "sc": 250, "l": "en-US<x>"}), &c, now).unwrap();
        assert_eq!((r.n(ev::DURATION), r.n(ev::SCROLL), r.s(ev::PATH), r.s(ev::UTM_SOURCE), r.s(ev::LANG)), (None, None, "/cb", "mail", ""));
    }

    #[test]
    fn field_positions_match_schema() {
        let f = &DATASETS[EVENTS].fields;
        assert_eq!(f.len(), ev::N);
        for (i, name) in [(ev::SITE, "site"), (ev::VISITOR, "visitor_id"), (ev::SESSION, "session_id"), (ev::PATH, "path"), (ev::SOURCE, "source"), (ev::COUNTRY, "country"), (ev::LANG, "lang"), (ev::LAT, "lat"), (ev::SCROLL, "scroll"), (ev::PROPS, "props")] {
            assert_eq!(f[i].name, name);
        }
        let s = &DATASETS[SESSIONS].fields;
        assert_eq!((s[0].name, s[1].name, s[20].name, s[23].name), ("session_id", "end_ts", "duration_ms", "bounce"));
        assert_eq!(DATASETS[REQUESTS].name, "requests");
        assert_eq!(DATASETS[CHECKS].fields[4].name, "latency_ms");
    }

    #[test]
    fn sessions_survive_a_restart() {
        let t0 = 1_700_000_000_000;
        let event = |ts: Ms, name: &str| {
            let mut r = empty_row(EVENTS, ts);
            r.set_s(ev::SITE, "s");
            r.set_s(ev::NAME, name);
            r.set_s(ev::PATH, "/p");
            r.set_s(ev::SOURCE, "Google");
            r.v[ev::VISITOR] = Val::I(9);
            r
        };
        let mut before = Sessionizer::default();
        let (mut e1, mut e2) = (event(t0, "pageview"), event(t0 + 1000, "click"));
        before.touch(&mut e1, t0);
        before.touch(&mut e2, t0);
        let stored = before.sync(t0 + 2000).states;
        // a new process: only what the sessions table holds
        let mut after = Sessionizer::default();
        assert_eq!(after.restore(stored.clone()), 1);
        assert!(after.sync(t0 + 3000).deltas.is_empty(), "a restored session is not a change");
        let mut e3 = event(t0 + 60_000, "pageview");
        e3.set_s(ev::SOURCE, "Direct");
        after.touch(&mut e3, t0 + 60_000);
        assert_eq!(e3.i(ev::SESSION), e1.i(ev::SESSION), "same visit, same session");
        assert_eq!(e3.s(ev::SOURCE), "Google", "and the session's attribution");
        let sync = after.sync(t0 + 61_000);
        // the stored state is retracted exactly, the continued one asserted
        assert_eq!(sync.deltas.len(), 2);
        assert_eq!((sync.deltas[0].1, sync.deltas[0].0.n(21), sync.deltas[0].0.n(22)), (-1, Some(-1.0), Some(-2.0)));
        assert_eq!((sync.states[0].n(20), sync.states[0].n(21), sync.states[0].n(22), sync.states[0].n(23)), (Some(60_000.0), Some(2.0), Some(3.0), Some(0.0)));
        // half an hour of silence still starts a new one
        let mut e4 = event(t0 + 60_000 + SESSION_GAP + 1, "pageview");
        after.touch(&mut e4, t0);
        assert_ne!(e4.i(ev::SESSION), e1.i(ev::SESSION));
    }

    #[test]
    fn first_seen_flags() {
        let mut f = Flagger::new(0, EVENTS, ev::VISITOR);
        let mut r = empty_row(EVENTS, 1_000_000_000_000);
        r.set_s(ev::SITE, "s");
        r.set_s(ev::NAME, "pageview");
        r.v[ev::VISITOR] = Val::I(7);
        let a = f.masks(&r);
        assert!(a.iter().all(|m| *m != 0));
        let b = f.masks(&r);
        assert_eq!(b, [0, 0, 0, 0]);
        // next minute, same visitor: new at the minute level only
        r.ts += MIN;
        let c = f.masks(&r);
        assert!(c[0] != 0 && c[2] == 0 && c[3] == 0);
    }

    /// `masks` stops at the first level that has seen a key. That must give the flags an
    /// independent look-up at every level gives — also for rows that arrive out of order,
    /// across more buckets than are remembered, and across sweeps.
    #[test]
    fn first_seen_short_circuit_matches_independent_sets() {
        use std::collections::{HashMap, HashSet};
        let mut f = Flagger::new(0, EVENTS, ev::VISITOR);
        // the reference: per level, per bucket, the keys seen — forgotten exactly when the flagger forgets
        let mut seen: [HashMap<Ms, HashSet<(usize, i64, String)>>; 4] = Default::default();
        let mut x = 0x9E3779B97F4A7C15u64;
        let mut rnd = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let t0: Ms = 1_700_000_000_000;
        let mut wall = t0;
        for i in 0..40_000 {
            if i % 500 == 0 {
                wall += [MIN, 20 * MIN, 3 * HOUR][rnd(3) as usize];
                f.sweep(wall);
                for l in 0..4 {
                    let kept: HashSet<Ms> = f.sets[l].iter().map(|g| g.bucket).collect();
                    seen[l].retain(|b, _| kept.contains(b));
                }
            }
            // mostly now, sometimes late by minutes, hours or days
            let late = match rnd(10) {
                0 => rnd(10) as Ms * MIN,
                1 => rnd(30) as Ms * HOUR,
                2 => rnd(9) as Ms * DAY,
                _ => 0,
            };
            let mut r = empty_row(EVENTS, wall - late - rnd(50_000) as Ms);
            r.set_s(ev::SITE, "s");
            r.set_s(ev::NAME, ["pageview", "engage"][rnd(2) as usize]);
            r.set_s(ev::PATH, ["/", "/a", "/b"][rnd(3) as usize]);
            r.v[ev::VISITOR] = Val::I(rnd(40) as i64);
            let got = f.masks(&r);
            for l in 0..4 {
                // drop from the reference what the flagger no longer holds
                let kept: HashSet<Ms> = f.sets[l].iter().map(|g| g.bucket).collect();
                seen[l].retain(|b, _| kept.contains(b));
            }
            let mut want = [0i64; 4];
            for (bit, dims, finest) in &f.rollups {
                let key = (*bit, r.i(ev::VISITOR), dims.iter().map(|d| r.s(*d)).collect::<Vec<_>>().join("\u{0}"));
                for l in *finest..4 {
                    if seen[l].entry(floor_to(r.ts, LEVELS[l], 0)).or_default().insert(key.clone()) {
                        want[l] |= 1 << bit;
                    }
                }
            }
            assert_eq!(got, want, "row {i}");
        }
        // idle sets of long-closed buckets are let go: today's and yesterday's day sets at most, plus recently used ones
        f.sweep(wall + 3 * DAY);
        assert!(f.sets.iter().all(|g| g.is_empty()));
    }
}
