//! Featherstat: cookieless product analytics and service observability on DuckDB.

mod accounts;
mod agent;
mod alerts;
mod analysis;
mod api;
mod app;
mod audit;
mod auth;
mod bench;
mod backup;
mod cluster;
mod db;
mod defaults;
mod enrich;
mod filter;
mod ingest;
mod insights;
mod journal;
mod legacy;
mod live;
mod meta;
mod monitors;
mod notify;
mod otlp;
mod outbound;
mod privacy;
mod projects;
mod protect;
mod query;
mod rollup;
mod schema;
mod scrub;
mod seed;
mod sqlguard;
mod traces;
mod transfer;
mod trust;
mod webui;

use anyhow::Result;
use app::{App, Config};
use clap::{Parser, Subcommand};
use std::net::SocketAddr;
use std::sync::Arc;

pub const TRACKER_JS: &str = include_str!("../tracker/dist/t.js");

/// `featherstat --version` (`-V` prints the number alone)
#[cfg(feature = "embed-ui")]
const LONG_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "\ntarget: ", env!("FEATHERSTAT_TARGET"), "\ndashboard: embedded in this binary (a --web-dir that exists is used instead)");
#[cfg(not(feature = "embed-ui"))]
const LONG_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "\ntarget: ", env!("FEATHERSTAT_TARGET"), "\ndashboard: not embedded, served from --web-dir (FEATHERSTAT_WEB_DIR, default web/dist)");

#[derive(Parser)]
#[command(name = "featherstat", version, long_version = LONG_VERSION, about = "Cookieless analytics and observability on DuckDB")]
struct Cli {
    /// The DuckDB database file: everything is in it (data, accounts, projects, audit log)
    #[arg(long, env = "FEATHERSTAT_DB", default_value = "data/featherstat.duckdb", global = true)]
    db: String,
    /// DuckDB worker threads
    #[arg(long, env = "FEATHERSTAT_THREADS", default_value_t = 4, global = true)]
    threads: usize,
    /// DuckDB memory limit in MB
    #[arg(long, env = "FEATHERSTAT_MEMORY_MB", default_value_t = 3072, global = true)]
    memory_mb: usize,
    /// Delete raw rows older than this many days; the rollups (and so every dashboard
    /// question they answer) are kept. Default: keep everything.
    #[arg(long, env = "FEATHERSTAT_RAW_RETENTION_DAYS", global = true)]
    raw_retention_days: Option<i64>,
    /// Home timezone as minutes east of UTC (day boundaries, visitor-id rotation). Default: this machine's.
    #[arg(long, env = "FEATHERSTAT_TZ_OFFSET_MIN", global = true, allow_hyphen_values = true)]
    tz_offset_min: Option<i64>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the server (the default)
    Serve {
        #[arg(long, env = "FEATHERSTAT_PORT", default_value_t = 7700)]
        port: u16,
        #[arg(long, env = "FEATHERSTAT_BIND", default_value = "127.0.0.1")]
        bind: String,
        /// Directory with the built dashboard
        #[arg(long, env = "FEATHERSTAT_WEB_DIR", default_value = "web/dist")]
        web_dir: String,
        /// A built-in ingest key: bearer token for /api/ingest/* and /v1/* (more keys: Settings → API keys)
        #[arg(long, env = "FEATHERSTAT_INGEST_TOKEN", hide_env_values = true)]
        ingest_token: Option<String>,
        /// Deprecated: one shared password for the dashboard. Create accounts instead (Settings → Users)
        #[arg(long, env = "FEATHERSTAT_PASSWORD", hide_env_values = true)]
        password: Option<String>,
        /// Demo mode: open to this machine without sign-in or ingest key, loopback only.
        /// For the local demo and its simulator; never for real data
        #[arg(long, env = "FEATHERSTAT_DEMO")]
        demo: bool,
        /// Days an invitation link works
        #[arg(long, env = "FEATHERSTAT_INVITE_DAYS", default_value_t = 7)]
        invite_days: u32,
        /// How often buffered rows are written, in ms
        #[arg(long, env = "FEATHERSTAT_FLUSH_MS", default_value_t = 500)]
        flush_ms: u64,
        #[command(flatten)]
        dur: journal::DurArgs,
        #[command(flatten)]
        cluster: cluster::ClusterArgs,
        #[command(flatten)]
        auth: auth::AuthArgs,
        #[command(flatten)]
        protect: protect::ProtectArgs,
        /// Mail server for email alerts, e.g. smtps://user:pass@smtp.example.com:465
        #[arg(long, env = "FEATHERSTAT_SMTP_URL", hide_env_values = true)]
        smtp_url: Option<String>,
        /// Sender of email alerts, e.g. "Featherstat <alerts@example.com>"
        #[arg(long, env = "FEATHERSTAT_SMTP_FROM")]
        smtp_from: Option<String>,
        /// A URL to GET once a minute while this server is healthy (a dead-man switch watched from elsewhere)
        #[arg(long, env = "FEATHERSTAT_HEARTBEAT_URL", hide_env_values = true)]
        heartbeat_url: Option<String>,
        /// Where people open the dashboard, for links in alert notifications (e.g. https://stats.example.com)
        #[arg(long, env = "FEATHERSTAT_PUBLIC_URL")]
        public_url: Option<String>,
    },
    /// Fill the database with synthetic history of an example SaaS product (for demos and benchmarks) and add the "Demo" dashboard
    Seed {
        /// Days of history ending now
        #[arg(long, default_value_t = 30)]
        days: u32,
        /// Events per day (requests, logs and metrics are scaled from it)
        #[arg(long, default_value_t = 1_000_000)]
        events_per_day: u64,
        /// Delete existing data first
        #[arg(long)]
        reset: bool,
    },
    /// Rebuild every rollup from the raw tables
    Rebuild,
    /// Replace the database (--db) with a backup. Stop the server first.
    Restore {
        /// A backup file written by POST /api/admin/backup or the backup schedule
        #[arg(long)]
        from: String,
        /// Replace an existing database (it is kept next to it as *.before-restore-<time>)
        #[arg(long)]
        force: bool,
    },
    /// Rewrite the database file without the space that deleted rows (retention, erasures)
    /// left behind. Stop the server first; the old file is kept as *.before-compact-<time>.
    Compact,
    /// Measure answer latency of a running server against a realistic query mix
    Bench(bench::BenchArgs),
    /// Collect this host's metrics (and optionally tail log files) into a Featherstat server
    Agent(agent::AgentArgs),
    /// Manage logins while the server is stopped (lost password, scripts)
    User {
        #[command(subcommand)]
        cmd: accounts::UserCmd,
    },
    /// Manage projects while the server is stopped; export one, import one
    Project {
        #[command(subcommand)]
        cmd: projects::ProjectCmd,
    },
    /// Manage a project's sources and their ingest keys while the server is stopped
    Source {
        #[command(subcommand)]
        cmd: projects::SourceCmd,
    },
    /// (tests) Run a query on the database of a stopped server and print the rows as JSON
    #[command(hide = true)]
    Peek { sql: String },
    /// (tests) Write accounts into --db, or a `.platform` directory next to it, the way earlier versions stored them
    #[command(hide = true)]
    LegacyFixture {
        #[arg(long)]
        spec: String,
    },
}

fn config(cli: &Cli) -> Config {
    let (port, bind, web_dir, ingest_token, password, flush_ms) = match &cli.cmd {
        Some(Cmd::Serve { port, bind, web_dir, ingest_token, password, flush_ms, .. }) => (*port, bind.clone(), web_dir.clone(), ingest_token.clone(), password.clone(), *flush_ms),
        _ => (
            std::env::var("FEATHERSTAT_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(7700),
            std::env::var("FEATHERSTAT_BIND").unwrap_or_else(|_| "127.0.0.1".into()),
            std::env::var("FEATHERSTAT_WEB_DIR").unwrap_or_else(|_| "web/dist".into()),
            std::env::var("FEATHERSTAT_INGEST_TOKEN").ok().filter(|s| !s.is_empty()),
            std::env::var("FEATHERSTAT_PASSWORD").ok().filter(|s| !s.is_empty()),
            500,
        ),
    };
    let truthy = |k: &str| std::env::var(k).map(|v| v == "1" || v == "true").unwrap_or(false);
    let (demo, invite_days) = match &cli.cmd {
        Some(Cmd::Serve { demo, invite_days, .. }) => (*demo, *invite_days),
        _ => (truthy("FEATHERSTAT_DEMO"), std::env::var("FEATHERSTAT_INVITE_DAYS").ok().and_then(|v| v.parse().ok()).unwrap_or(7)),
    };
    Config {
        port,
        bind,
        db_path: cli.db.clone(),
        web_dir,
        threads: cli.threads.max(1),
        memory_mb: cli.memory_mb.max(256),
        flush_ms: flush_ms.clamp(50, 10_000),
        tz_offset_min: cli.tz_offset_min.unwrap_or_else(app::local_offset_min),
        ingest_token: ingest_token.filter(|s| !s.is_empty()),
        password: password.filter(|s| !s.is_empty()),
        raw_retention_days: cli.raw_retention_days.filter(|d| *d > 0),
        dur: match &cli.cmd {
            Some(Cmd::Serve { dur, .. }) => dur.clone(),
            _ => Default::default(),
        },
        auth: match &cli.cmd {
            Some(Cmd::Serve { auth, .. }) => auth.clone(),
            _ => Default::default(),
        },
        protect: match &cli.cmd {
            Some(Cmd::Serve { protect, .. }) => protect.clone(),
            _ => Default::default(),
        },
        demo,
        invite_days,
        cluster: match &cli.cmd {
            Some(Cmd::Serve { cluster, .. }) => cluster.clone(),
            _ => Default::default(),
        },
    }
}

/// The database for a command-line tool: opened like the server opens it (so a file from
/// an earlier version is brought up to date first), nothing started. The server must be
/// stopped: it holds the file.
fn offline(mut cfg: Config) -> Result<App> {
    cfg.demo = false;
    App::new(cfg).map_err(|e| {
        let text = format!("{e:#}");
        if text.to_lowercase().contains("lock") {
            anyhow::anyhow!("the database is in use: the server is running and holds it.\nStop the server, run this command again, then start the server.\n(While it runs, do this in the dashboard.)\n\n{text}")
        } else {
            e
        }
    })
}

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,openraft=error".into())).with_target(false).init();
    let cli = Cli::parse();
    match &cli.cmd {
        Some(Cmd::Bench(args)) => return bench::run(args),
        Some(Cmd::Agent(args)) => return agent::run(args),
        _ => {}
    }
    if let Some(Cmd::Serve { smtp_url, smtp_from, heartbeat_url, public_url, .. }) = &cli.cmd {
        notify::configure(smtp_url.clone(), smtp_from.clone(), heartbeat_url.clone(), public_url.clone());
    }
    let cfg = config(&cli);
    match &cli.cmd {
        Some(Cmd::Restore { from, force }) => return backup::restore(from, &cli.db, *force),
        Some(Cmd::Peek { sql }) => {
            let t = db::Db::open_plain(&cli.db, cli.memory_mb)?.read(sql)?;
            println!("{}", serde_json::to_string(&t.rows.iter().map(|r| r.iter().map(|v| v.json()).collect::<Vec<_>>()).collect::<Vec<_>>())?);
            return Ok(());
        }
        Some(Cmd::Compact) => return privacy::compact(&cli.db),
        Some(Cmd::LegacyFixture { spec }) => return legacy::fixture(&cli.db, spec),
        // the settings are the cluster's, not this node's: the leader would undo the change
        Some(Cmd::User { .. } | Cmd::Project { .. } | Cmd::Source { .. } | Cmd::Seed { .. }) if cluster::dir_for(&cli.db).exists() => {
            anyhow::bail!("{0} belongs to a node of a cluster: make this change on the dashboard, or, if nobody can sign in, stop all nodes, move {0}.raft away on every one, run this command on the first node, and let the others join it again (docs/CLUSTER.md, \"Starting over from one node\")", cli.db);
        }
        Some(Cmd::User { cmd }) => return accounts::cli(&offline(cfg)?, cmd),
        Some(Cmd::Project { cmd: cmd @ (projects::ProjectCmd::Export { .. } | projects::ProjectCmd::Import { .. } | projects::ProjectCmd::Adopt { .. }) }) => return transfer::cli(cfg, cmd),
        Some(Cmd::Project { cmd }) => return projects::project_cli(&offline(cfg)?, cmd),
        Some(Cmd::Source { cmd }) => return projects::source_cli(&offline(cfg)?, cmd),
        Some(Cmd::Seed { days, events_per_day, reset }) => {
            let app = Arc::new(App::new(cfg)?);
            seed::run(&app, *days, *events_per_day, *reset)?;
            ingest::Writer::new(app.clone())?.rebuild()
        }
        Some(Cmd::Rebuild) => ingest::Writer::new(Arc::new(App::new(cfg)?))?.rebuild(),
        _ => {
            if cfg.cluster.on() {
                cfg.cluster.check()?;
                cluster::prepare(&cfg.db_path)?;
            } else if cluster::dir_for(&cfg.db_path).exists() {
                anyhow::bail!("{0} belongs to a node of a cluster ({0}.raft exists), and running it alone would make it different from the others. Set FEATHERSTAT_CLUSTER_ADDR, FEATHERSTAT_CLUSTER_PEERS and FEATHERSTAT_CLUSTER_SECRET, or, to leave the cluster for good, move {0}.raft away.", cfg.db_path);
            }
            serve(Arc::new(App::new(cfg)?))
        }
    }
}

/// What the log says about access when the server starts.
fn startup_notice(app: &App) {
    let a = &app.auth;
    let url = format!("http://{}:{}", if app.cfg.bind == "0.0.0.0" || app.cfg.bind == "::" { "<this server>" } else { app.cfg.bind.as_str() }, app.cfg.port);
    if a.shared_password().is_some() {
        tracing::warn!("FEATHERSTAT_PASSWORD is deprecated: everyone shares one login and the audit log cannot tell people apart. It signs in as '{}' (FEATHERSTAT_PASSWORD_ROLE).", a.shared_password().map(|r| r.name()).unwrap_or(""));
    }
    if a.demo {
        tracing::warn!("DEMO MODE (--demo): the dashboard and ingest are open to this machine without sign-in or ingest key. Loopback only. Do not use this for real data: run without --demo and create the first admin.");
        return;
    }
    if a.has_admin() {
        return;
    }
    tracing::warn!(
        "setup needed: nothing is shown and no events are accepted until an admin exists. Open {url} on this machine, or from elsewhere with this setup token: {}   (or from a shell, with the server stopped: featherstat --db {} user add --email you@example.com --role admin)",
        a.setup_token_shown(),
        app.cfg.db_path
    );
}

/// Every five seconds: session and key times and the audit queue. Hourly: prune the audit log.
async fn tick(app: Arc<App>) {
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(5));
    let mut n: u64 = 0;
    loop {
        iv.tick().await;
        n += 1;
        let hourly = n % 720 == 1;
        let app = app.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if app.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Err(e) = app.auth.flush() {
                tracing::warn!("auth: could not write session / audit state: {e:#}");
            }
            if hourly {
                if let Ok(conn) = app.db.connect() {
                    let _g = app.db.gate.read();
                    match audit::prune(&conn, app.auth.audit_days) {
                        Ok(n) if n > 0 => tracing::info!("audit log: removed {n} entries older than {} days", app.auth.audit_days),
                        _ => {}
                    }
                }
            }
        })
        .await;
    }
}

/// What only the server that answers requests does (in a cluster: the node that leads).
pub fn lead(app: &Arc<App>) {
    tokio::spawn(monitors::prober(app.clone()));
    tokio::spawn(alerts::run(app.clone()));
    tokio::spawn(insights::feed::run(app.clone()));
    tokio::spawn(bench::self_metrics(app.clone()));
    tokio::spawn(notify::heartbeat(app.clone()));
    tokio::spawn(tick(app.clone()));
}

async fn stop_signal(app: Arc<App>) {
    // Ctrl-C, or SIGTERM from a container runtime
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
    if let Some(c) = &app.cluster {
        tracing::info!("shutting down: handing over to another node");
        cluster::hand_over(c).await;
    }
    tracing::info!("shutting down: flushing buffered rows");
}

fn serve(app: Arc<App>) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).max_blocking_threads(32).enable_all().build()?;
    rt.block_on(async move {
        if app.cluster.is_none() {
            defaults::install(&app)?;
        }
        let mut writer = ingest::Writer::new(app.clone())?;
        // open sessions, unique-visitor state, and whatever the journal holds beyond the database
        writer.recover()?;
        let j = app.clone();
        let journal_thread = std::thread::Builder::new().name("journal".into()).spawn(move || journal::run(j))?;
        let writer_thread = std::thread::Builder::new().name("writer".into()).spawn(move || writer.run())?;
        tokio::spawn(live::ticker(app.clone()));
        let addr: SocketAddr = format!("{}:{}", app.cfg.bind, app.cfg.port).parse()?;
        // alone, this server leads from the start; in a cluster `cluster::watch` says when
        let (listener, front) = if app.cluster.is_some() {
            (None, Some(cluster::start(app.clone()).await?))
        } else {
            lead(&app);
            (Some(tokio::net::TcpListener::bind(addr).await?), None)
        };
        tracing::info!(
            "featherstat listening on http://{addr}  db={}  projects={}  home tz offset={} min  mode={}",
            app.cfg.db_path,
            app.projects.projects(false).len(),
            app.cfg.tz_offset_min,
            if app.cluster.is_some() { "cluster node" } else if app.auth.demo { "DEMO (open, this machine only)" } else if app.auth.has_admin() { "accounts" } else { "setup needed" }
        );
        if app.cluster.is_none() {
            startup_notice(&app);
        }
        let service = api::router(app.clone()).into_make_service_with_connect_info::<SocketAddr>();
        match (listener, front) {
            (Some(l), _) => axum::serve(l, service).with_graceful_shutdown(stop_signal(app.clone())).await?,
            (_, Some(f)) => {
                use axum::serve::ListenerExt;
                axum::serve(f.tap_io(|_| {}), service).with_graceful_shutdown(stop_signal(app.clone())).await?;
                // connections passed on to the leader get a moment to finish
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            _ => unreachable!(),
        }
        // last rows, checkpoint; then sessions and audit entries still in memory
        let stop = app.clone();
        tokio::task::spawn_blocking(move || {
            stop.shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
            for _ in 0..600 {
                if stop.stopped.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            writer_thread.join().ok();
            journal_thread.join().ok();
            stop.auth.flush().ok();
        })
        .await
        .ok();
        Ok(())
    })
}
