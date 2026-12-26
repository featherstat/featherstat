//! Shared state of the running server.

use crate::db::Db;
use crate::ingest::{Row, Sessionizer, NDS};
use crate::live::Live;
use crate::query::cache::Cache;
use crate::query::perf::Perf;
use crate::rollup::Wm;
use crate::schema::Ms;
use anyhow::Result;
use parking_lot::{Mutex, RwLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct Config {
    pub port: u16,
    pub bind: String,
    pub db_path: String,
    pub web_dir: String,
    pub threads: usize,
    pub memory_mb: usize,
    pub flush_ms: u64,
    pub tz_offset_min: i64,
    pub ingest_token: Option<String>,
    pub password: Option<String>,
    /// Delete raw rows older than this many days (rollups are kept). None = keep everything.
    pub raw_retention_days: Option<i64>,
    /// Ack mode, backups, trusted proxies.
    pub dur: crate::journal::DurArgs,
    /// Accounts: shared-password role, setup token, session length, SQL role, audit retention.
    pub auth: crate::auth::AuthArgs,
    /// Ingest protection, scrubbing and retention: the flags behind `protect::Settings`.
    pub protect: crate::protect::ProtectArgs,
    /// `--demo`: open, loopback-only, no sign-in and no ingest key.
    pub demo: bool,
    /// How long an invitation link works.
    pub invite_days: u32,
    /// One node of several (docs/CLUSTER.md).
    pub cluster: crate::cluster::ClusterArgs,
}

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

/// Module state that exists once per open database in this process. `static X: PerApp<T>`
/// replaces a `static X: T`; `X.of(app)` is that database's value, created on first use.
/// (A server opens one database; the tests open many in one process.)
pub struct PerApp<T: Default + Send + Sync + 'static>(std::sync::LazyLock<Mutex<std::collections::HashMap<u64, &'static T>>>);

impl<T: Default + Send + Sync + 'static> PerApp<T> {
    pub const fn new() -> Self {
        PerApp(std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new())))
    }
    pub fn by(&self, uid: u64) -> &'static T {
        let mut m = self.0.lock();
        *m.entry(uid).or_insert_with(|| Box::leak(Box::new(T::default())))
    }
    pub fn of(&self, app: &App) -> &'static T {
        self.by(app.uid)
    }
}

pub fn now_ms() -> Ms {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Ms).unwrap_or(0)
}

/// The machine's UTC offset in minutes (the default home timezone).
pub fn local_offset_min() -> i64 {
    unsafe {
        let t: libc::time_t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_gmtoff as i64 / 60
    }
}

/// The server: one database and everything that goes with it.
pub struct App {
    /// Unique per open database in this process (`PerApp` state hangs off it).
    pub uid: u64,
    /// The audit log, queued (written to `meta_audit`).
    pub audit: std::sync::Arc<crate::audit::Audit>,
    pub cfg: Config,
    pub db: std::sync::Arc<Db>,
    /// Projects and their sources (docs/PROJECTS.md).
    pub projects: crate::projects::Registry,
    /// Home timezone offset in ms: rollup buckets and visitor-id days align to it.
    pub off: Ms,
    pub wm: RwLock<Wm>,
    pub buffers: Mutex<Vec<Vec<Row>>>,
    pub sessions: Mutex<Sessionizer>,
    pub salt: Mutex<(i64, [u8; 16])>,
    pub live: Live,
    pub cache: Cache,
    pub perf: Perf,
    pub started: Instant,
    pub ingested: AtomicU64,
    /// Bumped per dataset when data older than the cache's finality horizon arrives.
    pub epochs: [AtomicU64; NDS],
    /// Bumped per dataset every time rows for it are written: a statement's result can be
    /// reused for as long as this has not moved.
    pub versions: [AtomicU64; NDS],
    pub rebuild_requested: AtomicBool,
    pub rebuilding: AtomicBool,
    pub shutdown: AtomicBool,
    pub stopped: AtomicBool,
    /// Accounts, sessions, API keys and invitations (tables `meta_auth_*` of this database).
    pub auth: std::sync::Arc<crate::auth::Auth>,
    /// The ingest write-ahead log: rows are in here before they are acknowledged.
    pub journal: crate::journal::Journal,
    pub backup: crate::backup::Backups,
    pub trusted: crate::trust::Trusted,
    /// Rate limits, site allowlists, scrubbing, idempotency memory, ingest counters.
    pub protect: crate::protect::Protect,
    /// Present when this server is one node of a cluster.
    pub cluster: Option<std::sync::Arc<crate::cluster::Cluster>>,
}

impl App {
    pub fn new(cfg: Config) -> Result<App> {
        if cfg.demo && !(cfg.bind == "localhost" || cfg.bind.parse::<std::net::IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)) {
            anyhow::bail!("--demo opens the dashboard and ingest to everyone who can reach the port: it only runs on a loopback address (FEATHERSTAT_BIND is {})", cfg.bind);
        }
        let db = std::sync::Arc::new(Db::open(&cfg.db_path, cfg.threads, cfg.memory_mb)?);
        let uid = NEXT_UID.fetch_add(1, Ordering::SeqCst);
        // one-time steps on a database from an earlier version (both are no-ops afterwards)
        crate::legacy::import_platform(&cfg, &db)?;
        let projects = crate::projects::Registry::open(&db)?;
        let auth = std::sync::Arc::new(crate::auth::Auth::open(db.clone(), crate::auth::Settings { password: cfg.password.as_deref(), ingest_token: cfg.ingest_token.as_deref(), bind: &cfg.bind, demo: cfg.demo, args: &cfg.auth })?);
        let off = cfg.tz_offset_min * 60_000;
        let now = now_ms();
        let wm: Wm = match db.kv_get("wm").and_then(|s| serde_json::from_str::<Vec<Ms>>(&s).ok()) {
            Some(v) if v.len() == 4 => [v[0], v[1], v[2], v[3]],
            _ => crate::rollup::target_wm(now, off),
        };
        // a changed home timezone invalidates every bucket boundary
        let stored_off = db.kv_get("tz_offset_min").and_then(|s| s.parse::<i64>().ok());
        let rebuild = db.needs_rebuild || matches!(stored_off, Some(o) if o != cfg.tz_offset_min);
        db.kv_set("tz_offset_min", &cfg.tz_offset_min.to_string())?;
        if let Some(list) = db.kv_get("props_excluded").and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()) {
            crate::query::plan::PROPS_EXCLUDED.by(uid).write().extend(list);
        }
        let journal = crate::journal::Journal::open(&cfg.db_path, &db, cfg.dur.ack == "fast")?;
        let backup = crate::backup::Backups::new(&cfg)?;
        let trusted = crate::trust::Trusted::parse(cfg.dur.trusted_proxies.as_deref())?;
        let protect = crate::protect::Protect::new(&db, &cfg.protect, cfg.raw_retention_days)?;
        db.connect()?.execute_batch(crate::audit::DDL)?;
        let cluster = if cfg.cluster.on() { Some(crate::cluster::Cluster::new(cfg.cluster.clone(), &cfg.db_path)?) } else { None };
        Ok(App {
            uid,
            audit: auth.audit.clone(),
            projects,
            journal,
            backup,
            trusted,
            protect,
            cluster,
            cfg,
            db,
            off,
            wm: RwLock::new(wm),
            buffers: Mutex::new((0..NDS).map(|_| Vec::new()).collect()),
            sessions: Mutex::new(Sessionizer::default()),
            salt: Mutex::new((i64::MIN, [0; 16])),
            live: Live::new(),
            cache: Cache::new(),
            perf: Perf::new(),
            started: Instant::now(),
            ingested: AtomicU64::new(0),
            epochs: Default::default(),
            versions: Default::default(),
            rebuild_requested: AtomicBool::new(rebuild),
            rebuilding: AtomicBool::new(rebuild),
            shutdown: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            auth,
        })
    }

    /// Setup is done (or this is the demo): data is served and events are accepted.
    pub fn ready(&self) -> bool {
        self.auth.demo || self.auth.has_admin()
    }

    pub fn bump(&self, ds: usize) {
        self.epochs[ds].fetch_add(1, Ordering::SeqCst);
    }
    pub fn bump_all(&self) {
        for e in self.epochs.iter().chain(self.versions.iter()) {
            e.fetch_add(1, Ordering::SeqCst);
        }
    }
    pub fn epoch(&self, ds: usize) -> u64 {
        self.epochs[ds].load(Ordering::SeqCst)
    }
}
