//! What is unusual: a background job that watches the key series and keeps a
//! feed of findings (docs/API.md §14).
//!
//! Once an hour, shortly after the hour has closed, a handful of grouped
//! hourly time series are read through the query layer (rollups and the bucket
//! cache answer them; like alert evaluations they stay out of the Performance
//! statistics). Each series' last complete hour is compared with the same hour
//! of the week over the previous weeks — median and scaled MAD, not mean and
//! standard deviation, so one wild week does not widen the band. Series too
//! small to judge by the hour are judged by the day. A finding is one row that
//! is updated while the anomaly lasts and resolved when the series is back in
//! its band; it is not raised again within a cool-down.

use super::stats::{self, Band, Kind, Verdict};
use super::{fmt_n, fmt_pct, fmt_unit, SeriesIn, Unit};
use crate::api::{blocking, ms_since, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::db::{num, opt_num};
use crate::schema::*;
use ahash::AHashMap;
use anyhow::{anyhow, bail, Result};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::Json;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

const KEEP_DAYS: i64 = 90;
/// A series that was just resolved or dismissed is not raised again this soon.
const COOLDOWN: Ms = 6 * HOUR;
/// A new finding needs the value to be this far out (1 = at the edge of the range): a value
/// that only just crosses the edge is usually back inside the next hour. Once a finding is
/// open it stays open until the value is back inside the range.
const OPEN_AT: f64 = 1.15;
/// Findings that get the "where" attached during a scan: the strongest that opened. It
/// was three, which a scan with a busy hour exceeds easily — one anomaly in one project
/// opens Visitors, Sessions and an event series at once, and series are watched per
/// project — so a finding could open without ever being explained. Twelve keeps a scan
/// well under a second; a finding beyond that gets its explanation when it is first
/// opened in the dashboard (`detail`).
const EXPLAIN_TOP: usize = 12;

// ------------------------------------------------------------------ settings

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Pinned {
    #[serde(default)]
    pub id: String,
    pub label: String,
    pub series: SeriesIn,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denominator: Option<SeriesIn>,
    /// which direction is bad news: up | down | both (default)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bad: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    /// low | medium | high: how far outside the usual range a value must be
    pub sensitivity: String,
    /// counts below this per bucket are not judged
    pub min_volume: f64,
    /// weeks of history the baseline looks back over (3–8)
    pub weeks: usize,
    pub web: bool,
    pub events: bool,
    pub services: bool,
    pub logs: bool,
    pub uptime: bool,
    pub hosts: bool,
    /// series keys that are not watched
    pub muted: Vec<String>,
    pub pinned: Vec<Pinned>,
    /// say so when a disk will be full within this many days
    pub disk_days: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: true, sensitivity: "medium".into(), min_volume: 20.0, weeks: 6, web: true, events: true, services: true, logs: true, uptime: true, hosts: true, muted: vec![], pinned: vec![], disk_days: 30.0 }
    }
}

impl Settings {
    fn k(&self) -> f64 {
        match self.sensitivity.as_str() {
            "low" => 4.5,
            "high" => 2.5,
            _ => 3.5,
        }
    }
    fn tidy(mut self) -> Result<Settings> {
        if !["low", "medium", "high"].contains(&self.sensitivity.as_str()) {
            bail!("sensitivity must be low, medium or high");
        }
        self.min_volume = self.min_volume.clamp(1.0, 1e9);
        self.weeks = self.weeks.clamp(3, 8);
        self.disk_days = self.disk_days.clamp(1.0, 365.0);
        self.muted.truncate(500);
        if self.pinned.len() > 20 {
            bail!("at most 20 pinned series");
        }
        for p in self.pinned.iter_mut() {
            p.label = p.label.trim().chars().take(80).collect();
            if p.label.is_empty() {
                bail!("a pinned series needs a label");
            }
            super::to_series(&p.series, &crate::filter::Expr::True)?;
            if let Some(d) = &p.denominator {
                super::to_series(d, &crate::filter::Expr::True)?;
            }
            if p.id.is_empty() {
                p.id = format!("p{:08x}", rand::random::<u32>());
            }
        }
        Ok(self)
    }
}

fn load_settings(app: &App) -> Settings {
    app.db.kv_get("insights_settings").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

// ------------------------------------------------------------------ findings

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Expected {
    pub low: f64,
    pub high: f64,
    pub median: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Finding {
    pub id: String,
    pub series_key: String,
    /// The project (its slug) the series belongs to. None: rows without a project, or a pinned series.
    #[serde(default)]
    pub project: Option<String>,
    /// level (anomaly, stopped) | new | forecast: one open finding per series and family
    pub family: String,
    /// anomaly | stopped | new | forecast
    pub kind: String,
    /// open | resolved | dismissed
    pub status: String,
    /// info | warning | critical
    pub severity: String,
    /// above | below | "" (forecast, new)
    pub direction: String,
    pub label: String,
    /// web | events | services | logs | uptime | hosts | pinned
    pub group: String,
    pub sentence: String,
    pub value: Option<f64>,
    pub expected: Option<Expected>,
    pub unit: Unit,
    /// hour | day
    pub grain: String,
    /// what "normal" was taken from: hour_of_week | hour_of_day | weekday | day
    #[serde(default)]
    pub basis: String,
    pub bucket: Ms,
    pub bucket_end: Ms,
    pub started_at: Ms,
    pub updated_at: Ms,
    pub resolved_at: Option<Ms>,
    pub dismissed_at: Option<Ms>,
    /// dismissed while the anomaly was still going on: stays quiet until it is over
    #[serde(default)]
    pub active: bool,
    /// how many buckets in a row it has been out of range
    pub buckets: u32,
    /// how far out, in multiples of the band's half-width (1 = at the edge)
    pub strength: f64,
    pub series: SeriesIn,
    pub denominator: Option<SeriesIn>,
    #[serde(default)]
    pub spark: J,
    #[serde(default)]
    pub explain: J,
    #[serde(default)]
    pub forecast: J,
}

/// What one scan saw for one series.
#[derive(Clone, Debug)]
pub enum Obs {
    Out(Box<Finding>),
    In,
    /// could not be judged this time (too little volume, no baseline)
    Unknown,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Change {
    Opened,
    Updated,
    Resolved,
    Quiet,
}

fn rank(sev: &str) -> u8 {
    match sev {
        "critical" => 3,
        "warning" => 2,
        _ => 1,
    }
}

/// Feed one observation into the stored findings: open, update, resolve, or stay quiet.
pub fn step(findings: &mut Vec<Finding>, key: &str, family: &str, obs: Obs, now: Ms) -> Change {
    let open = findings.iter().position(|f| f.series_key == key && f.family == family && f.status == "open");
    match obs {
        Obs::Out(new) => {
            if let Some(i) = open {
                let f = &mut findings[i];
                if new.bucket > f.bucket {
                    f.buckets += 1;
                }
                // the worst it has been stays on the card; the numbers are the latest
                if rank(&new.severity) > rank(&f.severity) {
                    f.severity = new.severity.clone();
                }
                f.strength = f.strength.max(new.strength);
                (f.kind, f.direction, f.sentence, f.value, f.expected) = (new.kind.clone(), new.direction.clone(), new.sentence.clone(), new.value, new.expected.clone());
                (f.grain, f.bucket, f.bucket_end, f.spark, f.forecast, f.updated_at) = (new.grain.clone(), new.bucket, new.bucket_end, new.spark.clone(), new.forecast.clone(), now);
                return Change::Updated;
            }
            // dismissed while it was going on, and it still is: stay quiet
            if findings.iter().any(|f| f.series_key == key && f.family == family && f.status == "dismissed" && f.active) {
                return Change::Quiet;
            }
            let recent = findings.iter().filter(|f| f.series_key == key && f.family == family).filter_map(|f| f.resolved_at.max(f.dismissed_at)).max();
            if recent.is_some_and(|t| now - t < COOLDOWN) {
                return Change::Quiet;
            }
            let mut f = *new;
            (f.status, f.started_at, f.updated_at, f.buckets) = ("open".into(), now, now, 1);
            findings.push(f);
            Change::Opened
        }
        Obs::In => {
            for f in findings.iter_mut().filter(|f| f.series_key == key && f.family == family && f.status == "dismissed") {
                f.active = false;
            }
            match open {
                Some(i) => {
                    let f = &mut findings[i];
                    (f.status, f.resolved_at, f.updated_at) = ("resolved".into(), Some(now), now);
                    Change::Resolved
                }
                None => Change::Quiet,
            }
        }
        Obs::Unknown => match open {
            // nothing has confirmed it for a long time: let it go
            Some(i) if now - findings[i].updated_at > if findings[i].grain == "day" { 3 * DAY } else { DAY } => {
                let f = &mut findings[i];
                (f.status, f.resolved_at, f.updated_at) = ("resolved".into(), Some(now), now);
                Change::Resolved
            }
            _ => Change::Quiet,
        },
    }
}

// ------------------------------------------------------------- the judgement

/// One watched series, hour by hour, ending with the last complete hour.
#[derive(Clone, Debug)]
pub struct SeriesData {
    pub kind: Kind,
    pub num: Vec<Option<f64>>,
    /// Ratio: the denominator. Level: the rows behind each value.
    pub den: Option<Vec<Option<f64>>>,
    /// hours can be added up into days (not true of unique visitors or percentiles)
    pub day_ok: bool,
}

impl SeriesData {
    pub fn value(&self, i: usize) -> Option<f64> {
        match self.kind {
            Kind::Count => Some(self.num[i].unwrap_or(0.0)),
            Kind::Ratio => {
                let d = self.den.as_ref()?[i]?;
                (d > 0.0).then(|| self.num[i].unwrap_or(0.0) / d)
            }
            Kind::Level => self.num[i],
        }
    }
    pub fn volume(&self, i: usize) -> f64 {
        match (&self.den, self.kind) {
            (_, Kind::Count) => self.num[i].unwrap_or(0.0),
            (Some(d), _) => d[i].unwrap_or(0.0),
            (None, _) => self.num[i].map(|_| 1e9).unwrap_or(0.0),
        }
    }
    pub fn first(&self) -> Option<usize> {
        (0..self.num.len()).find(|i| self.volume(*i) > 0.0)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub k: f64,
    pub min_volume: f64,
    pub weeks: usize,
    /// complete hours after the last complete day (0–23)
    pub tail_hours: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    HourOfWeek,
    HourOfDay,
    Weekday,
    Day,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Out(Verdict),
    New(f64),
    In,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eval {
    pub outcome: Outcome,
    pub day: bool,
    pub basis: Basis,
    pub value: Option<f64>,
    pub band: Option<Band>,
}

fn usual(vols: &mut [f64]) -> f64 {
    stats::median(vols).unwrap_or(0.0)
}

/// The expected range of hour `i` from the same hour in earlier weeks, or — with less
/// than three weeks of history — the same hour on earlier days.
///
/// A count that is growing (or shrinking) steadily would sit above (below) the median of
/// its own past for ever. So each earlier value of a count is first scaled by how the
/// series' level has moved since: the total of the season just before now over the total
/// of the season just before that value. The scaling is limited to 0.75–1.5: a slow trend
/// is followed, a collapse is not explained away.
pub fn hour_band(d: &SeriesData, i: usize, first: usize, p: &Params) -> Option<(Band, Basis, f64)> {
    let level = |j: usize, w: usize| -> Option<f64> { (j >= first + w).then(|| (j - w..j).map(|t| d.num[t].unwrap_or(0.0)).sum::<f64>()).filter(|s| *s > 0.0) };
    for (period, max, basis) in [(168, p.weeks, Basis::HourOfWeek), (24, 14, Basis::HourOfDay)] {
        let slots = stats::season_slots(i, period, first, max);
        let now = level(i, period);
        let hist: Vec<f64> = slots
            .iter()
            .filter_map(|j| {
                let v = d.value(*j)?;
                Some(match (d.kind, now, level(*j, period)) {
                    (Kind::Count, Some(a), Some(b)) => v * (a / b).clamp(0.75, 1.5),
                    _ => v,
                })
            })
            .collect();
        if hist.len() >= 3 {
            let mut vols: Vec<f64> = slots.iter().map(|j| d.volume(*j)).collect();
            return stats::band(&hist, p.k, d.kind).map(|b| (b, basis, usual(&mut vols)));
        }
    }
    None
}

/// Days, newest first: (value, volume). Day 0 is the last complete day.
fn days(d: &SeriesData, first: usize, p: &Params) -> Vec<(Option<f64>, f64)> {
    let n = d.num.len();
    let mut out = Vec::new();
    let mut end = n.saturating_sub(p.tail_hours);
    while end >= 24 && end - 24 >= first {
        let r = end - 24..end;
        let s: f64 = r.clone().map(|i| d.num[i].unwrap_or(0.0)).sum();
        out.push(match d.kind {
            Kind::Count => (Some(s), s),
            _ => {
                let dn: f64 = r.clone().map(|i| d.den.as_ref().and_then(|x| x[i]).unwrap_or(0.0)).sum();
                ((dn > 0.0).then(|| s / dn), dn)
            }
        });
        end -= 24;
    }
    out
}

pub fn day_band(dd: &[(Option<f64>, f64)], j: usize, kind: Kind, p: &Params) -> Option<(Band, Basis, f64)> {
    for (step, max, need, basis) in [(7, p.weeks, 3, Basis::Weekday), (1, 14, 5, Basis::Day)] {
        let slots: Vec<usize> = (1..=max).map(|k| j + k * step).filter(|s| *s < dd.len()).collect();
        let hist: Vec<f64> = slots.iter().filter_map(|s| dd[*s].0).collect();
        if hist.len() >= need {
            let mut vols: Vec<f64> = slots.iter().map(|s| dd[*s].1).collect();
            return stats::band(&hist, p.k, kind).map(|b| (b, basis, usual(&mut vols)));
        }
    }
    None
}

/// Judge the last complete hour of a series (or, for series too small for that, the last
/// complete day). `global_first` is where the installation's own data begins: a series
/// can only be "new" on an installation that is not.
pub fn evaluate(d: &SeriesData, p: &Params, global_first: usize) -> Eval {
    let unknown = Eval { outcome: Outcome::Unknown, day: false, basis: Basis::HourOfWeek, value: None, band: None };
    let n = d.num.len();
    let Some(first) = d.first() else { return unknown };
    if n == 0 {
        return unknown;
    }
    let i = n - 1;
    let Some((band, basis, usual_vol)) = hour_band(d, i, first, p) else {
        // no history at all: a series that began in the last day, on an installation at least three days old
        let seen: f64 = (first..n).map(|j| d.volume(j)).sum();
        if d.kind == Kind::Count && first + 24 > i && global_first + 72 <= i && seen >= p.min_volume {
            return Eval { outcome: Outcome::New(seen), day: false, basis: Basis::HourOfDay, value: Some(seen), band: None };
        }
        return unknown;
    };
    let v = d.value(i);
    match stats::judge(v, d.volume(i), usual_vol, &band, d.kind, p.min_volume) {
        Verdict::InBand => Eval { outcome: Outcome::In, day: false, basis, value: v, band: Some(band) },
        Verdict::LowVolume => {
            if !d.day_ok {
                return unknown;
            }
            let dd = days(d, first, p);
            let Some((band, basis, usual_vol)) = (!dd.is_empty()).then(|| day_band(&dd, 0, d.kind, p)).flatten() else { return unknown };
            let outcome = match stats::judge(dd[0].0, dd[0].1, usual_vol, &band, d.kind, p.min_volume) {
                Verdict::InBand => Outcome::In,
                Verdict::LowVolume => Outcome::Unknown,
                out => Outcome::Out(out),
            };
            Eval { outcome, day: true, basis, value: dd[0].0, band: Some(band) }
        }
        out => Eval { outcome: Outcome::Out(out), day: false, basis, value: v, band: Some(band) },
    }
}

// --------------------------------------------------------------------- words

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn weekday(ms: Ms, off: Ms) -> &'static str {
    WEEKDAYS[((ms + off).div_euclid(DAY) + 4).rem_euclid(7) as usize]
}

fn hour_words(ms: Ms, off: Ms) -> String {
    let h = (ms + off).rem_euclid(DAY) / HOUR;
    format!("{} {}", if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "am" } else { "pm" })
}

/// "Tuesday 2 pm", "2 pm", "Tuesday", "day"
fn slot_words(bucket: Ms, off: Ms, basis: Basis) -> String {
    match basis {
        Basis::HourOfWeek => format!("{} {}", weekday(bucket, off), hour_words(bucket, off)),
        Basis::HourOfDay => hour_words(bucket, off),
        Basis::Weekday => weekday(bucket, off).to_string(),
        Basis::Day => "day".into(),
    }
}

fn range_words(b: &Band, unit: Unit) -> String {
    let r = |v: f64| if unit == Unit::Plain { v.round() } else { v };
    format!("{}–{}", fmt_unit(r(b.low), unit).trim_end_matches(" ms").trim_end_matches('%'), fmt_unit(r(b.high), unit))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bad {
    Up,
    Down,
    Both,
}

/// A watched series: what it is called, how to read it, and its history.
struct Watch {
    key: String,
    project: Option<String>,
    label: String,
    group: &'static str,
    unit: Unit,
    bad: Bad,
    series: SeriesIn,
    denominator: Option<SeriesIn>,
    min_volume: f64,
    data: SeriesData,
    /// a value that fills up towards 100 (a disk): forecast instead of judging
    fills: bool,
}

fn severity(strength: f64, bad: Bad, above: bool) -> &'static str {
    let bad_way = match bad {
        Bad::Both => true,
        Bad::Up => above,
        Bad::Down => !above,
    };
    if !bad_way || strength < 1.75 {
        "info"
    } else if strength < 3.0 {
        "warning"
    } else {
        "critical"
    }
}

fn draft(w: &Watch, e: &Eval, p: &Params, bucket: (Ms, Ms), off: Ms) -> Option<Finding> {
    let verb = if w.data.kind == Kind::Count { "are" } else { "is" };
    let fu = |v: f64| fmt_unit(if w.unit == Unit::Plain && v >= 100.0 { v.round() } else { v }, w.unit);
    let slot = slot_words(bucket.0, off, e.basis);
    let normal = if e.basis == Basis::Day { "a normal day".to_string() } else { format!("a normal {slot}") };
    let (kind, direction, sev, strength, sentence) = match (e.outcome, &e.band) {
        (Outcome::Out(Verdict::Stopped), Some(b)) => {
            let when = if e.day { format!("on {}", weekday(bucket.0, off)) } else { format!("between {} and {}", hour_words(bucket.0, off), hour_words(bucket.1, off)) };
            let sev = if w.bad == Bad::Up { "info" } else if b.median >= 5.0 * p.min_volume { "critical" } else { "warning" };
            ("stopped", "below", sev, (b.median - b.low).max(1e-9) / (p.k * b.scale).max(1e-9) * 2.0, format!("No {} arrived {when}: {} is normal for {}.", w.label.to_lowercase(), range_words(b, Unit::Plain), normal.trim_start_matches("a normal ").trim_start_matches("a ")))
        }
        (Outcome::Out(v @ (Verdict::Above(z) | Verdict::Below(z))), Some(b)) => {
            let above = matches!(v, Verdict::Above(_));
            let strength = z / p.k;
            let value = e.value?;
            let s = if w.data.kind == Kind::Count && b.median > 0.0 {
                let pct = (value - b.median) / b.median * 100.0;
                let how = if pct >= 300.0 { format!("{} times", fmt_n(((value / b.median) * 10.0).round() / 10.0)) } else { format!("{}% {}", fmt_pct(pct.abs().round()), if above { "above" } else { "below" }) };
                if pct >= 300.0 {
                    format!("{} {verb} {how} {normal}: {} vs {} expected.", w.label, fu(value), range_words(b, w.unit))
                } else {
                    format!("{} {verb} {how} {normal}: {} vs {} expected.", w.label, fu(value), range_words(b, w.unit))
                }
            } else {
                format!("{} {verb} {}, {} the usual {} for {}.", w.label, fu(value), if above { "above" } else { "below" }, range_words(b, w.unit), match e.basis { Basis::HourOfDay => slot.clone(), Basis::Day => "a day".to_string(), _ => format!("a {slot}") })
            };
            ("anomaly", if above { "above" } else { "below" }, severity(strength, w.bad, above), strength, s)
        }
        (Outcome::New(seen), _) => ("new", "", "info", 1.0, format!("{} {verb} new: {} in the last day and none before.", w.label, fmt_n(seen))),
        _ => return None,
    };
    Some(Finding {
        id: format!("f{:012x}", rand::random::<u64>() & 0xffff_ffff_ffff),
        series_key: w.key.clone(),
        project: w.project.clone(),
        family: if kind == "new" { "new" } else { "level" }.into(),
        kind: kind.into(),
        status: "open".into(),
        severity: sev.into(),
        direction: direction.into(),
        label: w.label.clone(),
        group: w.group.into(),
        sentence,
        value: e.value,
        expected: e.band.map(|b| Expected { low: b.low, high: b.high, median: b.median }),
        unit: w.unit,
        grain: if e.day { "day" } else { "hour" }.into(),
        basis: match e.basis {
            Basis::HourOfWeek => "hour_of_week",
            Basis::HourOfDay => "hour_of_day",
            Basis::Weekday => "weekday",
            Basis::Day => "day",
        }
        .into(),
        bucket: bucket.0,
        bucket_end: bucket.1,
        started_at: 0,
        updated_at: 0,
        resolved_at: None,
        dismissed_at: None,
        active: false,
        buckets: 1,
        strength: (strength * 100.0).round() / 100.0,
        series: w.series.clone(),
        denominator: w.denominator.clone(),
        spark: J::Null,
        explain: J::Null,
        forecast: J::Null,
    })
}

/// The recent values with the expected band of each point, for the card's sparkline.
fn spark(w: &Watch, p: &Params, end: Ms, day: bool) -> J {
    let d = &w.data;
    let Some(first) = d.first() else { return J::Null };
    let (mut times, mut values, mut low, mut high) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    if day {
        let dd = days(d, first, p);
        let day_end = end - p.tail_hours as Ms * HOUR;
        for j in (0..dd.len().min(28)).rev() {
            times.push(day_end - (j as Ms + 1) * DAY);
            values.push(opt_num(dd[j].0));
            let b = day_band(&dd, j, d.kind, p);
            low.push(opt_num(b.map(|x| x.0.low)));
            high.push(opt_num(b.map(|x| x.0.high)));
        }
    } else {
        let n = d.num.len();
        for i in n.saturating_sub(72)..n {
            times.push(end - (n - i) as Ms * HOUR);
            values.push(opt_num(d.value(i)));
            let b = hour_band(d, i, first, p);
            low.push(opt_num(b.map(|x| x.0.low)));
            high.push(opt_num(b.map(|x| x.0.high)));
        }
    }
    json!({"step": if day { DAY } else { HOUR }, "times": times, "values": values, "low": low, "high": high})
}

// ------------------------------------------------------------ reading series

fn ask(app: &App, from: Ms, to: Ms, q: J) -> Result<J> {
    let req: crate::query::BatchReq = serde_json::from_value(json!({"from": from, "to": to, "interval": HOUR, "tz_offset_min": app.off / 60_000, "queries": [q]}))?;
    crate::query::answer_quiet(app, &req.queries[0], &req)
}

type Rows = Vec<(Vec<String>, AHashMap<String, Vec<Option<f64>>>)>;

/// The answer of a grouped time-series query as (group values, series key → values).
fn rows(out: &J, groups: &[&str]) -> Rows {
    let mut order: Vec<Vec<String>> = Vec::new();
    let mut map: AHashMap<Vec<String>, AHashMap<String, Vec<Option<f64>>>> = AHashMap::new();
    for s in out["series"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let g: Vec<String> = groups.iter().map(|k| s["group"][*k].as_str().unwrap_or("").to_string()).collect();
        let vals: Vec<Option<f64>> = s["values"].as_array().map(|a| a.iter().map(|v| v.as_f64()).collect()).unwrap_or_default();
        if !map.contains_key(&g) {
            order.push(g.clone());
        }
        map.entry(g).or_default().insert(s["key"].as_str().unwrap_or("").to_string(), vals);
    }
    order.into_iter().map(|g| (g.clone(), map.remove(&g).unwrap_or_default())).collect()
}

fn sj(key: &str, s: &SeriesIn) -> J {
    json!({"key": key, "dataset": s.dataset, "agg": s.agg, "field": s.field, "filter": s.filter})
}

const DISK: [&str; 2] = ["system.disk.used_pct", "system.filesystem.utilization"];
const HOST_LEVELS: [(&str, &str); 4] = [("system.cpu.user", "CPU"), ("system.mem.used_pct", "Memory"), ("system.cpu.utilization", "CPU"), ("system.memory.utilization", "Memory")];

/// Read every watched series: a handful of grouped hourly queries.
fn watches(app: &App, st: &Settings, from: Ms, to: Ms) -> (Vec<Watch>, usize, Vec<String>) {
    let mut out: Vec<Watch> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut queries = 0;
    let mut run = |q: J, errors: &mut Vec<String>| -> Option<J> {
        queries += 1;
        match ask(app, from, to, q) {
            Ok(o) => Some(o),
            Err(e) => {
                errors.push(format!("{e:#}"));
                None
            }
        }
    };
    let take = |m: &mut AHashMap<String, Vec<Option<f64>>>, k: &str| m.remove(k).unwrap_or_default();
    let s = SeriesIn::new;
    let with = |base: &str, extra: &str| super::join_filters(&[base, extra]);
    // the project whose series are being added (None: a pinned series, as it was written)
    let cur: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let mut add = |key: String, label: String, group: &'static str, kind: Kind, unit: Unit, bad: Bad, series: SeriesIn, denominator: Option<SeriesIn>, num: Vec<Option<f64>>, den: Option<Vec<Option<f64>>>, day_ok: bool, min_volume: f64, fills: bool| {
        if num.is_empty() {
            return;
        }
        // The standing series are read per project (one grouped query for all of them):
        // each project's series is judged against its own history, and says which
        // project it is. Rows without a project are a group of their own.
        let site = cur.borrow().clone();
        let (key, series, denominator, project) = match site {
            Some(site) => {
                let t = super::term("site", &site);
                let scoped = |mut x: SeriesIn| {
                    x.filter = Some(super::join_filters(&[&t, x.filter_str()]));
                    x
                };
                (if site.is_empty() { key } else { format!("{key}@{site}") }, scoped(series), denominator.map(scoped), Some(site).filter(|p| !p.is_empty()))
            }
            None => (key, series, denominator, None),
        };
        out.push(Watch { key, project, label, group, unit, bad, series, denominator, min_volume, data: SeriesData { kind, num, den, day_ok }, fills });
    };
    let mv = st.min_volume;
    if st.web {
        let (v, pv, se, bo) = (s("events", "uniq", None, ""), s("events", "count", None, "name:pageview"), s("sessions", "count", None, ""), s("sessions", "sum", Some("bounce"), ""));
        if let Some(o) = run(json!({"id": "web", "shape": "timeseries", "group_by": ["site"], "limit": 20, "series": [sj("a", &v), sj("b", &pv), sj("c", &se), sj("d", &bo)]}), &mut errors) {
            for (g, mut m) in rows(&o, &["site"]) {
                *cur.borrow_mut() = Some(g[0].clone());
                let (v, pv, se, bo) = (v.clone(), pv.clone(), se.clone(), bo.clone());
                let sessions = take(&mut m, "c");
                add("web:visitors".into(), "Visitors".into(), "web", Kind::Count, Unit::Plain, Bad::Down, v, None, take(&mut m, "a"), None, false, mv, false);
                add("web:pageviews".into(), "Pageviews".into(), "web", Kind::Count, Unit::Plain, Bad::Down, pv, None, take(&mut m, "b"), None, true, mv, false);
                add("web:bounce".into(), "Bounce rate".into(), "web", Kind::Ratio, Unit::Ratio, Bad::Up, bo, Some(s("sessions", "count", None, "")), take(&mut m, "d"), Some(sessions.clone()), true, mv, false);
                add("web:sessions".into(), "Sessions".into(), "web", Kind::Count, Unit::Plain, Bad::Down, se, None, sessions, None, true, mv, false);
            }
        }
    }
    if st.events {
        let q = json!({"id": "ev", "shape": "timeseries", "series": [{"key": "a", "dataset": "events", "agg": "count", "filter": "-name:(pageview OR engage OR web_vital)"}], "group_by": ["site", "name"], "limit": 40});
        if let Some(o) = run(q, &mut errors) {
            for (g, mut m) in rows(&o, &["site", "name"]) {
                *cur.borrow_mut() = Some(g[0].clone());
                let name = &g[1];
                if name.is_empty() {
                    continue;
                }
                let (label, bad) = if name == "js_error" { ("JavaScript errors".to_string(), Bad::Up) } else { (format!("{name} events"), Bad::Both) };
                add(format!("event:{name}"), label, "events", Kind::Count, Unit::Plain, bad, s("events", "count", None, &super::term("name", name)), None, take(&mut m, "a"), None, true, mv, false);
            }
        }
    }
    if st.services {
        let q = json!({"id": "svc", "shape": "timeseries", "group_by": ["site", "service"], "limit": 16, "series": [
            {"key": "a", "dataset": "requests", "agg": "count"},
            {"key": "b", "dataset": "requests", "agg": "count", "filter": "status_class:5xx"},
            {"key": "c", "dataset": "requests", "agg": "p95", "field": "duration_ms"}]});
        if let Some(o) = run(q, &mut errors) {
            for (g, mut m) in rows(&o, &["site", "service"]) {
                *cur.borrow_mut() = Some(g[0].clone());
                let svc = &g[1];
                let f = super::term("service", svc);
                let all = take(&mut m, "a");
                add(format!("svc:{svc}:errors"), format!("Error rate of {svc}"), "services", Kind::Ratio, Unit::Ratio, Bad::Up, s("requests", "count", None, &with(&f, "status_class:5xx")), Some(s("requests", "count", None, &f)), take(&mut m, "b"), Some(all.clone()), true, mv, false);
                add(format!("svc:{svc}:p95"), format!("p95 latency of {svc}"), "services", Kind::Level, Unit::Ms, Bad::Up, s("requests", "p95", Some("duration_ms"), &f), None, take(&mut m, "c"), Some(all.clone()), false, mv, false);
                add(format!("svc:{svc}:requests"), format!("Requests to {svc}"), "services", Kind::Count, Unit::Plain, Bad::Both, s("requests", "count", None, &f), None, all, None, true, mv, false);
            }
        }
    }
    if st.logs {
        let q = json!({"id": "logs", "shape": "timeseries", "group_by": ["site", "service"], "limit": 16, "series": [{"key": "a", "dataset": "logs", "agg": "count", "filter": "level:error"}]});
        if let Some(o) = run(q, &mut errors) {
            for (g, mut m) in rows(&o, &["site", "service"]) {
                *cur.borrow_mut() = Some(g[0].clone());
                let svc = &g[1];
                add(format!("logs:{svc}:errors"), format!("Error logs from {}", if svc.is_empty() { "(no service)" } else { svc }), "logs", Kind::Count, Unit::Plain, Bad::Up, s("logs", "count", None, &with(&super::term("service", svc), "level:error")), None, take(&mut m, "a"), None, true, mv, false);
            }
        }
    }
    if st.uptime {
        let q = json!({"id": "up", "shape": "timeseries", "group_by": ["site", "monitor"], "limit": 40, "series": [
            {"key": "a", "dataset": "checks", "agg": "count"}, {"key": "b", "dataset": "checks", "agg": "sum", "field": "ok"}, {"key": "c", "dataset": "checks", "agg": "avg", "field": "latency_ms"}]});
        if let Some(o) = run(q, &mut errors) {
            for (g, mut m) in rows(&o, &["site", "monitor"]) {
                *cur.borrow_mut() = Some(g[0].clone());
                let mon = &g[1];
                let f = super::term("monitor", mon);
                let all = take(&mut m, "a");
                // a monitor probes a few times an hour: six checks are enough to judge it
                add(format!("up:{mon}:ok"), format!("Uptime of {mon}"), "uptime", Kind::Ratio, Unit::Ratio, Bad::Down, s("checks", "sum", Some("ok"), &f), Some(s("checks", "count", None, &f)), take(&mut m, "b"), Some(all.clone()), true, mv.min(6.0), false);
                add(format!("up:{mon}:latency"), format!("Response time of {mon}"), "uptime", Kind::Level, Unit::Ms, Bad::Up, s("checks", "avg", Some("latency_ms"), &f), None, take(&mut m, "c"), Some(all), false, mv.min(6.0), false);
            }
        }
    }
    if st.hosts {
        let names: Vec<&str> = DISK.iter().copied().chain(HOST_LEVELS.iter().map(|x| x.0)).collect();
        let q = json!({"id": "hosts", "shape": "timeseries", "group_by": ["site", "name", "host"], "limit": 60, "series": [
            {"key": "a", "dataset": "metrics", "agg": "avg", "field": "value", "filter": format!("name:({})", names.join(" OR "))},
            {"key": "b", "dataset": "metrics", "agg": "count", "filter": format!("name:({})", names.join(" OR "))}]});
        if let Some(o) = run(q, &mut errors) {
            for (g, mut m) in rows(&o, &["site", "name", "host"]) {
                *cur.borrow_mut() = Some(g[0].clone());
                let (name, host) = (&g[1], &g[2]);
                let f = with(&super::term("name", name), &super::term("host", host));
                // OpenTelemetry reports utilisation as 0–1
                let scale = if name.ends_with("utilization") { 100.0 } else { 1.0 };
                let vals: Vec<Option<f64>> = take(&mut m, "a").into_iter().map(|v| v.map(|x| x * scale)).collect();
                let cnt = take(&mut m, "b");
                let on = if host.is_empty() { "(no host)" } else { host };
                if DISK.contains(&name.as_str()) {
                    add(format!("disk:{name}:{host}"), format!("Disk on {on}"), "hosts", Kind::Level, Unit::Percent, Bad::Up, s("metrics", "max", Some("value"), &f), None, vals, Some(cnt), false, 1.0, true);
                } else if let Some((_, what)) = HOST_LEVELS.iter().find(|x| x.0 == name) {
                    add(format!("host:{name}:{host}"), format!("{what} on {on}"), "hosts", Kind::Level, Unit::Percent, Bad::Up, s("metrics", "avg", Some("value"), &f), None, vals, Some(cnt), false, 3.0, false);
                }
            }
        }
    }
    *cur.borrow_mut() = None;
    for p in &st.pinned {
        let agg = p.series.agg.as_str();
        let countish = matches!(agg, "count" | "sum" | "uniq" | "rate");
        let bad = match p.bad.as_deref() {
            Some("up") => Bad::Up,
            Some("down") => Bad::Down,
            _ => Bad::Both,
        };
        // what the value rests on: the denominator of a ratio, else the rows behind the series
        let second = p.denominator.clone().unwrap_or_else(|| s(&p.series.dataset, "count", None, p.series.filter_str()));
        let q = json!({"id": "pin", "shape": "timeseries", "series": [sj("a", &p.series), sj("b", &second)]});
        if let Some(o) = run(q, &mut errors) {
            if let Some((_, mut m)) = rows(&o, &[]).into_iter().next() {
                let (a, b) = (take(&mut m, "a"), take(&mut m, "b"));
                let unit = super::default_unit(&p.series, p.denominator.is_some());
                if p.denominator.is_some() {
                    add(format!("pin:{}", p.id), p.label.clone(), "pinned", Kind::Ratio, unit, bad, p.series.clone(), p.denominator.clone(), a, Some(b), true, mv, false);
                } else if countish {
                    let a = if agg == "rate" { a.into_iter().map(|v| v.map(|x| x * 3600.0)).collect() } else { a };
                    add(format!("pin:{}", p.id), p.label.clone(), "pinned", Kind::Count, unit, bad, p.series.clone(), None, a, None, agg != "uniq", mv, false);
                } else {
                    add(format!("pin:{}", p.id), p.label.clone(), "pinned", Kind::Level, unit, bad, p.series.clone(), None, a, Some(b), false, mv, false);
                }
            }
        }
    }
    drop(add);
    // (a key muted before series were per project — without its `@project` — still mutes them all)
    out.retain(|w| !st.muted.contains(&w.key) && !w.project.as_ref().is_some_and(|p| st.muted.iter().any(|m| w.key.strip_suffix(p.as_str()).and_then(|k| k.strip_suffix('@')) == Some(m.as_str()))));
    (out, queries, errors)
}

// ------------------------------------------------------------------ the scan

fn forecast_draft(w: &Watch, st: &Settings) -> Obs {
    let d = &w.data;
    let n = d.num.len();
    let pts: Vec<(f64, f64)> = (n.saturating_sub(14 * 24)..n).filter_map(|i| d.num[i].map(|v| (i as f64 / 24.0, v))).collect();
    let Some(f) = stats::forecast(&pts, 100.0) else { return if pts.len() >= 12 { Obs::In } else { Obs::Unknown } };
    if f.days_left > st.disk_days {
        return Obs::In;
    }
    let days = f.days_left.round().max(1.0);
    let sev = if f.days_left <= 3.0 { "critical" } else if f.days_left <= 14.0 { "warning" } else { "info" };
    let sentence = format!(
        "{} is {}% full and growing {} {} a day: about {} {} left at this rate.",
        w.label,
        fmt_pct(f.current.round()),
        fmt_pct((f.per_day * 10.0).round() / 10.0),
        if (f.per_day * 10.0).round() / 10.0 == 1.0 { "point" } else { "points" },
        fmt_n(days),
        if days == 1.0 { "day" } else { "days" }
    );
    Obs::Out(Box::new(Finding {
        id: format!("f{:012x}", rand::random::<u64>() & 0xffff_ffff_ffff),
        series_key: w.key.clone(),
        project: w.project.clone(),
        family: "forecast".into(),
        kind: "forecast".into(),
        status: "open".into(),
        severity: sev.into(),
        direction: String::new(),
        label: w.label.clone(),
        group: w.group.into(),
        sentence,
        value: Some(f.current),
        expected: None,
        unit: w.unit,
        grain: "hour".into(),
        basis: String::new(),
        bucket: 0,
        bucket_end: 0,
        started_at: 0,
        updated_at: 0,
        resolved_at: None,
        dismissed_at: None,
        active: false,
        buckets: 1,
        strength: (st.disk_days / f.days_left.max(0.1) * 100.0).round() / 100.0,
        series: w.series.clone(),
        denominator: None,
        spark: J::Null,
        explain: J::Null,
        forecast: json!({"current": num((f.current * 10.0).round() / 10.0), "per_day": num((f.per_day * 100.0).round() / 100.0), "days_left": num((f.days_left * 10.0).round() / 10.0), "limit": 100, "steadiness": num((f.steadiness * 100.0).round() / 100.0)}),
    }))
}

/// Where a finding moved: the Explain analysis of its bucket against the same one a week
/// (or, on a young installation, a day) earlier, cut down to what a card shows.
fn attach_explain(app: &App, f: &mut Finding) {
    if f.bucket == 0 || !matches!(f.kind.as_str(), "anomaly" | "stopped") {
        return;
    }
    let back = if matches!(f.basis.as_str(), "hour_of_week" | "weekday") { 7 * DAY } else { DAY };
    let q = super::ExplainReq {
        series: f.series.clone(),
        denominator: f.denominator.clone(),
        filter: None,
        from: f.bucket as f64,
        to: f.bucket_end as f64,
        compare: Some(json!({"from": f.bucket - back, "to": f.bucket_end - back})),
        dimensions: None,
        limit: Some(3),
        values: Some(1),
        depth: None,
        label: Some(f.label.clone()),
        unit: Some(f.unit),
    };
    f.explain = match super::explain(app, &q) {
        Ok(e) => json!({
            "compared_with": match (back == DAY, f.grain == "day") { (true, false) => "the same hour a day earlier", (true, true) => "the day before", (false, true) => "the same day a week earlier", _ => "the same hour a week earlier" },
            "previous": e["previous"], "current": e["current"],
            "headline": e["headline"], "summary": e["summary"], "limitation": e["limitation"],
            "findings": e["findings"].as_array().map(|a| a.iter().filter(|x| x["score"].as_f64().unwrap_or(0.0) >= 0.1).take(3).map(|x| json!({
                "sentence": x["sentence"], "filter": x["filter"], "explore_filter": x["explore_filter"], "terms": x["terms"],
                "previous": x["previous"], "current": x["current"], "contribution": x["contribution"], "share": x["share"],
            })).collect::<Vec<_>>()).unwrap_or_default(),
            "ms": e["meta"]["ms"],
        }),
        Err(e) => json!({"error": format!("{e:#}")}),
    };
}

#[derive(Default)]
struct Engine {
    loaded: bool,
    findings: Vec<Finding>,
    last_scan: Ms,
    last_bucket: Ms,
    scan_ms: f64,
    queries: usize,
    watched: usize,
    learning: bool,
    errors: Vec<String>,
    series: Vec<J>,
}

static ENGINE: crate::app::PerApp<Mutex<Engine>> = crate::app::PerApp::new();
static WRITE: Mutex<()> = Mutex::new(());
static FORCE: crate::app::PerApp<AtomicBool> = crate::app::PerApp::new();
static SCANNING: crate::app::PerApp<Mutex<()>> = crate::app::PerApp::new();

pub fn ensure(app: &App) -> Result<()> {
    Ok(app.db.connect()?.execute_batch("CREATE TABLE IF NOT EXISTS meta_insight_findings (id VARCHAR, series_key VARCHAR, status VARCHAR, updated BIGINT, doc VARCHAR);")?)
}

/// Own table, created on demand (not part of `schema::ddl()`: adding it there would force
/// a rebuild of every database).
fn load(app: &App) -> Result<()> {
    if ENGINE.of(&app).lock().loaded {
        return Ok(());
    }
    let _g = WRITE.lock();
    ensure(app)?;
    let t = app.db.read("SELECT doc FROM meta_insight_findings")?;
    let mut e = ENGINE.of(&app).lock();
    if !e.loaded {
        e.findings = t.rows.iter().filter_map(|r| serde_json::from_str::<Finding>(&r[0].key()).ok()).collect();
        e.loaded = true;
    }
    Ok(())
}

fn store(app: &App, changed: &[Finding]) -> Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    let _g = WRITE.lock();
    let conn = app.db.connect()?;
    let _gate = app.db.gate.read();
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<()> {
        for f in changed {
            conn.execute("DELETE FROM meta_insight_findings WHERE id = ?", [&f.id])?;
            conn.execute("INSERT INTO meta_insight_findings VALUES (?, ?, ?, ?, ?)", duckdb::params![f.id, f.series_key, f.status, f.updated_at, serde_json::to_string(f)?])?;
        }
        Ok(())
    })();
    match res {
        Ok(()) => Ok(conn.execute_batch("COMMIT;")?),
        Err(e) => {
            conn.execute_batch("ROLLBACK;").ok();
            Err(e)
        }
    }
}

fn prune(app: &App) -> Result<()> {
    let cutoff = now_ms() - KEEP_DAYS * DAY;
    ENGINE.of(&app).lock().findings.retain(|f| f.status == "open" || f.updated_at >= cutoff);
    let _g = WRITE.lock();
    app.db.write("DELETE FROM meta_insight_findings WHERE status <> 'open' AND updated < ?", &[&cutoff])?;
    Ok(())
}

pub struct ScanOut {
    pub drafts: Vec<Finding>,
    pub changes: Vec<(String, Change)>,
    pub watched: usize,
    pub queries: usize,
    pub ms: f64,
    pub learning: bool,
    pub bucket: Ms,
}

/// One pass over every watched series as of `at`. A dry run judges and reports but
/// neither stores nor changes anything.
pub fn scan(app: &App, at: Ms, dry_run: bool) -> Result<ScanOut> {
    load(app)?;
    let _one = SCANNING.of(app).lock();
    let t0 = Instant::now();
    let st = load_settings(app);
    let off = app.off;
    // the last hour that is certainly complete (ingest gets two minutes to settle)
    let end = floor_to(at - 2 * MIN, HOUR, off);
    // the weeks the baseline looks back over, one more for the level each of them is scaled by, and two days to draw
    let from = end - ((st.weeks as Ms + 1) * 168 + 48) * HOUR;
    let p = Params { k: st.k(), min_volume: st.min_volume, weeks: st.weeks, tail_hours: ((end - floor_to(end, DAY, off)) / HOUR) as usize };
    let (ws, queries, errors) = watches(app, &st, from, end);
    let global_first = ws.iter().filter_map(|w| w.data.first()).min().unwrap_or(usize::MAX);
    let n = ws.first().map(|w| w.data.num.len()).unwrap_or(0);
    // less than three days of data: still learning what normal is
    let learning = global_first == usize::MAX || global_first + 72 > n;
    let open_now: ahash::AHashSet<String> = ENGINE.of(&app).lock().findings.iter().filter(|f| f.status == "open" && f.family == "level").map(|f| f.series_key.clone()).collect();
    let mut obs: Vec<(&Watch, &'static str, Obs)> = Vec::new();
    for w in &ws {
        if w.fills {
            obs.push((w, "forecast", forecast_draft(w, &st)));
            continue;
        }
        let pw = Params { min_volume: w.min_volume, ..p };
        let e = evaluate(&w.data, &pw, global_first);
        let bucket = if e.day { (end - p.tail_hours as Ms * HOUR - DAY, end - p.tail_hours as Ms * HOUR) } else { (end - HOUR, end) };
        let o = match e.outcome {
            Outcome::In => Obs::In,
            Outcome::Unknown => Obs::Unknown,
            _ => match draft(w, &e, &pw, bucket, off) {
                Some(f) if f.kind == "anomaly" && f.strength < OPEN_AT && !open_now.contains(&w.key) => Obs::Unknown,
                Some(mut f) => {
                    f.spark = spark(w, &pw, end, e.day);
                    Obs::Out(Box::new(f))
                }
                None => Obs::Unknown,
            },
        };
        let family = if matches!(e.outcome, Outcome::New(_)) { "new" } else { "level" };
        obs.push((w, family, o));
        // a series that has history is no longer new
        if family == "level" && !matches!(e.outcome, Outcome::Unknown) {
            obs.push((w, "new", Obs::In));
        }
    }
    let mut drafts: Vec<Finding> = obs.iter().filter_map(|(_, _, o)| if let Obs::Out(f) = o { Some((**f).clone()) } else { None }).collect();
    drafts.sort_by(|a, b| rank(&b.severity).cmp(&rank(&a.severity)).then(b.strength.partial_cmp(&a.strength).unwrap_or(std::cmp::Ordering::Equal)));
    let ms = |t0: Instant| t0.elapsed().as_secs_f64() * 1000.0;
    if dry_run {
        for f in drafts.iter_mut().filter(|f| rank(&f.severity) >= 2).take(EXPLAIN_TOP) {
            attach_explain(app, f);
        }
        return Ok(ScanOut { drafts, changes: vec![], watched: ws.len(), queries, ms: ms(t0), learning, bucket: end - HOUR });
    }
    let now = now_ms();
    let mut changes = Vec::new();
    let (mut opened, changed): (Vec<Finding>, Vec<Finding>) = {
        let mut e = ENGINE.of(&app).lock();
        let mut touched: Vec<String> = Vec::new();
        let mut opened: Vec<String> = Vec::new();
        for (w, family, o) in obs {
            let c = step(&mut e.findings, &w.key, family, o, now);
            if c != Change::Quiet {
                if let Some(f) = e.findings.iter().rev().find(|f| f.series_key == w.key && f.family == family) {
                    touched.push(f.id.clone());
                    if c == Change::Opened {
                        opened.push(f.id.clone());
                    }
                    changes.push((f.id.clone(), c));
                }
            }
        }
        // series that are no longer watched (a service that went away, a setting switched off)
        let keys: ahash::AHashSet<&str> = ws.iter().map(|w| w.key.as_str()).collect();
        for f in e.findings.iter_mut().filter(|f| f.status == "open" && !keys.contains(f.series_key.as_str()) && now - f.updated_at > DAY) {
            (f.status, f.resolved_at, f.updated_at) = ("resolved".into(), Some(now), now);
            touched.push(f.id.clone());
        }
        let pick = |ids: &[String]| e.findings.iter().filter(|f| ids.contains(&f.id)).cloned().collect::<Vec<_>>();
        (pick(&opened), pick(&touched))
    };
    store(app, &changed)?;
    // say where: for the strongest findings that just opened
    opened.sort_by(|a, b| rank(&b.severity).cmp(&rank(&a.severity)).then(b.strength.partial_cmp(&a.strength).unwrap_or(std::cmp::Ordering::Equal)));
    let mut explained = Vec::new();
    for mut f in opened.into_iter().filter(|f| rank(&f.severity) >= 2).take(EXPLAIN_TOP) {
        attach_explain(app, &mut f);
        if let Some(slot) = ENGINE.of(&app).lock().findings.iter_mut().find(|x| x.id == f.id) {
            slot.explain = f.explain.clone();
            explained.push(slot.clone());
        }
    }
    store(app, &explained)?;
    let took = ms(t0);
    let mut e = ENGINE.of(&app).lock();
    (e.last_scan, e.last_bucket, e.scan_ms, e.queries, e.watched, e.learning, e.errors) = (now, end - HOUR, took, queries, ws.len(), learning, errors);
    e.series = ws.iter().map(|w| json!({"key": w.key, "label": w.label, "group": w.group})).collect();
    Ok(ScanOut { drafts, changes, watched: ws.len(), queries, ms: took, learning, bucket: end - HOUR })
}

/// The background loop: one scan shortly after every hour closes (and after a start or a
/// change of settings). Between scans it only looks at the clock.
pub async fn run(app: Arc<App>) {
    let a = app.clone();
    match tokio::task::spawn_blocking(move || load(&a).and_then(|_| prune(&a))).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::error!("insights feed disabled: {e:#}");
            return;
        }
        Err(_) => return,
    }
    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(30));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut done: Ms = 0;
    let mut last_prune = now_ms();
    loop {
        iv.tick().await;
        if app.shutdown.load(Ordering::SeqCst) {
            return;
        }
        // while rollups are being rebuilt answers can be incomplete: do not judge on them
        if app.rebuilding.load(Ordering::SeqCst) {
            continue;
        }
        let now = now_ms();
        let bucket = floor_to(now - 2 * MIN, HOUR, app.off);
        let force = FORCE.of(&app).swap(false, Ordering::SeqCst);
        if bucket == done && !force {
            continue;
        }
        let a = app.clone();
        let res = tokio::task::spawn_blocking(move || if load_settings(&a).enabled { scan(&a, now, false).map(Some) } else { Ok(None) }).await;
        match res {
            Ok(Ok(Some(s))) => {
                let opened = s.changes.iter().filter(|c| c.1 == Change::Opened).count();
                tracing::debug!("insights: {} series, {} queries, {:.0} ms, {} new findings", s.watched, s.queries, s.ms, opened);
            }
            Ok(Ok(None)) => {}
            Ok(Err(e)) => tracing::warn!("insights scan failed: {e:#}"),
            Err(_) => {}
        }
        done = bucket;
        if now - last_prune > DAY {
            last_prune = now;
            let a = app.clone();
            tokio::task::spawn_blocking(move || prune(&a).ok());
        }
    }
}

// ------------------------------------------------------------------------ api

fn status_json(e: &Engine, st: &Settings, off: Ms) -> J {
    let next = floor_to(now_ms() - 2 * MIN, HOUR, off) + HOUR + 2 * MIN;
    json!({"enabled": st.enabled, "last_scan": if e.last_scan > 0 { json!(e.last_scan) } else { J::Null }, "next_scan": next, "last_bucket": if e.last_bucket > 0 { json!(e.last_bucket) } else { J::Null },
           "scan_ms": num((e.scan_ms * 10.0).round() / 10.0), "queries": e.queries, "watched": e.watched, "learning": e.learning, "errors": e.errors})
}

#[derive(Deserialize)]
pub struct ListQ {
    /// open (default) | resolved | dismissed | all
    status: Option<String>,
    severity: Option<String>,
    from: Option<f64>,
    to: Option<f64>,
    limit: Option<usize>,
}

/// `GET /api/insights/findings[?project=]`: with a project, that project's findings only.
pub async fn list(St(app): St, scope: crate::projects::Scope, Query(q): Query<ListQ>) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let st = load_settings(&app);
        let e = ENGINE.of(&app).lock();
        let status = q.status.as_deref().unwrap_or("open");
        let min_rank = q.severity.as_deref().map(rank).unwrap_or(1);
        let mut v: Vec<&Finding> = e
            .findings
            .iter()
            .filter(|f| status == "all" || f.status == status)
            .filter(|f| rank(&f.severity) >= min_rank)
            .filter(|f| scope.project.is_none() || f.project == scope.project)
            .filter(|f| q.from.is_none_or(|t| f.updated_at >= t as Ms) && q.to.is_none_or(|t| f.started_at < t as Ms))
            .collect();
        // open first by how much they matter, then the most recent
        v.sort_by(|a, b| (b.status == "open").cmp(&(a.status == "open")).then(if a.status == "open" { rank(&b.severity).cmp(&rank(&a.severity)) } else { std::cmp::Ordering::Equal }).then(b.updated_at.cmp(&a.updated_at)));
        let count = |s: &str| e.findings.iter().filter(|f| f.status == s).count();
        Ok(json!({
            "findings": v.iter().take(q.limit.unwrap_or(50).clamp(1, 500)).collect::<Vec<_>>(),
            "counts": {"open": count("open"), "resolved": count("resolved"), "dismissed": count("dismissed"),
                       "critical": e.findings.iter().filter(|f| f.status == "open" && f.severity == "critical").count(),
                       "warning": e.findings.iter().filter(|f| f.status == "open" && f.severity == "warning").count()},
            "status": status_json(&e, &st, app.off),
        }))
    })
    .await?;
    Ok(Json(out))
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "no such finding".into())
}

pub async fn detail(St(app): St, Path(id): Path<String>) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let found = ENGINE.of(&app).lock().findings.iter().find(|f| f.id == id).cloned();
        let Some(mut f) = found else { return Ok(None) };
        // one that opened in a scan too busy to explain everything: say where now, and keep it
        if f.explain.is_null() && f.bucket != 0 && matches!(f.kind.as_str(), "anomaly" | "stopped") {
            attach_explain(&app, &mut f);
            if let Some(slot) = ENGINE.of(&app).lock().findings.iter_mut().find(|x| x.id == f.id) {
                slot.explain = f.explain.clone();
            }
            store(&app, std::slice::from_ref(&f)).ok();
        }
        Ok(Some(serde_json::to_value(&f).unwrap_or(J::Null)))
    })
    .await?;
    out.map(Json).ok_or_else(not_found)
}

pub async fn dismiss(St(app): St, Path(id): Path<String>) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let now = now_ms();
        let f = {
            let mut e = ENGINE.of(&app).lock();
            let Some(f) = e.findings.iter_mut().find(|f| f.id == id) else { return Ok(None) };
            if f.status != "dismissed" {
                // dismissed while still out of range: quiet until it has been back to normal
                f.active = f.status == "open";
                (f.status, f.dismissed_at, f.updated_at) = ("dismissed".into(), Some(now), now);
            }
            f.clone()
        };
        store(&app, std::slice::from_ref(&f))?;
        Ok(Some(serde_json::to_value(&f)?))
    })
    .await?;
    out.map(Json).ok_or_else(not_found)
}

/// The body of an alert rule that would catch this finding. Nothing is created: the caller
/// shows it, lets the person adjust it, and sends it to `POST /api/alerts`.
pub fn alert_rule(f: &Finding) -> J {
    let mut series = vec![json!({"key": "a", "dataset": f.series.dataset, "agg": f.series.agg, "field": f.series.field, "filter": f.series.filter_str()})];
    let mut query = json!({});
    let pct = f.denominator.is_some();
    if let Some(d) = &f.denominator {
        series.push(json!({"key": "b", "dataset": d.dataset, "agg": d.agg, "field": d.field, "filter": d.filter_str()}));
        query["formulas"] = json!([{"expr": "a / b * 100", "label": f.label}]);
    }
    query["series"] = json!(series);
    let scale = if pct { 100.0 } else { 1.0 };
    let round = |v: f64| if v.abs() >= 100.0 { v.round() } else if v.abs() >= 10.0 { (v * 10.0).round() / 10.0 } else { (v * 100.0).round() / 100.0 };
    let (op, threshold, window_s, note) = match (f.kind.as_str(), &f.expected) {
        ("forecast", _) => ("above", 90.0, 300, "A fixed line at 90% full. The feed's forecast looks at the trend instead; keep both if you want an early warning and a last call.".to_string()),
        (_, Some(x)) => {
            let below = f.direction == "below";
            let window = if f.grain == "day" { 86_400 } else { 3600 };
            (
                if below { "below" } else { "above" },
                round(if below { x.low } else { x.high } * scale),
                window,
                format!(
                    "The threshold is the {} edge of what was normal for this {} ({}–{}{}). An alert uses one fixed line and does not follow the daily and weekly pattern the way the feed does: adjust it before saving.",
                    if below { "lower" } else { "upper" },
                    f.grain,
                    fmt_n(round(x.low * scale)),
                    fmt_n(round(x.high * scale)),
                    if pct { "%" } else { "" }
                ),
            )
        }
        _ => ("above", round(f.value.unwrap_or(0.0) * scale), 3600, "There was no earlier data to take a threshold from: the value seen is used. Adjust it before saving.".to_string()),
    };
    json!({
        "rule": {
            "name": format!("{} {} the usual range", f.label, if f.kind == "forecast" { "above 90%, not in".to_string() } else { "outside".to_string() }).replace(" above 90%, not in the usual range", " above 90%"),
            "query": query,
            "condition": {"op": op, "threshold": threshold},
            "window_s": window_s,
            "interval_s": if window_s >= 3600 { 300 } else { 60 },
            "for_s": 0,
            "no_data": if f.kind == "stopped" { "alert" } else { "ok" },
            "severity": if f.severity == "info" { "warning" } else { f.severity.as_str() },
            "channels": [],
            "enabled": true,
            "message": "",
        },
        "note": note,
        "from_finding": f.id,
    })
}

pub async fn as_alert(St(app): St, Path(id): Path<String>) -> Res {
    let out = blocking(move || {
        load(&app)?;
        Ok(ENGINE.of(&app).lock().findings.iter().find(|f| f.id == id).map(alert_rule))
    })
    .await?;
    out.map(Json).ok_or_else(not_found)
}

pub async fn get_settings(St(app): St) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let st = load_settings(&app);
        let e = ENGINE.of(&app).lock();
        Ok(json!({"settings": st, "series": e.series, "status": status_json(&e, &st, app.off)}))
    })
    .await?;
    Ok(Json(out))
}

/// `PUT /api/insights/settings`: any subset of the settings; the rest are kept.
pub async fn put_settings(St(app): St, Json(body): Json<J>) -> Res {
    let out = blocking(move || {
        let mut merged = serde_json::to_value(load_settings(&app))?;
        let patch = body.get("settings").unwrap_or(&body);
        if let (Some(m), Some(b)) = (merged.as_object_mut(), patch.as_object()) {
            for (k, v) in b {
                if !m.contains_key(k) {
                    bail!("unknown setting '{k}'");
                }
                m.insert(k.clone(), v.clone());
            }
        }
        let st = serde_json::from_value::<Settings>(merged).map_err(|e| anyhow!("bad settings: {e}"))?.tidy()?;
        app.db.kv_set("insights_settings", &serde_json::to_string(&st)?)?;
        FORCE.of(&app).store(true, Ordering::SeqCst);
        Ok(json!({"settings": st}))
    })
    .await?;
    Ok(Json(out))
}

/// `POST /api/insights/scan` `{"at"?: ms, "dry_run"?: bool}`: look now instead of waiting
/// for the hour. With `at`, judge as of that moment; with `dry_run`, only report.
pub async fn scan_now(St(app): St, body: Option<Json<J>>) -> Res {
    let b = body.map(|b| b.0).unwrap_or(J::Null);
    let out = blocking(move || {
        let now = now_ms();
        let at = b.get("at").and_then(|v| v.as_f64()).map(|x| x as Ms).unwrap_or(now).min(now);
        let dry = b.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
        if at < now - 5 * MIN && !dry {
            bail!("a scan of the past must be a dry run (\"dry_run\": true): the feed itself only moves forward");
        }
        let s = scan(&app, at, dry)?;
        Ok(json!({
            "dry_run": dry, "bucket": s.bucket, "watched": s.watched, "queries": s.queries, "learning": s.learning,
            "out_of_range": s.drafts,
            "changes": s.changes.iter().map(|(id, c)| json!({"id": id, "change": format!("{c:?}").to_lowercase()})).collect::<Vec<_>>(),
            "ms": num((s.ms * 10.0).round() / 10.0),
        }))
    })
    .await?;
    Ok(Json(out))
}

/// `GET /api/insights/examples`: what this installation has, so the page can offer
/// questions about its own events and services next to the standard ones.
pub async fn examples(St(app): St) -> Res {
    let t0 = Instant::now();
    let mut out = blocking(move || {
        let now = now_ms();
        let (from, to) = (floor_to(now - 7 * DAY, HOUR, app.off), now);
        let table = |q: J| -> Vec<(String, f64)> {
            let run = || -> Result<J> {
                let req: crate::query::BatchReq = serde_json::from_value(json!({"from": from, "to": to, "queries": [q]}))?;
                crate::query::answer_quiet(&app, &req.queries[0], &req)
            };
            run().ok().and_then(|o| o["rows"].as_array().map(|a| a.iter().filter_map(|r| Some((r[0].as_str()?.to_string(), r[1].as_f64()?))).collect())).unwrap_or_default()
        };
        let list = |v: Vec<(String, f64)>, key: &str| -> Vec<J> { v.into_iter().filter(|x| !x.0.is_empty()).map(|(n, c)| json!({key: n, "count": num(c)})).collect() };
        let events = table(json!({"id": "e", "shape": "table", "series": [{"key": "a", "dataset": "events", "agg": "count"}], "group_by": ["name"], "limit": 30}));
        let standard = ["pageview", "engage", "web_vital", "js_error", "outbound", "download"];
        let has = |n: &str| events.iter().any(|e| e.0 == n);
        let services = table(json!({"id": "s", "shape": "table", "series": [{"key": "a", "dataset": "requests", "agg": "count"}], "group_by": ["service"], "limit": 8}));
        let log_services = table(json!({"id": "l", "shape": "table", "series": [{"key": "a", "dataset": "logs", "agg": "count"}], "group_by": ["service"], "limit": 8}));
        let monitors = table(json!({"id": "c", "shape": "table", "series": [{"key": "a", "dataset": "checks", "agg": "count"}], "group_by": ["monitor"], "limit": 8}));
        let users = app.db.read(&format!("SELECT count(*) FROM (SELECT 1 FROM events WHERE ts >= {} AND user_id <> '' LIMIT 1)", now - DAY)).ok().and_then(|t| t.rows.first().and_then(|r| r[0].as_i64())).unwrap_or(0) > 0;
        Ok(json!({
            "from": from, "to": to,
            "standard": {"pageview": has("pageview"), "js_error": has("js_error"), "web_vital": has("web_vital"), "outbound": has("outbound"), "engage": has("engage")},
            "events": list(events.iter().filter(|e| !standard.contains(&e.0.as_str())).take(8).cloned().collect(), "name"),
            "services": list(services, "service"),
            "log_services": list(log_services, "service"),
            "monitors": list(monitors, "monitor"),
            "users": users,
            // what can link the two sides of the house in this installation's data
            "joins": {
                "requests": J::Null,
                "logs": super::impact::log_join_keys(&app, from, to),
                "note": "Requests carry no visitor, session or user id, so they are compared by time. Log lines can be linked to people when they carry a user or session id in their attributes.",
            },
        }))
    })
    .await?;
    out["ms"] = ms_since(t0);
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> Params {
        Params { k: 3.5, min_volume: 20.0, weeks: 6, tail_hours: 0 }
    }

    /// `weeks` of hourly counts with a daily and weekly shape; `scale` sets the volume.
    fn shaped(weeks: usize, scale: f64) -> Vec<Option<f64>> {
        (0..weeks * 168)
            .map(|i| {
                let (hour, day) = (i % 24, (i / 24) % 7);
                let base = if (9..18).contains(&hour) { 40.0 } else { 6.0 };
                Some((base * if day >= 5 { 0.4 } else { 1.0 } * scale).round())
            })
            .collect()
    }

    fn count(num: Vec<Option<f64>>) -> SeriesData {
        SeriesData { kind: Kind::Count, num, den: None, day_ok: true }
    }

    #[test]
    fn a_normal_hour_is_in_band_whatever_the_time_of_week() {
        for cut in [0usize, 5, 30, 100, 150] {
            let mut v = shaped(7, 10.0);
            v.truncate(v.len() - cut);
            let e = evaluate(&count(v), &params(), 0);
            assert_eq!(e.outcome, Outcome::In, "cut {cut}: {e:?}");
            assert_eq!(e.basis, Basis::HourOfWeek);
        }
    }

    #[test]
    fn a_steady_trend_is_followed_but_a_drop_is_not_explained_away() {
        // the same weekly shape, growing 1% a day (7% a week)
        let grow = |v: Vec<Option<f64>>| -> Vec<Option<f64>> { v.into_iter().enumerate().map(|(i, x)| x.map(|x| (x * 1.01f64.powf(i as f64 / 24.0)).round())).collect() };
        for cut in [58usize, 82, 106] {
            // ends on a weekday afternoon
            let mut v = grow(shaped(8, 10.0));
            v.truncate(v.len() - cut);
            let d = count(v.clone());
            let e = evaluate(&d, &params(), 0);
            assert_eq!(e.outcome, Outcome::In, "cut {cut}: {e:?}");
            let i = v.len() - 1;
            let now = v[i].unwrap();
            // what is expected has moved with the series…
            let median = e.band.unwrap().median;
            assert!((median - now).abs() < 0.08 * now, "cut {cut}: expected {median}, is {now}");
            // …where the plain median of the same hour in earlier weeks is a month behind
            let mut past: Vec<f64> = stats::season_slots(i, 168, 0, 6).iter().map(|j| v[*j].unwrap()).collect();
            assert!(stats::median(&mut past).unwrap() < 0.85 * now, "cut {cut}");
        }
        // two weeks of history (the same hour on earlier days is the baseline): also followed
        let v: Vec<Option<f64>> = grow(shaped(2, 10.0)).into_iter().take(2 * 168 - 3 * 24 - 10).collect();
        let e = evaluate(&count(v.clone()), &params(), 0);
        assert_eq!((e.outcome, e.basis), (Outcome::In, Basis::HourOfDay), "{e:?}");
        // a real drop on top of the trend is still a drop, and stays one the next day
        let mut v = grow(shaped(8, 10.0));
        v.truncate(8 * 168 - 24 * 5 - 10);
        let n = v.len();
        for x in v[n - 30..].iter_mut() {
            *x = Some((x.unwrap() * 0.35).round());
        }
        assert!(matches!(evaluate(&count(v), &params(), 0).outcome, Outcome::Out(Verdict::Below(_))));
    }

    #[test]
    fn a_drop_is_found_and_described() {
        let mut v = shaped(7, 10.0);
        v.truncate(7 * 168 - 24 * 5 - 10); // ends Tuesday 1 pm–2 pm (day index 1, hour 13)
        let i = v.len() - 1;
        assert_eq!((i % 24, (i / 24) % 7), (13, 1));
        v[i] = Some(150.0);
        let d = count(v);
        let e = evaluate(&d, &params(), 0);
        assert!(matches!(e.outcome, Outcome::Out(Verdict::Below(_))), "{e:?}");
        assert_eq!(e.band.unwrap().median, 400.0);
        // 1970-01-01 was a Thursday: an hour starting Tuesday 13:00 UTC
        let bucket = 5 * DAY + 13 * HOUR;
        let w = Watch { key: "event:signup".into(), project: None, label: "Sign-ups".into(), group: "events", unit: Unit::Plain, bad: Bad::Down, series: SeriesIn::new("events", "count", None, "name:signup"), denominator: None, min_volume: 20.0, data: d, fills: false };
        let f = draft(&w, &e, &params(), (bucket, bucket + HOUR), 0).unwrap();
        assert_eq!(f.sentence, "Sign-ups are 63% below a normal Tuesday 1 pm: 150 vs 260–540 expected.");
        assert_eq!((f.kind.as_str(), f.direction.as_str(), f.severity.as_str(), f.grain.as_str()), ("anomaly", "below", "warning", "hour"));
        // the same drop in something where down is good news is only worth a note
        let w2 = Watch { bad: Bad::Up, ..w };
        assert_eq!(draft(&w2, &e, &params(), (bucket, bucket + HOUR), 0).unwrap().severity, "info");
    }

    #[test]
    fn data_that_stops_is_its_own_finding() {
        let mut v = shaped(7, 10.0);
        v.truncate(7 * 168 - 24 * 5 - 10);
        let i = v.len() - 1;
        v[i] = Some(0.0);
        let d = count(v);
        let e = evaluate(&d, &params(), 0);
        assert_eq!(e.outcome, Outcome::Out(Verdict::Stopped));
        let w = Watch { key: "web:pageviews".into(), project: None, label: "Pageviews".into(), group: "web", unit: Unit::Plain, bad: Bad::Down, series: SeriesIn::new("events", "count", None, "name:pageview"), denominator: None, min_volume: 20.0, data: d, fills: false };
        let b = 5 * DAY + 13 * HOUR;
        let f = draft(&w, &e, &params(), (b, b + HOUR), 0).unwrap();
        assert_eq!(f.sentence, "No pageviews arrived between 1 pm and 2 pm: 260–540 is normal for Tuesday 1 pm.");
        assert_eq!((f.kind.as_str(), f.severity.as_str()), ("stopped", "critical"));
    }

    #[test]
    fn small_series_are_judged_by_the_day() {
        // about 1 an hour at night, 4 by day: never 20 in an hour, about 60 a weekday
        let mut v = shaped(7, 0.1);
        v.truncate(7 * 168 - 48); // the last complete day is a weekday
        let e = evaluate(&count(v.clone()), &params(), 0);
        assert_eq!((e.outcome, e.day), (Outcome::In, true));
        assert_eq!(e.basis, Basis::Weekday);
        // the last complete day has a third of its usual count
        let n = v.len();
        for x in v[n - 24..].iter_mut() {
            *x = Some((x.unwrap() / 4.0).floor());
        }
        let e = evaluate(&count(v.clone()), &params(), 0);
        assert!(e.day && matches!(e.outcome, Outcome::Out(Verdict::Below(_))), "{e:?}");
        // unique visitors cannot be added up over hours: not judged by the day
        let e = evaluate(&SeriesData { day_ok: false, ..count(v) }, &params(), 0);
        assert_eq!(e.outcome, Outcome::Unknown);
        // truly tiny: a handful a day is never judged
        let tiny: Vec<Option<f64>> = (0..7 * 168).map(|i| Some(if i % 12 == 0 { 1.0 } else { 0.0 })).collect();
        assert_eq!(evaluate(&count(tiny), &params(), 0).outcome, Outcome::Unknown);
    }

    #[test]
    fn young_and_new_series() {
        // ten days of history: not enough weeks, so the same hour on earlier days is the baseline
        let v: Vec<Option<f64>> = shaped(7, 10.0)[..240].iter().map(|x| Some(x.unwrap())).collect();
        let mut padded: Vec<Option<f64>> = vec![None; 400];
        padded.extend(v);
        let e = evaluate(&count(padded.clone()), &params(), 400);
        assert_eq!(e.basis, Basis::HourOfDay);
        // two days of history on a new installation: nothing is said
        let mut two: Vec<Option<f64>> = vec![None; 600];
        two.extend(vec![Some(300.0); 40]);
        assert_eq!(evaluate(&count(two.clone()), &params(), 600).outcome, Outcome::Unknown);
        // a series that began today on an installation with weeks of data is new
        let mut new: Vec<Option<f64>> = vec![None; 630];
        new.extend(vec![Some(30.0); 10]);
        assert_eq!(evaluate(&count(new.clone()), &params(), 0).outcome, Outcome::New(300.0));
        // …but not while the installation itself is three days old
        assert_eq!(evaluate(&count(new), &params(), 600).outcome, Outcome::Unknown);
        // no data at all
        assert_eq!(evaluate(&count(vec![None; 100]), &params(), 0).outcome, Outcome::Unknown);
    }

    #[test]
    fn rates_need_volume_behind_them() {
        // error rate around 1% on ~1000 requests an hour
        let n = 7 * 168;
        let den: Vec<Option<f64>> = vec![Some(1000.0); n];
        let mut num: Vec<Option<f64>> = (0..n).map(|i| Some(9.0 + (i % 3) as f64)).collect();
        let mk = |num: &Vec<Option<f64>>, den: &Vec<Option<f64>>| SeriesData { kind: Kind::Ratio, num: num.clone(), den: Some(den.clone()), day_ok: true };
        assert_eq!(evaluate(&mk(&num, &den), &params(), 0).outcome, Outcome::In);
        num[n - 1] = Some(80.0);
        let e = evaluate(&mk(&num, &den), &params(), 0);
        assert!(matches!(e.outcome, Outcome::Out(Verdict::Above(_))) && (e.value.unwrap() - 0.08).abs() < 1e-12, "{e:?}");
        // the same 8% on a dozen requests is not judged by the hour
        let mut den2 = den.clone();
        (num[n - 1], den2[n - 1]) = (Some(1.0), Some(12.0));
        let e = evaluate(&mk(&num, &den2), &params(), 0);
        assert!(e.day || e.outcome == Outcome::Unknown, "{e:?}");
        assert!(!matches!(e.outcome, Outcome::Out(_)), "{e:?}");
    }

    fn out(key: &str, bucket: Ms, sev: &str) -> Obs {
        Obs::Out(Box::new(Finding {
            id: format!("f{bucket}"), series_key: key.into(), project: None, family: "level".into(), kind: "anomaly".into(), status: "open".into(), severity: sev.into(), direction: "below".into(),
            label: "Sign-ups".into(), group: "events".into(), sentence: format!("at {bucket}"), value: Some(9.0), expected: Some(Expected { low: 21.0, high: 27.0, median: 24.0 }), unit: Unit::Plain,
            grain: "hour".into(), basis: "hour_of_week".into(), bucket, bucket_end: bucket + HOUR, started_at: 0, updated_at: 0, resolved_at: None, dismissed_at: None, active: false, buckets: 1, strength: 1.2,
            series: SeriesIn::new("events", "count", None, "name:signup"), denominator: None, spark: J::Null, explain: J::Null, forecast: J::Null,
        }))
    }

    #[test]
    fn one_finding_per_anomaly_with_recovery_and_cooldown() {
        let mut f: Vec<Finding> = Vec::new();
        let t = 1_800_000_000_000;
        assert_eq!(step(&mut f, "s", "level", out("s", t, "warning"), t), Change::Opened);
        // the next hours are still out: the same finding is updated, and keeps the worst severity
        assert_eq!(step(&mut f, "s", "level", out("s", t + HOUR, "critical"), t + HOUR), Change::Updated);
        assert_eq!(step(&mut f, "s", "level", out("s", t + 2 * HOUR, "warning"), t + 2 * HOUR), Change::Updated);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].buckets, f[0].severity.as_str(), f[0].sentence.as_str(), f[0].started_at), (3, "critical", &*format!("at {}", t + 2 * HOUR), t));
        // a scan of the same hour again changes nothing that counts
        step(&mut f, "s", "level", out("s", t + 2 * HOUR, "warning"), t + 2 * HOUR + MIN);
        assert_eq!(f[0].buckets, 3);
        // an hour that cannot be judged leaves it open; back in the band resolves it
        assert_eq!(step(&mut f, "s", "level", Obs::Unknown, t + 3 * HOUR), Change::Quiet);
        assert_eq!(f[0].status, "open");
        assert_eq!(step(&mut f, "s", "level", Obs::In, t + 4 * HOUR), Change::Resolved);
        assert_eq!((f[0].status.as_str(), f[0].resolved_at), ("resolved", Some(t + 4 * HOUR)));
        // flapping straight back out is not a new finding within the cool-down…
        assert_eq!(step(&mut f, "s", "level", out("s", t + 5 * HOUR, "warning"), t + 5 * HOUR), Change::Quiet);
        // …but later it is
        assert_eq!(step(&mut f, "s", "level", out("s", t + 11 * HOUR, "warning"), t + 11 * HOUR), Change::Opened);
        assert_eq!(f.len(), 2);
        // another series is independent
        assert_eq!(step(&mut f, "other", "level", out("other", t, "info"), t + 11 * HOUR), Change::Opened);
        // nothing confirms it for more than a day: it is let go
        assert_eq!(step(&mut f, "other", "level", Obs::Unknown, t + 11 * HOUR + DAY + 1), Change::Resolved);
    }

    #[test]
    fn dismissed_stays_quiet_until_it_is_over() {
        let mut f: Vec<Finding> = Vec::new();
        let t = 1_800_000_000_000;
        step(&mut f, "s", "level", out("s", t, "warning"), t);
        // what the dismiss endpoint does
        (f[0].status, f[0].dismissed_at, f[0].active) = ("dismissed".into(), Some(t + MIN), true);
        for h in 1..30 {
            assert_eq!(step(&mut f, "s", "level", out("s", t + h * HOUR, "critical"), t + h * HOUR), Change::Quiet, "hour {h}");
        }
        assert_eq!(f.len(), 1);
        // back to normal ends the episode; after that a new anomaly is a new finding
        assert_eq!(step(&mut f, "s", "level", Obs::In, t + 30 * HOUR), Change::Quiet);
        assert!(!f[0].active);
        assert_eq!(step(&mut f, "s", "level", out("s", t + 31 * HOUR, "warning"), t + 31 * HOUR), Change::Opened);
    }

    #[test]
    fn a_filling_disk_is_forecast() {
        // 81% and growing 1.2 points a day
        let n = 8 * 168;
        let num: Vec<Option<f64>> = (0..n).map(|i| Some(81.0 - 1.2 * (n - 1 - i) as f64 / 24.0)).collect();
        let w = Watch { key: "disk:system.disk.used_pct:host-a".into(), project: None, label: "Disk on host-a".into(), group: "hosts", unit: Unit::Percent, bad: Bad::Up, series: SeriesIn::new("metrics", "max", Some("value"), "name:system.disk.used_pct host:host-a"), denominator: None, min_volume: 1.0, data: SeriesData { kind: Kind::Level, num, den: None, day_ok: false }, fills: true };
        let Obs::Out(f) = forecast_draft(&w, &Settings::default()) else { panic!("no forecast") };
        assert_eq!(f.sentence, "Disk on host-a is 81% full and growing 1.2 points a day: about 16 days left at this rate.");
        assert_eq!((f.kind.as_str(), f.family.as_str(), f.severity.as_str()), ("forecast", "forecast", "info"));
        let rule = alert_rule(&f);
        assert_eq!((rule["rule"]["condition"]["op"].as_str(), rule["rule"]["condition"]["threshold"].as_f64(), rule["rule"]["name"].as_str()), (Some("above"), Some(90.0), Some("Disk on host-a above 90%")));
        // a disk that is level is not a finding, and resolves one
        let flat = Watch { data: SeriesData { kind: Kind::Level, num: vec![Some(43.0); n], den: None, day_ok: false }, ..w };
        assert!(matches!(forecast_draft(&flat, &Settings::default()), Obs::In));
    }

    #[test]
    fn a_finding_becomes_an_alert_rule_body() {
        let Obs::Out(mut f) = out("svc:api:errors", 0, "critical") else { unreachable!() };
        (f.direction, f.label) = ("above".into(), "Error rate of api".into());
        f.expected = Some(Expected { low: 0.002, high: 0.031, median: 0.01 });
        f.series = SeriesIn::new("requests", "count", None, "service:api status_class:5xx");
        f.denominator = Some(SeriesIn::new("requests", "count", None, "service:api"));
        let r = alert_rule(&f);
        assert_eq!(r["rule"]["query"]["formulas"][0]["expr"], "a / b * 100");
        assert_eq!(r["rule"]["condition"], json!({"op": "above", "threshold": 3.1}));
        assert_eq!(r["rule"]["query"]["series"][1]["filter"], "service:api");
        assert_eq!(r["rule"]["window_s"], 3600);
        // the body is one POST /api/alerts accepts as it is
        let rule = crate::alerts::normalise(&r["rule"], "x", None, true).unwrap();
        assert_eq!(rule.name, "Error rate of api outside the usual range");
        assert!(rule.channels.is_empty());
    }

    #[test]
    fn settings_are_checked() {
        let st = Settings { weeks: 40, min_volume: 0.0, ..Settings::default() }.tidy().unwrap();
        assert_eq!((st.weeks, st.min_volume), (8, 1.0));
        assert!(Settings { sensitivity: "wild".into(), ..Settings::default() }.tidy().is_err());
        let pin = |agg: &str| Pinned { id: String::new(), label: " Checkouts ".into(), series: SeriesIn::new("events", agg, None, "name:checkout"), denominator: None, bad: None };
        let st = Settings { pinned: vec![pin("count")], ..Settings::default() }.tidy().unwrap();
        assert!(st.pinned[0].id.starts_with('p') && st.pinned[0].label == "Checkouts");
        assert!(Settings { pinned: vec![pin("median")], ..Settings::default() }.tidy().is_err());
        // an older stored document without newer fields still loads
        let old: Settings = serde_json::from_str("{\"sensitivity\":\"high\"}").unwrap();
        assert_eq!((old.k(), old.enabled, old.weeks), (2.5, true, 6));
        assert_eq!(slot_words(5 * DAY + 14 * HOUR, 0, Basis::HourOfWeek), "Tuesday 2 pm");
        assert_eq!(slot_words(5 * DAY + 14 * HOUR, 11 * HOUR, Basis::HourOfWeek), "Wednesday 1 am");
        assert_eq!(hour_words(0, 0), "12 am");
    }
}
