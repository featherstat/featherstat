//! Protecting ingest: rate limits, per-site origin allowlists, the rows-per-second
//! circuit breaker, counters of what was dropped and why — and the settings behind
//! them (plus the scrubbing, privacy and retention settings, which are stored and
//! served the same way).
//!
//! Storage is two small tables created here (not in `schema::ddl()`, which would force
//! a rollup rebuild on every existing database): `meta_sites (id, doc)` and
//! `meta_settings (id, doc)`. The effective settings are flags / environment variables
//! overlaid with whatever was saved through the API, kept in memory as one snapshot
//! that the ingest path reads without touching the database.

use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::db::{quote, Db, V};
use crate::schema::{Ms, DAY};
use crate::scrub::{ScrubCfg, Scrubber};
use ahash::AHashMap;
use anyhow::{anyhow, bail, Result};
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// ------------------------------------------------------------------- settings

/// The basics as flags / environment variables of `featherstat serve`. Everything here
/// (and more) can also be changed at runtime through `PUT /api/admin/settings`; a value
/// saved there wins over the flag.
#[derive(clap::Args, Clone, Debug, Default)]
pub struct ProtectArgs {
    /// Beacons per second one client address may send to /e, as `rate` or `rate:burst` (0 = no limit; default 50:200)
    #[arg(long, env = "FEATHERSTAT_BEACON_RATE_IP")]
    pub beacon_rate_ip: Option<String>,
    /// Beacons per second accepted for one site, as `rate` or `rate:burst` (0 = no limit; default 2000:6000)
    #[arg(long, env = "FEATHERSTAT_BEACON_RATE_SITE")]
    pub beacon_rate_site: Option<String>,
    /// Requests per second one client address may send to /api/ingest/*, as `rate` or `rate:burst` (default 0 = no limit)
    #[arg(long, env = "FEATHERSTAT_INGEST_RATE_IP")]
    pub ingest_rate_ip: Option<String>,
    /// Circuit breaker: rows per second accepted over all ingest endpoints (0 = off; default 50000)
    #[arg(long, env = "FEATHERSTAT_MAX_ROWS_PER_S")]
    pub max_rows_per_s: Option<f64>,
    /// Share of traces whose spans are stored, in percent (default 100; 0 stores none)
    #[arg(long, env = "FEATHERSTAT_TRACE_SAMPLE")]
    pub trace_sample: Option<f64>,
    /// Drop beacons whose `site` is not a registered site (true/false; default false)
    #[arg(long, env = "FEATHERSTAT_KNOWN_SITES_ONLY")]
    pub known_sites_only: Option<String>,
    /// Do not record browsers that send `Sec-GPC: 1` (true/false; default true)
    #[arg(long, env = "FEATHERSTAT_HONOR_GPC")]
    pub honor_gpc: Option<String>,
    /// Do not record browsers that send `DNT: 1` (true/false; default false)
    #[arg(long, env = "FEATHERSTAT_HONOR_DNT")]
    pub honor_dnt: Option<String>,
    /// Scrubbing at ingest: `off`, or the built-in detectors to run, e.g. `email,jwt,token,secret,card`
    /// (`+ip` / `-email` adjust the defaults)
    #[arg(long, env = "FEATHERSTAT_SCRUB")]
    pub scrub: Option<String>,
    /// Raw-row retention per dataset in days, e.g. `logs=14,requests=30,events=400`
    /// (datasets not named follow FEATHERSTAT_RAW_RETENTION_DAYS; 0 = keep)
    #[arg(long, env = "FEATHERSTAT_RETENTION")]
    pub retention: Option<String>,
}

fn truthy(s: &str) -> Result<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" | "" => Ok(false),
        other => bail!("expected true or false, got '{other}'"),
    }
}

/// `rate` or `rate:burst` (burst defaults to four seconds' worth).
fn rate_spec(s: &str) -> Result<(f64, f64)> {
    let (r, b) = match s.split_once(':') {
        Some((r, b)) => (r.trim().parse::<f64>()?, Some(b.trim().parse::<f64>()?)),
        None => (s.trim().parse::<f64>()?, None),
    };
    if !(r >= 0.0 && r.is_finite()) || matches!(b, Some(b) if !(b >= 0.0 && b.is_finite())) {
        bail!("a rate must be a number >= 0");
    }
    Ok((r, b.unwrap_or(r * 4.0).max(r)))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct IngestCfg {
    /// `/e`: beacons per second per client address (token bucket; 0 = no limit).
    pub beacon_ip_rate: f64,
    pub beacon_ip_burst: f64,
    /// `/e`: beacons per second per site.
    pub beacon_site_rate: f64,
    pub beacon_site_burst: f64,
    /// `/api/ingest/*`: requests per second per client address (0 = no limit).
    pub api_ip_rate: f64,
    pub api_ip_burst: f64,
    /// Circuit breaker: rows per second over every ingest endpoint (0 = off) …
    pub max_rows_per_s: f64,
    /// … averaged over this many seconds, and how long it stays open once tripped.
    pub breaker_window_s: f64,
    pub breaker_cooldown_s: f64,
    /// Beacons naming a site that is not registered are dropped.
    pub known_sites_only: bool,
    pub filter_bots: bool,
    pub filter_referrer_spam: bool,
    /// Requests that say of themselves that they come from a machine (`From`, `CF-Worker`, synthetic-monitoring headers).
    pub filter_datacenter: bool,
    /// More referrer hosts to drop beacons from (`example.com` also covers its subdomains).
    pub blocked_referrers: Vec<String>,
    /// Do not record browsers that send `Sec-GPC: 1` / `DNT: 1` (a site can override either).
    pub honor_gpc: bool,
    pub honor_dnt: bool,
    /// Rows with a `ts` older than this are rejected (0 = any age).
    pub max_event_age_days: i64,
    /// How long an `Idempotency-Key` / row `id` is remembered, seconds.
    pub idempotency_window_s: i64,
    /// OTLP exports are de-duplicated by a hash of their body for this long (0 = off).
    pub otlp_dedupe_window_s: i64,
    /// Share of traces whose spans are stored, in percent (0 = none). A trace is kept whole
    /// or not at all; `requests` and error logs come from every span either way.
    pub trace_sample_pct: f64,
}

impl Default for IngestCfg {
    fn default() -> Self {
        IngestCfg {
            beacon_ip_rate: 50.0,
            beacon_ip_burst: 200.0,
            beacon_site_rate: 2000.0,
            beacon_site_burst: 6000.0,
            api_ip_rate: 0.0,
            api_ip_burst: 0.0,
            max_rows_per_s: 50_000.0,
            breaker_window_s: 10.0,
            breaker_cooldown_s: 5.0,
            known_sites_only: false,
            filter_bots: true,
            filter_referrer_spam: true,
            filter_datacenter: true,
            blocked_referrers: Vec::new(),
            honor_gpc: true,
            honor_dnt: false,
            max_event_age_days: 730,
            idempotency_window_s: 86_400,
            otlp_dedupe_window_s: 3600,
            trace_sample_pct: 100.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PrivacyCfg {
    /// Attribute keys of `logs.attrs` that carry a user id: export and erase look for the
    /// id there too. A dotted key also matches the nested form (`user.id` → `{"user":{"id":…}}`).
    pub user_attr_keys: Vec<String>,
}

impl Default for PrivacyCfg {
    fn default() -> Self {
        PrivacyCfg { user_attr_keys: vec!["user_id".into(), "user.id".into(), "enduser.id".into()] }
    }
}

/// Raw rows older than this many days are deleted at the start of each day; rollups stay.
/// None = follow `default_days`; 0 = keep for ever.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RetentionCfg {
    pub default_days: Option<i64>,
    pub events: Option<i64>,
    pub sessions: Option<i64>,
    pub requests: Option<i64>,
    pub logs: Option<i64>,
    pub metrics: Option<i64>,
    pub checks: Option<i64>,
    /// Trace spans are many and only useful while fresh: 7 days unless set here (or fewer, when `default_days` is).
    pub spans: Option<i64>,
}

const SPAN_DAYS: i64 = 7;

impl RetentionCfg {
    /// Days of raw rows kept for a dataset, None = keep everything.
    pub fn days(&self, dataset: &str) -> Option<i64> {
        let own = match dataset {
            "events" => self.events,
            // a session outlives its events by nothing useful
            "sessions" => self.sessions.or(self.events),
            "requests" => self.requests,
            "logs" => self.logs,
            "metrics" => self.metrics,
            "checks" => self.checks,
            "spans" => self.spans.or(Some(self.default_days.filter(|d| *d > 0).map_or(SPAN_DAYS, |d| d.min(SPAN_DAYS)))),
            _ => None,
        };
        own.or(self.default_days).filter(|d| *d > 0)
    }

    fn parse(spec: &str, default_days: Option<i64>) -> Result<RetentionCfg> {
        let mut r = RetentionCfg { default_days, ..Default::default() };
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (name, days) = part.split_once('=').ok_or_else(|| anyhow!("FEATHERSTAT_RETENTION: expected dataset=days, got '{part}'"))?;
            let days: i64 = days.trim().parse().map_err(|_| anyhow!("FEATHERSTAT_RETENTION: '{part}': days must be a whole number"))?;
            if days < 0 {
                bail!("FEATHERSTAT_RETENTION: '{part}': days must be 0 or more");
            }
            match name.trim() {
                "events" => r.events = Some(days),
                "sessions" => r.sessions = Some(days),
                "requests" => r.requests = Some(days),
                "logs" => r.logs = Some(days),
                "metrics" => r.metrics = Some(days),
                "checks" => r.checks = Some(days),
                "spans" => r.spans = Some(days),
                "default" | "*" => r.default_days = Some(days),
                other => bail!("FEATHERSTAT_RETENTION: unknown dataset '{other}'"),
            }
        }
        Ok(r)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub ingest: IngestCfg,
    pub scrub: ScrubCfg,
    pub privacy: PrivacyCfg,
    pub retention: RetentionCfg,
}

const SECTIONS: [&str; 4] = ["ingest", "scrub", "privacy", "retention"];

impl Settings {
    /// Built-in defaults with the flags / environment applied.
    pub fn from_args(a: &ProtectArgs, raw_retention_days: Option<i64>) -> Result<Settings> {
        let mut s = Settings::default();
        if let Some(v) = &a.beacon_rate_ip {
            (s.ingest.beacon_ip_rate, s.ingest.beacon_ip_burst) = rate_spec(v).map_err(|e| anyhow!("FEATHERSTAT_BEACON_RATE_IP: {e}"))?;
        }
        if let Some(v) = &a.beacon_rate_site {
            (s.ingest.beacon_site_rate, s.ingest.beacon_site_burst) = rate_spec(v).map_err(|e| anyhow!("FEATHERSTAT_BEACON_RATE_SITE: {e}"))?;
        }
        if let Some(v) = &a.ingest_rate_ip {
            (s.ingest.api_ip_rate, s.ingest.api_ip_burst) = rate_spec(v).map_err(|e| anyhow!("FEATHERSTAT_INGEST_RATE_IP: {e}"))?;
        }
        if let Some(v) = a.max_rows_per_s {
            s.ingest.max_rows_per_s = v.max(0.0);
        }
        if let Some(v) = a.trace_sample {
            s.ingest.trace_sample_pct = v;
        }
        if let Some(v) = &a.known_sites_only {
            s.ingest.known_sites_only = truthy(v).map_err(|e| anyhow!("FEATHERSTAT_KNOWN_SITES_ONLY: {e}"))?;
        }
        if let Some(v) = &a.honor_gpc {
            s.ingest.honor_gpc = truthy(v).map_err(|e| anyhow!("FEATHERSTAT_HONOR_GPC: {e}"))?;
        }
        if let Some(v) = &a.honor_dnt {
            s.ingest.honor_dnt = truthy(v).map_err(|e| anyhow!("FEATHERSTAT_HONOR_DNT: {e}"))?;
        }
        if let Some(v) = &a.scrub {
            s.scrub = ScrubCfg::from_spec(v)?;
        }
        s.retention = RetentionCfg::parse(a.retention.as_deref().unwrap_or(""), raw_retention_days)?;
        Ok(s)
    }

    /// `base` with the saved overrides (`{"ingest": {...}, ...}`, keys that were set only) laid over it.
    fn overlay(base: &Settings, saved: &J) -> Result<Settings> {
        let mut doc = serde_json::to_value(base)?;
        for sec in SECTIONS {
            if let (Some(J::Object(dst)), Some(J::Object(src))) = (doc.get_mut(sec), saved.get(sec)) {
                for (k, v) in src {
                    if !dst.contains_key(k) {
                        bail!("unknown setting {sec}.{k}");
                    }
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        let s: Settings = serde_json::from_value(doc).map_err(|e| anyhow!("invalid settings: {e}"))?;
        s.check()?;
        Ok(s)
    }

    fn check(&self) -> Result<()> {
        let i = &self.ingest;
        for (name, v) in [
            ("beacon_ip_rate", i.beacon_ip_rate),
            ("beacon_ip_burst", i.beacon_ip_burst),
            ("beacon_site_rate", i.beacon_site_rate),
            ("beacon_site_burst", i.beacon_site_burst),
            ("api_ip_rate", i.api_ip_rate),
            ("api_ip_burst", i.api_ip_burst),
            ("max_rows_per_s", i.max_rows_per_s),
            ("breaker_window_s", i.breaker_window_s),
            ("breaker_cooldown_s", i.breaker_cooldown_s),
        ] {
            if !(v >= 0.0 && v.is_finite()) {
                bail!("ingest.{name} must be a number >= 0");
            }
        }
        if !(0.0..=100.0).contains(&i.trace_sample_pct) {
            bail!("ingest.trace_sample_pct must be between 0 and 100");
        }
        if i.max_event_age_days < 0 || i.idempotency_window_s < 0 || i.otlp_dedupe_window_s < 0 {
            bail!("ingest: ages and windows must be >= 0");
        }
        if i.idempotency_window_s > 30 * 86_400 || i.otlp_dedupe_window_s > 86_400 {
            bail!("ingest: idempotency_window_s is at most 30 days, otlp_dedupe_window_s at most one day");
        }
        if i.blocked_referrers.len() > 2000 || self.scrub.deny_keys.len() > 1000 || self.scrub.rules.len() > 50 || self.scrub.url_params.len() > 1000 || self.privacy.user_attr_keys.len() > 20 {
            bail!("too many entries in a list setting");
        }
        for k in &self.privacy.user_attr_keys {
            if k.is_empty() || k.len() > 100 || !k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
                bail!("privacy.user_attr_keys: '{k}' is not an attribute key (letters, digits, _ . -)");
            }
        }
        let r = &self.retention;
        for d in [r.default_days, r.events, r.sessions, r.requests, r.logs, r.metrics, r.checks].into_iter().flatten() {
            if !(0..=36_500).contains(&d) {
                bail!("retention: days must be between 0 (keep) and 36500");
            }
        }
        Scrubber::new(self.scrub.clone())?;
        Ok(())
    }
}

// ---------------------------------------------------------------------- sites

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Site {
    /// The value the tracker sends as `site` (`data-site`), and the `site` field of events.
    pub id: String,
    pub name: String,
    /// Page hosts this site's beacons may come from: `example.com`, `*.example.com`
    /// (the domain and every subdomain), `localhost`. Empty = any page.
    pub domains: Vec<String>,
    /// Events accepted per day (home timezone) through `/e` and `/api/ingest/events`. None = no limit.
    pub daily_quota: Option<u64>,
    /// Override the global `honor_gpc` / `honor_dnt` for this site.
    pub honor_gpc: Option<bool>,
    pub honor_dnt: Option<bool>,
    /// Override the global per-site beacon rate (beacons per second) and burst.
    pub beacon_rate: Option<f64>,
    pub beacon_burst: Option<f64>,
    pub created_at: Ms,
    pub updated_at: Ms,
}

/// A page host or an entry of an allowlist, reduced to a bare lower-case host:
/// scheme, port, path and a leading `www.` are dropped. `*.` is kept.
pub fn norm_domain(s: &str) -> String {
    let s = s.trim().to_ascii_lowercase();
    let s = s.split_once("://").map(|x| x.1.to_string()).unwrap_or(s);
    let s = s.split(['/', '?', '#']).next().unwrap_or("");
    let s = s.rsplit('@').next().unwrap_or("");
    let (wild, s) = match s.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    // [::1]:8080 → [::1]; host:8080 → host
    let s = if s.starts_with('[') { s.split(']').next().map(|h| format!("{h}]")).unwrap_or_default() } else { s.split(':').next().unwrap_or("").to_string() };
    let s = s.strip_prefix("www.").unwrap_or(&s).trim_end_matches('.').to_string();
    if wild { format!("*.{s}") } else { s }
}

/// Is `host` (already normalised) covered by the allowlist?
pub fn host_allowed(patterns: &[String], host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    patterns.iter().any(|p| match p.strip_prefix("*.") {
        Some(base) => host == base || (host.len() > base.len() && host.ends_with(base) && host.as_bytes()[host.len() - base.len() - 1] == b'.'),
        None => p == "*" || p == host,
    })
}

impl Site {
    fn clean(mut self, now: Ms) -> Result<Site> {
        self.id = self.id.trim().to_string();
        if self.id.is_empty() || self.id.len() > 64 || self.id.chars().any(|c| c.is_control() || c == '/' || c == '?' || c == '#') {
            bail!("a site id is 1–64 characters, without '/', '?' or '#'");
        }
        self.name = self.name.trim().chars().take(120).collect();
        if self.name.is_empty() {
            self.name = self.id.clone();
        }
        let mut domains = Vec::new();
        for d in &self.domains {
            let n = norm_domain(d);
            let host = n.strip_prefix("*.").unwrap_or(&n);
            if n != "*" && (host.is_empty() || host.len() > 253 || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '[' | ']' | ':'))) {
                bail!("'{d}' is not a domain (use example.com or *.example.com)");
            }
            if !domains.contains(&n) {
                domains.push(n);
            }
        }
        if domains.len() > 200 {
            bail!("at most 200 domains per site");
        }
        self.domains = domains;
        for v in [self.beacon_rate, self.beacon_burst].into_iter().flatten() {
            if !(v >= 0.0 && v.is_finite()) {
                bail!("beacon_rate and beacon_burst must be numbers >= 0");
            }
        }
        if self.created_at == 0 {
            self.created_at = now;
        }
        self.updated_at = now;
        Ok(self)
    }

    /// May a beacon for this site come from this page? `origin` and `referer` are the
    /// request headers (what the browser says, which a page's script cannot forge);
    /// `page_host` is the host of the URL in the beacon's body.
    pub fn origin_ok(&self, page_host: &str, origin: &str, referer: &str) -> bool {
        domains_ok(&self.domains, page_host, origin, referer)
    }
}

/// `Site::origin_ok` for any allowlist (a website source has one of its own).
pub fn domains_ok(domains: &[String], page_host: &str, origin: &str, referer: &str) -> bool {
    if domains.is_empty() {
        return true;
    }
    if !host_allowed(domains, page_host) {
        return false;
    }
    let from_header = if !origin.is_empty() && origin != "null" {
        norm_domain(origin)
    } else if !referer.is_empty() {
        norm_domain(referer)
    } else {
        return true;
    };
    host_allowed(domains, &from_header)
}

// --------------------------------------------------------------- rate limiter

struct Bucket {
    tokens: f64,
    at: Ms,
}

/// Token buckets by key, in memory. A key that has not been seen (or whose bucket has
/// refilled) costs nothing to keep: full buckets are dropped when the table grows.
pub struct Limiter {
    shards: [Mutex<AHashMap<u64, Bucket>>; 16],
}

const SHARD_CAP: usize = 20_000;

impl Default for Limiter {
    fn default() -> Self {
        Limiter { shards: std::array::from_fn(|_| Mutex::new(AHashMap::new())) }
    }
}

impl Limiter {
    /// Take `cost` tokens from `key`'s bucket (refilled at `rate` per second up to `burst`).
    /// Err = not enough: the seconds until there will be.
    pub fn take(&self, key: u64, rate: f64, burst: f64, cost: f64, now: Ms) -> Result<(), u64> {
        if rate <= 0.0 {
            return Ok(());
        }
        let burst = burst.max(1.0).max(cost);
        let mut shard = self.shards[(key >> 60) as usize].lock();
        if shard.len() >= SHARD_CAP {
            // forget every bucket that is full again; if an attack keeps this many
            // distinct keys busy, start over rather than grow
            shard.retain(|_, b| b.tokens + (now - b.at).max(0) as f64 / 1000.0 * rate < burst);
            if shard.len() >= SHARD_CAP {
                shard.clear();
            }
        }
        let b = shard.entry(key).or_insert(Bucket { tokens: burst, at: now });
        b.tokens = (b.tokens + (now - b.at).max(0) as f64 / 1000.0 * rate).min(burst);
        b.at = b.at.max(now);
        if b.tokens >= cost {
            b.tokens -= cost;
            Ok(())
        } else {
            Err((((cost - b.tokens) / rate).ceil() as u64).clamp(1, 3600))
        }
    }

    pub fn len(&self) -> usize {
        self.shards.iter().map(|s| s.lock().len()).sum()
    }
}

/// The limiter key of a client address: IPv6 addresses are limited per /64 (one
/// subscriber has all of it to rotate through).
pub fn ip_key(ip: &str) -> u64 {
    let h = |b: &[u8]| xxhash_rust::xxh3::xxh3_64(b);
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => h(&v6.octets()[..8]),
        Ok(std::net::IpAddr::V6(v6)) => h(&v6.to_ipv4_mapped().unwrap().octets()),
        Ok(std::net::IpAddr::V4(v4)) => h(&v4.octets()),
        Err(_) => h(ip.as_bytes()),
    }
}

// ------------------------------------------------------------ circuit breaker

#[derive(Default)]
struct BreakerState {
    tokens: f64,
    at: Ms,
    open_until: Ms,
    trips: u64,
    last_trip: Ms,
    refused_rows: u64,
    refused_requests: u64,
}

/// Rows per second over every ingest endpoint. When more arrive than
/// `max_rows_per_s` allows (averaged over `breaker_window_s`), external ingest is
/// refused for `breaker_cooldown_s` — a 503 that well-behaved senders retry — so a
/// runaway sender or a flood cannot fill the journal and the disk.
#[derive(Default)]
pub struct Breaker(Mutex<BreakerState>);

impl Breaker {
    /// Err(seconds to wait) = the breaker is open.
    pub fn admit(&self, rows: usize, cfg: &IngestCfg, now: Ms) -> Result<(), u64> {
        if cfg.max_rows_per_s <= 0.0 {
            return Ok(());
        }
        let cap = cfg.max_rows_per_s * cfg.breaker_window_s.max(1.0);
        let mut b = self.0.lock();
        if b.at == 0 {
            b.tokens = cap;
            b.at = now;
        }
        if now < b.open_until {
            b.refused_rows += rows as u64;
            b.refused_requests += 1;
            return Err(((b.open_until - now + 999) / 1000).max(1) as u64);
        }
        b.tokens = (b.tokens + (now - b.at).max(0) as f64 / 1000.0 * cfg.max_rows_per_s).min(cap);
        b.at = b.at.max(now);
        // (a single request larger than the whole window passes when nothing else is using it)
        if b.tokens >= rows as f64 || b.tokens >= cap {
            b.tokens -= rows as f64;
            return Ok(());
        }
        let cool = (cfg.breaker_cooldown_s.max(1.0) * 1000.0) as Ms;
        b.open_until = now + cool;
        b.trips += 1;
        b.last_trip = now;
        b.refused_rows += rows as u64;
        b.refused_requests += 1;
        tracing::warn!("ingest circuit breaker opened: more than {} rows/s over {} s; refusing external ingest for {} s", cfg.max_rows_per_s, cfg.breaker_window_s, cool / 1000);
        Err((cool / 1000).max(1) as u64)
    }

    /// Count rows that were already taken (an OTLP export is decoded before its size is
    /// known): never refuses, but opens the breaker for what comes next when the window is spent.
    pub fn charge(&self, rows: usize, cfg: &IngestCfg, now: Ms) {
        if cfg.max_rows_per_s <= 0.0 || rows == 0 {
            return;
        }
        let cap = cfg.max_rows_per_s * cfg.breaker_window_s.max(1.0);
        let mut b = self.0.lock();
        if b.at == 0 {
            b.tokens = cap;
            b.at = now;
        }
        let was_full = b.tokens + (now - b.at).max(0) as f64 / 1000.0 * cfg.max_rows_per_s >= cap;
        b.tokens = (b.tokens + (now - b.at).max(0) as f64 / 1000.0 * cfg.max_rows_per_s).min(cap) - rows as f64;
        b.at = b.at.max(now);
        if b.tokens < 0.0 && !was_full && now >= b.open_until {
            b.open_until = now + (cfg.breaker_cooldown_s.max(1.0) * 1000.0) as Ms;
            b.trips += 1;
            b.last_trip = now;
            tracing::warn!("ingest circuit breaker opened: more than {} rows/s over {} s", cfg.max_rows_per_s, cfg.breaker_window_s);
        }
    }

    pub fn json(&self, cfg: &IngestCfg, now: Ms) -> J {
        let b = self.0.lock();
        json!({
            "state": if cfg.max_rows_per_s <= 0.0 { "disabled" } else if now < b.open_until { "open" } else { "closed" },
            "max_rows_per_s": cfg.max_rows_per_s,
            "open_until": if now < b.open_until { json!(b.open_until) } else { J::Null },
            "trips": b.trips,
            "last_trip_at": if b.last_trip > 0 { json!(b.last_trip) } else { J::Null },
            "refused_requests": b.refused_requests,
            "refused_rows": b.refused_rows,
        })
    }
}

// ------------------------------------------------------------------- counters

/// Why something was not stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Bot,
    ReferrerSpam,
    Datacenter,
    Origin,
    UnknownSite,
    OptOut,
    Quota,
    Malformed,
    TooLarge,
    BadName,
    BadUrl,
    RateIp,
    RateSite,
    Breaker,
    Unavailable,
}

pub const REASONS: [(Reason, &str); 15] = [
    (Reason::Bot, "bot"),
    (Reason::ReferrerSpam, "referrer_spam"),
    (Reason::Datacenter, "datacenter"),
    (Reason::Origin, "origin_not_allowed"),
    (Reason::UnknownSite, "unknown_site"),
    (Reason::OptOut, "opt_out"),
    (Reason::Quota, "quota"),
    (Reason::Malformed, "malformed"),
    (Reason::TooLarge, "too_large"),
    (Reason::BadName, "bad_name"),
    (Reason::BadUrl, "bad_url"),
    (Reason::RateIp, "rate_limited_ip"),
    (Reason::RateSite, "rate_limited_site"),
    (Reason::Breaker, "circuit_breaker"),
    (Reason::Unavailable, "unavailable"),
];

impl Reason {
    pub fn name(self) -> &'static str {
        REASONS[self as usize].1
    }
}

#[derive(Default)]
pub struct Counts {
    pub accepted: AtomicU64,
    pub duplicate: AtomicU64,
    pub dropped: [AtomicU64; 15],
}

impl Counts {
    fn json(&self) -> J {
        let mut dropped = serde_json::Map::new();
        let (mut limited, mut rejected) = (0, 0);
        for (r, name) in REASONS {
            let n = self.dropped[r as usize].load(Ordering::Relaxed);
            if n > 0 {
                dropped.insert(name.to_string(), json!(n));
            }
            if matches!(r, Reason::RateIp | Reason::RateSite | Reason::Breaker | Reason::Quota) {
                limited += n;
            } else {
                rejected += n;
            }
        }
        json!({"accepted": self.accepted.load(Ordering::Relaxed), "duplicate": self.duplicate.load(Ordering::Relaxed), "rate_limited": limited, "rejected": rejected, "by_reason": dropped})
    }
}

/// Counters per server-side ingest endpoint.
#[derive(Default)]
pub struct ApiCounts {
    pub requests: AtomicU64,
    pub accepted_rows: AtomicU64,
    pub rejected_rows: AtomicU64,
    /// events that named another project than their key's: stored under the key's
    pub overridden_rows: AtomicU64,
    pub duplicate_rows: AtomicU64,
    pub duplicate_requests: AtomicU64,
    pub rate_limited: AtomicU64,
    pub breaker: AtomicU64,
    pub unavailable: AtomicU64,
}

pub const API_KINDS: [&str; 7] = ["events", "requests", "logs", "metrics", "otlp_logs", "otlp_metrics", "otlp_traces"];
const MAX_SITES: usize = 500;

#[derive(Default)]
pub struct Stats {
    beacons: RwLock<AHashMap<String, Arc<Counts>>>,
    other: Arc<Counts>,
    pub api: [ApiCounts; 7],
    since: AtomicU64,
}

impl Stats {
    /// The counters of a site (sites beyond the first 500 names share one bucket, so a
    /// flood of made-up site names cannot grow the table).
    pub fn site(&self, site: &str) -> Arc<Counts> {
        if let Some(c) = self.beacons.read().get(site) {
            return c.clone();
        }
        let mut w = self.beacons.write();
        if w.len() >= MAX_SITES && !w.contains_key(site) {
            return self.other.clone();
        }
        w.entry(site.chars().take(64).collect()).or_default().clone()
    }
    pub fn drop(&self, site: &str, why: Reason) {
        self.site(site).dropped[why as usize].fetch_add(1, Ordering::Relaxed);
    }
    pub fn api(&self, kind: &str) -> &ApiCounts {
        &self.api[API_KINDS.iter().position(|k| *k == kind).unwrap_or(0)]
    }

    fn json(&self) -> J {
        let total = Counts::default();
        let mut sites = serde_json::Map::new();
        let g = self.beacons.read();
        let mut names: Vec<&String> = g.keys().collect();
        names.sort();
        let mut add = |name: &str, c: &Counts| {
            total.accepted.fetch_add(c.accepted.load(Ordering::Relaxed), Ordering::Relaxed);
            total.duplicate.fetch_add(c.duplicate.load(Ordering::Relaxed), Ordering::Relaxed);
            for i in 0..REASONS.len() {
                total.dropped[i].fetch_add(c.dropped[i].load(Ordering::Relaxed), Ordering::Relaxed);
            }
            sites.insert(name.to_string(), c.json());
        };
        for n in names {
            add(n, &g[n]);
        }
        if self.other.accepted.load(Ordering::Relaxed) > 0 || self.other.dropped.iter().any(|d| d.load(Ordering::Relaxed) > 0) {
            add("(other sites)", &self.other);
        }
        let mut api = serde_json::Map::new();
        for (k, c) in API_KINDS.iter().zip(&self.api) {
            let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
            api.insert(
                k.to_string(),
                json!({"requests": l(&c.requests), "accepted_rows": l(&c.accepted_rows), "rejected_rows": l(&c.rejected_rows), "overridden_rows": l(&c.overridden_rows), "duplicate_rows": l(&c.duplicate_rows), "duplicate_requests": l(&c.duplicate_requests), "rate_limited": l(&c.rate_limited), "circuit_breaker": l(&c.breaker), "unavailable": l(&c.unavailable)}),
            );
        }
        json!({"since": self.since.load(Ordering::Relaxed), "beacons": {"total": total.json(), "sites": sites}, "api": api})
    }
}

// ------------------------------------------------------------- the whole lot

/// What the writer thread is asked to do between two flushes.
pub enum Job {
    Erase(crate::privacy::EraseReq, tokio::sync::oneshot::Sender<Result<J, String>>),
    Retention(tokio::sync::oneshot::Sender<Result<J, String>>),
    /// Store everything accepted so far, checkpoint, and copy the file if a path is given.
    Settle(Option<std::path::PathBuf>, tokio::sync::oneshot::Sender<Result<(), String>>),
}

/// Rows accepted but not yet committed carry these with them; the writer cuts them
/// together with the row buffers (lock order: buffers, then this).
#[derive(Default)]
pub struct Pending {
    /// idempotency keys: (key, expires at, rows stored under it)
    pub keys: Vec<(u64, Ms, u32)>,
    /// a stream reader's position as of the last buffered row: (meta_kv key, value)
    pub bridge: Option<(String, String)>,
}

pub struct Protect {
    defaults: Settings,
    saved: Mutex<J>,
    settings: RwLock<Arc<Settings>>,
    scrubber: RwLock<Arc<Scrubber>>,
    sites: RwLock<Arc<AHashMap<String, Site>>>,
    pub ip_limit: Limiter,
    pub site_limit: Limiter,
    pub api_limit: Limiter,
    pub breaker: Breaker,
    pub stats: Stats,
    /// events accepted today per site that has a quota: site → (home day, count)
    quota: Mutex<AHashMap<String, (i64, u64)>>,
    pub idem: Mutex<crate::ingest::Idem>,
    pub pending: Mutex<Pending>,
    pub jobs: Mutex<Vec<Job>>,
    pub retention_status: Mutex<J>,
}

static WRITE: Mutex<()> = Mutex::new(());

pub const DDL: &str = "CREATE TABLE IF NOT EXISTS meta_sites (id VARCHAR, doc VARCHAR);
CREATE TABLE IF NOT EXISTS meta_settings (id VARCHAR, doc VARCHAR);
CREATE TABLE IF NOT EXISTS meta_idem (k BIGINT, exp BIGINT, n INTEGER);
CREATE TABLE IF NOT EXISTS meta_idem_stage (k BIGINT, exp BIGINT, n INTEGER);
CREATE TABLE IF NOT EXISTS meta_erasure_log (ts BIGINT, actor VARCHAR, id_hash VARCHAR, kind VARCHAR, doc VARCHAR);";

fn docs(db: &Db, table: &str) -> Result<Vec<(String, J)>> {
    let t = db.read(&format!("SELECT id, doc FROM {table}"))?;
    Ok(t.rows
        .iter()
        .filter_map(|r| match (&r[0], &r[1]) {
            (V::S(id), V::S(doc)) => serde_json::from_str::<J>(doc).ok().map(|d| (id.clone(), d)),
            _ => None,
        })
        .collect())
}

fn put_doc(db: &Db, table: &str, id: &str, doc: Option<&J>) -> Result<()> {
    let _g = WRITE.lock();
    let conn = db.connect()?;
    let _gate = db.gate.read();
    let mut sql = format!("BEGIN; DELETE FROM {table} WHERE id = {};", quote(id));
    if let Some(d) = doc {
        sql += &format!(" INSERT INTO {table} VALUES ({}, {});", quote(id), quote(&d.to_string()));
    }
    sql += " COMMIT;";
    conn.execute_batch(&sql)?;
    Ok(())
}

impl Protect {
    pub fn new(db: &Db, args: &ProtectArgs, raw_retention_days: Option<i64>) -> Result<Protect> {
        db.connect()?.execute_batch(DDL)?;
        let defaults = Settings::from_args(args, raw_retention_days)?;
        let (saved, settings, sites) = Self::load(db, &defaults)?;
        let scrubber = Scrubber::new(settings.scrub.clone())?;
        let stats = Stats::default();
        stats.since.store(now_ms() as u64, Ordering::Relaxed);
        Ok(Protect {
            defaults,
            saved: Mutex::new(saved),
            settings: RwLock::new(Arc::new(settings)),
            scrubber: RwLock::new(Arc::new(scrubber)),
            sites: RwLock::new(Arc::new(sites)),
            ip_limit: Limiter::default(),
            site_limit: Limiter::default(),
            api_limit: Limiter::default(),
            breaker: Breaker::default(),
            stats,
            quota: Mutex::new(AHashMap::new()),
            idem: Mutex::new(Default::default()),
            pending: Mutex::new(Default::default()),
            jobs: Mutex::new(Vec::new()),
            retention_status: Mutex::new(J::Null),
        })
    }

    fn load(db: &Db, defaults: &Settings) -> Result<(J, Settings, AHashMap<String, Site>)> {
        let mut saved = serde_json::Map::new();
        for (id, doc) in docs(db, "meta_settings")? {
            if SECTIONS.contains(&id.as_str()) {
                saved.insert(id, doc);
            }
        }
        let saved = J::Object(saved);
        let settings = match Settings::overlay(defaults, &saved) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("saved settings are not usable ({e:#}); running on the defaults until they are saved again");
                defaults.clone()
            }
        };
        let sites = docs(db, "meta_sites")?.into_iter().filter_map(|(id, d)| serde_json::from_value::<Site>(d).ok().map(|s| (id, s))).collect();
        Ok((saved, settings, sites))
    }

    /// Another node of the cluster changed the tables.
    pub fn reload(&self, db: &Db) -> Result<()> {
        let mut saved = self.saved.lock();
        let (now, settings, sites) = Self::load(db, &self.defaults)?;
        let mut fresh = Scrubber::new(settings.scrub.clone())?;
        fresh.hits = self.scrubber.read().hits.clone();
        *self.scrubber.write() = Arc::new(fresh);
        *self.settings.write() = Arc::new(settings);
        *self.sites.write() = Arc::new(sites);
        *saved = now;
        Ok(())
    }

    pub fn settings(&self) -> Arc<Settings> {
        self.settings.read().clone()
    }
    /// Days of raw rows kept for a dataset (None = forever).
    pub fn retention_days(&self, dataset: &str) -> Option<i64> {
        self.settings().retention.days(dataset)
    }
    pub fn scrubber(&self) -> Arc<Scrubber> {
        self.scrubber.read().clone()
    }
    pub fn sites(&self) -> Arc<AHashMap<String, Site>> {
        self.sites.read().clone()
    }

    /// Merge `patch` (`{"ingest": {"honor_dnt": true}, …}`; a null value removes the
    /// override) into the saved settings and make the result the effective settings.
    pub fn update_settings(&self, db: &Db, patch: &J) -> Result<Arc<Settings>> {
        let J::Object(patch) = patch else { bail!("expected an object with any of: ingest, scrub, privacy, retention") };
        let mut saved = self.saved.lock();
        let mut next = saved.clone();
        for (sec, vals) in patch {
            if !SECTIONS.contains(&sec.as_str()) {
                bail!("unknown settings section '{sec}' (ingest, scrub, privacy, retention)");
            }
            let J::Object(vals) = vals else { bail!("'{sec}' must be an object") };
            let dst = next.as_object_mut().unwrap().entry(sec.clone()).or_insert_with(|| json!({}));
            for (k, v) in vals {
                if v.is_null() {
                    dst.as_object_mut().unwrap().remove(k);
                } else {
                    dst[k.as_str()] = v.clone();
                }
            }
        }
        let settings = Arc::new(Settings::overlay(&self.defaults, &next)?);
        for sec in patch.keys() {
            put_doc(db, "meta_settings", sec, next.get(sec))?;
        }
        let mut fresh = Scrubber::new(settings.scrub.clone())?;
        fresh.hits = self.scrubber.read().hits.clone();
        *self.scrubber.write() = Arc::new(fresh);
        *self.settings.write() = settings.clone();
        *saved = next;
        Ok(settings)
    }

    pub fn settings_json(&self) -> J {
        json!({"settings": &*self.settings(), "saved": self.saved.lock().clone(), "defaults": &self.defaults})
    }

    pub fn put_site(&self, db: &Db, site: Site) -> Result<Site> {
        let prev = self.sites().get(&site.id).cloned();
        let mut site = site;
        site.created_at = prev.map(|p| p.created_at).unwrap_or(0);
        let site = site.clean(now_ms())?;
        put_doc(db, "meta_sites", &site.id, Some(&serde_json::to_value(&site)?))?;
        let mut w = self.sites.write();
        let mut m = (**w).clone();
        m.insert(site.id.clone(), site.clone());
        *w = Arc::new(m);
        Ok(site)
    }

    pub fn delete_site(&self, db: &Db, id: &str) -> Result<bool> {
        put_doc(db, "meta_sites", id, None)?;
        let mut w = self.sites.write();
        let mut m = (**w).clone();
        let had = m.remove(id).is_some();
        *w = Arc::new(m);
        self.quota.lock().remove(id);
        Ok(had)
    }

    /// Count `n` events against the site's daily quota. False = over it (nothing counted).
    /// The first use after a start reads today's count from the database.
    pub fn quota_take(&self, app: &App, site: &Site, n: u64, now: Ms) -> bool {
        let Some(limit) = site.daily_quota else { return true };
        let day = crate::schema::floor_to(now, DAY, app.off);
        let mut q = self.quota.lock();
        let e = match q.get_mut(&site.id) {
            Some(e) if e.0 == day => e,
            _ => {
                let used = app.db.read(&format!("SELECT count(*) FROM events WHERE site = {} AND ts >= {day}", quote(&site.id))).ok().and_then(|t| t.rows.first().and_then(|r| r[0].as_i64())).unwrap_or(0);
                q.insert(site.id.clone(), (day, used.max(0) as u64));
                q.get_mut(&site.id).unwrap()
            }
        };
        if e.1 + n > limit {
            return false;
        }
        e.1 += n;
        true
    }

    pub fn quota_used(&self, site: &str) -> Option<u64> {
        self.quota.lock().get(site).map(|e| e.1)
    }

    /// A short summary for `/api/health` (which anyone may read): no site names.
    pub fn health_json(&self) -> J {
        let cfg = self.settings();
        let s = self.stats.json();
        json!({"breaker": self.breaker.json(&cfg.ingest, now_ms()), "beacons": s["beacons"]["total"], "scrubbing": cfg.scrub.enabled})
    }

    pub fn stats_json(&self) -> J {
        let cfg = self.settings();
        let mut s = self.stats.json();
        s["breaker"] = self.breaker.json(&cfg.ingest, now_ms());
        s["scrubbed"] = self.scrubber().hits_json();
        s["limiter_keys"] = json!({"beacon_ip": self.ip_limit.len(), "beacon_site": self.site_limit.len(), "api_ip": self.api_limit.len()});
        s["idempotency_keys"] = json!(self.idem.lock().len());
        s
    }
}

// --------------------------------------------------- what a request says of itself

/// Headers by which automated clients announce themselves. Browsers never send these
/// on a beacon. Returns the header that gave it away.
pub fn machine_header(headers: &HeaderMap) -> Option<&'static str> {
    // crawlers put a contact address in `From`; Cloudflare marks requests made by a Worker;
    // synthetic monitoring products tag their probes
    for name in ["from", "cf-worker", "x-datadog-origin", "x-newrelic-synthetics", "x-appengine-cron", "x-pingdom-check", "x-vercel-cron"] {
        if headers.contains_key(name) {
            return Some(name);
        }
    }
    // speculative loads: the page is not being looked at
    for name in ["sec-purpose", "purpose", "x-purpose", "x-moz"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let v = v.to_ascii_lowercase();
            if v.contains("prefetch") || v.contains("prerender") || v.contains("preview") {
                return Some(name);
            }
        }
    }
    if let Some(v) = headers.get("sec-ch-ua").and_then(|v| v.to_str().ok()) {
        if v.contains("Headless") {
            return Some("sec-ch-ua");
        }
    }
    None
}

// ------------------------------------------------------------------ HTTP: admin

fn bad(e: anyhow::Error) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

fn site_json(app: &App, s: &Site) -> J {
    let mut j = serde_json::to_value(s).unwrap_or(J::Null);
    j["events_today"] = app.protect.quota_used(&s.id).map(|n| json!(n)).unwrap_or(J::Null);
    j["counters"] = app.protect.stats.site(&s.id).json();
    j
}

/// `GET /api/admin/sites`
pub async fn list_sites(St(app): St) -> Res {
    let sites = app.protect.sites();
    let mut v: Vec<&Site> = sites.values().collect();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Json(json!({"sites": v.iter().map(|s| site_json(&app, s)).collect::<Vec<_>>(), "known_sites_only": app.protect.settings().ingest.known_sites_only})))
}

/// `POST /api/admin/sites`: ingest rules for one project (`id` = its slug): quota, rates,
/// opt-out signals, allowed domains. Ingest keys belong to sources (`/api/projects/…`).
pub async fn create_site(St(app): St, Json(site): Json<Site>) -> Res {
    if app.protect.sites().contains_key(site.id.trim()) {
        return Err(ApiError(StatusCode::CONFLICT, format!("site '{}' exists already", site.id.trim())));
    }
    let a = app.clone();
    let site = blocking(move || {
        let site = a.protect.put_site(&a.db, site)?;
        a.projects.observe(&site.id, "", crate::ingest::EVENTS);
        Ok(site)
    })
    .await?;
    Ok(Json(site_json(&app, &site)))
}

/// `GET /api/admin/sites/{id}`
pub async fn get_site(St(app): St, Path(id): Path<String>) -> Res {
    match app.protect.sites().get(&id) {
        Some(s) => Ok(Json(site_json(&app, s))),
        None => Err(ApiError(StatusCode::NOT_FOUND, "no such site".into())),
    }
}

/// `PUT /api/admin/sites/{id}` — replaces the site's settings (creates it if missing).
pub async fn put_site(St(app): St, Path(id): Path<String>, Json(mut body): Json<J>) -> Res {
    if let Some(o) = body.as_object_mut() {
        o.insert("id".into(), json!(id));
    }
    let site: Site = serde_json::from_value(body).map_err(|e| bad(anyhow!("invalid site: {e}")))?;
    let a = app.clone();
    let site = blocking(move || a.protect.put_site(&a.db, site)).await?;
    Ok(Json(site_json(&app, &site)))
}

/// `DELETE /api/admin/sites/{id}` — forgets the settings; stored events are not touched.
pub async fn delete_site(St(app): St, Path(id): Path<String>) -> Res {
    let a = app.clone();
    let had = blocking(move || {
        // (only the rules: the project, its sources and their keys are managed under /api/projects)
        a.protect.delete_site(&a.db, &id)
    })
    .await?;
    if !had {
        return Err(ApiError(StatusCode::NOT_FOUND, "no such site".into()));
    }
    Ok(Json(json!({"ok": true})))
}

/// `GET /api/admin/settings`
pub async fn get_settings(St(app): St) -> Res {
    Ok(Json(app.protect.settings_json()))
}

/// `PUT /api/admin/settings` — a partial document; only the keys given change.
pub async fn put_settings(St(app): St, Json(patch): Json<J>) -> Res {
    let a = app.clone();
    blocking(move || a.protect.update_settings(&a.db, &patch).map(|_| ())).await?;
    Ok(Json(app.protect.settings_json()))
}

/// `GET /api/admin/ingest-stats`
pub async fn ingest_stats(St(app): St) -> Res {
    Ok(Json(app.protect.stats_json()))
}

#[derive(Deserialize)]
pub struct ScrubTest {
    text: Option<String>,
    json: Option<J>,
    /// try these scrub settings instead of the saved ones (same shape as `settings.scrub`, partial)
    scrub: Option<J>,
}

/// `POST /api/admin/scrub/test` — what the scrubber would store for a text or an attribute object.
pub async fn scrub_test(St(app): St, Json(q): Json<ScrubTest>) -> Res {
    let scrubber = match &q.scrub {
        Some(over) => {
            let s = Settings::overlay(&*app.protect.settings(), &json!({"scrub": over})).map_err(bad)?;
            Arc::new(Scrubber::new(s.scrub).map_err(bad)?)
        }
        None => app.protect.scrubber(),
    };
    let text = q.text.as_deref().map(|t| scrubber.text(t).into_owned());
    let obj = q.json.as_ref().map(|j| {
        let raw = j.to_string();
        serde_json::from_str::<J>(&scrubber.json(&raw).unwrap_or(raw)).unwrap_or(J::Null)
    });
    Ok(Json(json!({"text": text, "json": obj})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_bucket() {
        let l = Limiter::default();
        let t0 = 1_000_000;
        // a burst of 5, then 2 per second
        for _ in 0..5 {
            assert!(l.take(1, 2.0, 5.0, 1.0, t0).is_ok());
        }
        assert_eq!(l.take(1, 2.0, 5.0, 1.0, t0), Err(1));
        // another key is not affected
        assert!(l.take(2, 2.0, 5.0, 1.0, t0).is_ok());
        // half a second later: one token
        assert!(l.take(1, 2.0, 5.0, 1.0, t0 + 500).is_ok());
        assert!(l.take(1, 2.0, 5.0, 1.0, t0 + 500).is_err());
        // a long pause refills to the burst and no further
        for _ in 0..5 {
            assert!(l.take(1, 2.0, 5.0, 1.0, t0 + 3_600_000).is_ok());
        }
        assert!(l.take(1, 2.0, 5.0, 1.0, t0 + 3_600_000).is_err());
        // rate 0 = unlimited; the wait is reported in whole seconds
        assert!((0..10_000).all(|_| l.take(3, 0.0, 0.0, 1.0, t0).is_ok()));
        assert_eq!(l.take(4, 0.1, 1.0, 1.0, t0), Ok(()));
        assert_eq!(l.take(4, 0.1, 1.0, 1.0, t0), Err(10));
        // a clock that steps back does not hand out tokens
        assert!(l.take(1, 2.0, 5.0, 1.0, t0).is_err());
    }

    #[test]
    fn limiter_stays_small() {
        let l = Limiter::default();
        for k in 0..(SHARD_CAP as u64 * 40) {
            l.take(k.wrapping_mul(0x9E37_79B9_7F4A_7C15), 1.0, 2.0, 1.0, 1000 + k as Ms).ok();
        }
        assert!(l.len() <= SHARD_CAP * 16);
    }

    #[test]
    fn addresses() {
        assert_eq!(ip_key("2001:db8:1:2::1"), ip_key("2001:db8:1:2:ffff::9"));
        assert_ne!(ip_key("2001:db8:1:2::1"), ip_key("2001:db8:1:3::1"));
        assert_eq!(ip_key("::ffff:10.0.0.1"), ip_key("10.0.0.1"));
        assert_ne!(ip_key("10.0.0.1"), ip_key("10.0.0.2"));
    }

    #[test]
    fn allowlists() {
        assert_eq!(norm_domain("https://www.Example.com:8443/path?x#y"), "example.com");
        assert_eq!(norm_domain("*.Example.com"), "*.example.com");
        assert_eq!(norm_domain("http://localhost:5173"), "localhost");
        assert_eq!(norm_domain("http://[::1]:8080/"), "[::1]");
        let site = Site { id: "s".into(), domains: vec!["example.com".into(), "*.shop.example".into(), "localhost".into()], ..Default::default() }.clean(1).unwrap();
        let ok = |page: &str, origin: &str| site.origin_ok(&norm_domain(page), origin, "");
        assert!(ok("example.com", "https://example.com"));
        assert!(ok("example.com", "https://www.example.com"));
        assert!(ok("eu.shop.example", "https://eu.shop.example"));
        assert!(ok("a.b.shop.example", ""));
        assert!(ok("shop.example", "https://shop.example"));
        assert!(ok("localhost", "http://localhost:3000"));
        // the page claims to be ours, the browser says where the script really runs
        assert!(!ok("example.com", "https://evil.test"));
        assert!(!ok("evil.test", "https://example.com"));
        assert!(!ok("notexample.com", ""));
        assert!(!ok("example.com.evil.test", ""));
        assert!(!ok("evilshop.example", ""));
        assert!(!ok("app.example.com", "https://app.example.com"));
        assert!(!ok("", ""));
        // no Origin (or an opaque one): the Referer header decides, else the page URL alone
        assert!(site.origin_ok("example.com", "null", "https://example.com/page"));
        assert!(!site.origin_ok("example.com", "", "https://evil.test/page"));
        // no allowlist = any page
        assert!(Site::default().origin_ok("anything.test", "https://evil.test", ""));
        assert!(Site { id: "x".into(), domains: vec!["not a domain!".into()], ..Default::default() }.clean(1).is_err());
        assert!(Site { id: "a/b".into(), ..Default::default() }.clean(1).is_err());
    }

    #[test]
    fn breaker_trips_and_recovers() {
        let b = Breaker::default();
        let cfg = IngestCfg { max_rows_per_s: 100.0, breaker_window_s: 2.0, breaker_cooldown_s: 5.0, ..Default::default() };
        let t0 = 10_000_000;
        assert!(b.admit(150, &cfg, t0).is_ok());
        assert!(b.admit(50, &cfg, t0).is_ok());
        // the window is spent: open for five seconds, whatever arrives
        assert_eq!(b.admit(1, &cfg, t0), Err(5));
        assert_eq!(b.admit(1, &cfg, t0 + 3000), Err(2));
        assert_eq!(b.json(&cfg, t0 + 3000)["state"], "open");
        assert!(b.admit(100, &cfg, t0 + 5000).is_ok());
        assert_eq!(b.json(&cfg, t0 + 5000)["state"], "closed");
        assert_eq!(b.json(&cfg, t0 + 5000)["trips"], 1);
        // one oversized request passes when the window is unused
        assert!(b.admit(1000, &cfg, t0 + 60_000).is_ok());
        assert!(b.admit(1, &cfg, t0 + 60_000).is_err());
        let off = IngestCfg { max_rows_per_s: 0.0, ..Default::default() };
        assert!((0..100).all(|_| Breaker::default().admit(1_000_000, &off, t0).is_ok()));
    }

    #[test]
    fn settings_overlay() {
        let base = Settings::from_args(&ProtectArgs { beacon_rate_ip: Some("10:40".into()), honor_dnt: Some("true".into()), retention: Some("logs=14, events=400".into()), scrub: Some("+ip".into()), ..Default::default() }, Some(90)).unwrap();
        assert_eq!((base.ingest.beacon_ip_rate, base.ingest.beacon_ip_burst, base.ingest.honor_dnt, base.scrub.ip), (10.0, 40.0, true, true));
        assert_eq!((base.retention.days("logs"), base.retention.days("events"), base.retention.days("sessions"), base.retention.days("metrics")), (Some(14), Some(400), Some(400), Some(90)));
        let s = Settings::overlay(&base, &json!({"ingest": {"beacon_ip_rate": 5}, "retention": {"metrics": 0}})).unwrap();
        assert_eq!((s.ingest.beacon_ip_rate, s.ingest.beacon_ip_burst, s.retention.days("metrics")), (5.0, 40.0, None));
        assert!(Settings::overlay(&base, &json!({"ingest": {"no_such": 1}})).is_err());
        assert!(Settings::overlay(&base, &json!({"ingest": {"beacon_ip_rate": -1}})).is_err());
        assert!(Settings::overlay(&base, &json!({"scrub": {"rules": [{"name": "x", "pattern": "("}]}})).is_err());
        assert!(Settings::from_args(&ProtectArgs { retention: Some("widgets=3".into()), ..Default::default() }, None).is_err());
        assert_eq!(rate_spec("20").unwrap(), (20.0, 80.0));
    }

    #[test]
    fn machines_say_so() {
        let mut h = HeaderMap::new();
        assert_eq!(machine_header(&h), None);
        h.insert("sec-purpose", "prefetch;prerender".parse().unwrap());
        assert_eq!(machine_header(&h), Some("sec-purpose"));
        let mut h = HeaderMap::new();
        h.insert("from", "googlebot(at)googlebot.com".parse().unwrap());
        assert_eq!(machine_header(&h), Some("from"));
        let mut h = HeaderMap::new();
        h.insert("sec-ch-ua", "\"HeadlessChrome\";v=\"126\"".parse().unwrap());
        assert_eq!(machine_header(&h), Some("sec-ch-ua"));
    }
}
