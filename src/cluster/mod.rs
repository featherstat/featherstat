//! Several servers with one database between them (docs/CLUSTER.md).
//!
//! One node leads: it takes every request, exactly as a single server does, except that a
//! batch of the ingest journal counts as stored only once a majority of the nodes has it on
//! disk (`journal::run` → [`Cluster::propose`]). The others apply the same records to their
//! own database through the code that replays a journal after a crash, and pass connections
//! on to the leader. When the leader is gone they elect another one.
//!
//! What goes through the replicated log (OpenRaft, `log.rs`):
//!  - ingest records, byte for byte as the journal has them, in the sessionizer's order;
//!  - control records in the same sequence: changes to the settings tables (`meta.rs`) and
//!    erasures. Rollups, sessions and caches are derived on every node.
//!
//! What does not: the day's visitor salt. It is sent to the nodes directly and kept in
//! `<db>.salt` on each, so that it is gone everywhere when the day is over.
//!
//! A node that stops being the leader starts its process over (`restart`): what it had in
//! memory may be ahead of what the majority agreed on. Its database never is, because the
//! writer waits for the majority before it commits a batch.

pub mod log;
pub mod meta;
mod net;

use crate::app::App;
use crate::journal::{Payload, Wire};
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use log::{Applied, LogStore};
use openraft::storage::{EntryResponder, RaftSnapshotBuilder, RaftStateMachine};
use openraft::type_config::async_runtime::WatchReceiver;
use openraft::{BasicNode, EntryPayload, Instant as _, ServerState};
use parking_lot::Mutex;
use serde_json::{json, Value as J};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// One group commit of the leader's journal.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Blob {
    /// positions of the first and the last record in `bytes`
    pub first: u64,
    pub upto: u64,
    /// the run of the server that wrote it (it has the rows in memory already)
    pub origin: u64,
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

impl std::fmt::Display for Blob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "records {}..={} ({} bytes)", self.first, self.upto, self.bytes.len())
    }
}

openraft::declare_raft_types!(
    pub C:
        D = Blob,
        R = (),
        NodeId = u64,
        Node = BasicNode,
);

pub type LogId = openraft::alias::LogIdOf<C>;
pub type Vote = openraft::alias::VoteOf<C>;
pub type StoredMembership = openraft::alias::StoredMembershipOf<C>;
pub type SnapshotMeta = openraft::alias::SnapshotMetaOf<C>;
type Snapshot = openraft::alias::SnapshotOf<C, Snap>;
type Raft = openraft::Raft<C, Machine>;

#[cfg(test)]
pub fn log_id(term: u64, node: u64, index: u64) -> LogId {
    use openraft::vote::RaftLeaderId;
    openraft::LogId::new(<C as openraft::RaftTypeConfig>::LeaderId::new(term, node).to_committed(), index)
}
#[cfg(test)]
pub fn term_of(id: &LogId) -> u64 {
    id.committed_leader_id().term
}

const HEARTBEAT_MS: u64 = 300;
const ELECTION_MS: (u64, u64) = (1500, 3000);
/// A leader that has not heard from a majority for this long stops answering.
const LEASE_MS: u64 = 2500;
/// How long a connection waits for a leader before it gets a 503.
const FIND_LEADER: Duration = Duration::from_secs(8);

#[derive(clap::Args, Clone, Debug, Default)]
pub struct ClusterArgs {
    /// Run as one node of a cluster: the address (host:port) at which the other nodes reach
    /// this one. A port of its own, on a private network. See docs/CLUSTER.md
    #[arg(long, env = "FEATHERSTAT_CLUSTER_ADDR")]
    pub cluster_addr: Option<String>,
    /// The addresses of all nodes, this one included, comma-separated and in the same order
    /// everywhere. The first one starts the cluster (with the data it has)
    #[arg(long, env = "FEATHERSTAT_CLUSTER_PEERS", value_delimiter = ',')]
    pub cluster_peers: Vec<String>,
    /// The secret the nodes share (at least 16 characters)
    #[arg(long, env = "FEATHERSTAT_CLUSTER_SECRET", hide_env_values = true)]
    pub cluster_secret: Option<String>,
    /// The address to listen on for the other nodes (default: 0.0.0.0 and the port of --cluster-addr)
    #[arg(long, env = "FEATHERSTAT_CLUSTER_BIND")]
    pub cluster_bind: Option<String>,
    /// How much of the replicated log to keep, in MB. A node that was away for longer than
    /// this covers gets a copy of the whole database instead
    #[arg(long, env = "FEATHERSTAT_CLUSTER_LOG_MB", default_value_t = 512)]
    pub cluster_log_mb: u64,
    /// Let a node that holds data of its own join, and replace that data with the cluster's
    #[arg(long, env = "FEATHERSTAT_CLUSTER_REPLACE_DATA")]
    pub cluster_replace_data: bool,
}

impl ClusterArgs {
    pub fn on(&self) -> bool {
        self.cluster_addr.as_deref().is_some_and(|a| !a.trim().is_empty())
    }
    pub fn check(&self) -> Result<()> {
        let me = self.cluster_addr.as_deref().unwrap_or("");
        if self.cluster_peers.len() < 3 || self.cluster_peers.len() % 2 == 0 {
            bail!("a cluster needs an odd number of nodes, three or more: with two, losing one stops both (FEATHERSTAT_CLUSTER_PEERS names {})", self.cluster_peers.len());
        }
        if !self.cluster_peers.iter().any(|p| p == me) {
            bail!("FEATHERSTAT_CLUSTER_ADDR ({me}) is not one of FEATHERSTAT_CLUSTER_PEERS ({})", self.cluster_peers.join(","));
        }
        if self.cluster_peers.iter().collect::<BTreeSet<_>>().len() != self.cluster_peers.len() {
            bail!("FEATHERSTAT_CLUSTER_PEERS names a node twice");
        }
        if self.cluster_secret.as_deref().map(str::len).unwrap_or(0) < 16 {
            bail!("set FEATHERSTAT_CLUSTER_SECRET to the same random text of at least 16 characters on every node (for example: openssl rand -hex 24)");
        }
        Ok(())
    }
}

pub fn dir_for(db_path: &str) -> PathBuf {
    PathBuf::from(format!("{db_path}.raft"))
}

const INCOMING: &str = "incoming.duckdb";
const INSTALL: &str = "install";

/// Before the database is opened: put a copy that arrived from the leader in its place.
/// Every step can be repeated, so a crash anywhere in here is finished by the next start.
pub fn prepare(db_path: &str) -> Result<()> {
    let dir = dir_for(db_path);
    let Some(meta) = log::get_file::<SnapshotMeta>(&dir, INSTALL)? else {
        // a transfer that was cut off, or copies made for others
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if e.path().extension().is_some_and(|x| x == "duckdb") {
                std::fs::remove_file(e.path()).ok();
            }
        }
        return Ok(());
    };
    let new = dir.join(INCOMING);
    if new.exists() {
        for ext in [".wal", ".journal"] {
            let p = PathBuf::from(format!("{db_path}{ext}"));
            if p.is_dir() {
                std::fs::remove_dir_all(&p)?;
            } else if p.exists() {
                std::fs::remove_file(&p)?;
            }
        }
        std::fs::rename(&new, db_path)?;
        if let Some(d) = Path::new(db_path).parent().filter(|d| !d.as_os_str().is_empty()) {
            log::sync_dir(d)?;
        }
    }
    log::put_file(&dir, "applied", &Applied { log_id: meta.last_log_id, membership: meta.last_membership.clone() })?;
    std::fs::remove_file(dir.join(INSTALL))?;
    log::sync_dir(&dir)?;
    tracing::info!("cluster: the database copy received from the leader is in place");
    Ok(())
}

/// A copy of the database: this node's own (made when it is needed), or one that arrived.
#[derive(Debug, Clone)]
pub enum Snap {
    Own,
    File(PathBuf),
}

pub struct Cluster {
    pub args: ClusterArgs,
    dir: PathBuf,
    id: u64,
    /// this run of the process: tells our own log entries from another leader's
    run: u64,
    raft: OnceLock<Raft>,
    /// raft's own runtime, and the one the web server and everything else runs on
    rt: OnceLock<tokio::runtime::Handle>,
    main: OnceLock<tokio::runtime::Handle>,
    log: OnceLock<LogStore>,
    app: OnceLock<Arc<App>>,
    /// Leading, caught up, and in touch with a majority: requests are answered here.
    active: AtomicBool,
    stopping: AtomicBool,
    /// Asked to stop: it hands over, still votes, and does not start over any more.
    leaving: AtomicBool,
    /// Records of this run are in the journal: another leader's must not be mixed with them.
    led: AtomicBool,
    /// A copy from the leader waits to be put in place: nothing is applied to the old one.
    replaced: AtomicBool,
    /// Where the leader is (its cluster address).
    leader: tokio::sync::watch::Sender<Option<String>>,
    applied: Mutex<Applied>,
    /// Entries applied but not yet known to be in the database for good: (up to which record, what to note)
    pending: Mutex<VecDeque<(u64, Applied, Instant)>>,
    last_membership: Mutex<StoredMembership>,
    last_lsn: AtomicU64,
    /// The log up to this entry holds rows that were erased: it has to go.
    purge_to: AtomicU64,
    joining: Arc<tokio::sync::Mutex<()>>,
    pub meta: meta::Sync,
    since: Mutex<Option<Instant>>,
}

impl Cluster {
    pub fn new(args: ClusterArgs, db_path: &str) -> Result<Arc<Cluster>> {
        args.check()?;
        let dir = dir_for(db_path);
        std::fs::create_dir_all(&dir)?;
        // An id is never used for two different logs: a node that lost its disk comes back as
        // a new member, or it could vote as if it still had what it once acknowledged.
        let id = match log::get_file::<u64>(&dir, "id")? {
            Some(id) => id,
            None => {
                let id = rand::random::<u64>() >> 12 | 1;
                log::put_file(&dir, "id", &id)?;
                id
            }
        };
        let applied: Applied = log::get_file(&dir, "applied")?.unwrap_or_default();
        Ok(Arc::new(Cluster {
            args,
            dir,
            id,
            run: rand::random(),
            raft: OnceLock::new(),
            rt: OnceLock::new(),
            main: OnceLock::new(),
            log: OnceLock::new(),
            app: OnceLock::new(),
            active: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            leaving: AtomicBool::new(false),
            led: AtomicBool::new(false),
            replaced: AtomicBool::new(false),
            leader: tokio::sync::watch::Sender::new(None),
            last_membership: Mutex::new(applied.membership.clone()),
            applied: Mutex::new(applied),
            pending: Mutex::new(VecDeque::new()),
            last_lsn: AtomicU64::new(0),
            purge_to: AtomicU64::new(0),
            joining: Default::default(),
            meta: Default::default(),
            since: Mutex::new(None),
        }))
    }

    fn raft(&self) -> &Raft {
        self.raft.get().expect("the cluster has started")
    }
    fn app(&self) -> &Arc<App> {
        self.app.get().expect("the cluster has started")
    }
    fn addr(&self) -> &str {
        self.args.cluster_addr.as_deref().unwrap_or("")
    }
    pub fn active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Hand a group commit of the journal to the majority. Blocks the journal thread until
    /// it is stored there. Err = this node does not lead (any more).
    pub fn propose(&self, first: u64, upto: u64, bytes: Vec<u8>) -> Result<(), String> {
        let (Some(rt), Some(raft)) = (self.rt.get(), self.raft.get()) else { return Err("the cluster has not started".into()) };
        rt.block_on(async {
            let mut write = std::pin::pin!(raft.client_write(Blob { first, upto, origin: self.run, bytes }));
            loop {
                match tokio::time::timeout(Duration::from_millis(250), &mut write).await {
                    Ok(r) => return r.map(|_| ()).map_err(|e| e.to_string()),
                    Err(_) if self.app().stopped.load(Ordering::SeqCst) => return Err("stopping".into()),
                    Err(_) => {}
                }
            }
        })
    }

    /// Start over with an empty memory: see the module comment.
    pub fn restart(&self, why: &str) {
        if self.leaving.load(Ordering::SeqCst) {
            return;
        }
        if self.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        self.active.store(false, Ordering::SeqCst);
        tracing::warn!("cluster: {why}: starting over as a follower");
        std::thread::sleep(Duration::from_millis(100));
        use std::os::unix::process::CommandExt;
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(std::env::args_os().next().unwrap_or_default()));
        let e = std::process::Command::new(exe).args(std::env::args_os().skip(1)).env(crate::db::TAKES_OVER, "1").exec();
        tracing::error!("cluster: could not start over ({e}): stopping, so that the service manager can");
        std::process::exit(75);
    }

    /// What this node has in its database for good moves with the writer's checkpoints.
    fn note_applied(&self) -> io::Result<()> {
        let kept = self.app().journal.kept();
        let newest = {
            let mut p = self.pending.lock();
            let mut newest = None;
            while p.front().is_some_and(|x| x.0 <= kept) {
                newest = p.pop_front().map(|x| x.1);
            }
            newest
        };
        if let Some(a) = newest {
            log::put_file(&self.dir, "applied", &a)?;
            *self.applied.lock() = a;
        }
        Ok(())
    }

    /// Have the writer store everything it has and checkpoint, and note it.
    async fn settle(&self, copy_to: Option<PathBuf>) -> io::Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.app().protect.jobs.lock().push(crate::protect::Job::Settle(copy_to, tx));
        rx.await.map_err(|_| io::Error::other("the writer has stopped"))?.map_err(io::Error::other)?;
        self.note_applied()
    }

    /// Drop the log up to `keep` bytes from its end (as far as the database covers it).
    async fn shorten(&self, keep: u64) -> Result<()> {
        let Some(cut) = self.log.get().and_then(|l| l.cut_for(keep)) else { return Ok(()) };
        let raft = self.raft();
        let have = |m: &openraft::RaftMetrics<C>| m.snapshot.map(|s| s.index).unwrap_or(0);
        let before = have(&raft.metrics().borrow_watched());
        if before < cut {
            raft.trigger().snapshot().await?;
            raft.wait(Some(Duration::from_secs(60))).metrics(|m| have(m) >= cut || have(m) > before, "a checkpoint that covers the log").await.ok();
        }
        let upto = have(&raft.metrics().borrow_watched()).min(cut);
        if upto > 0 {
            raft.trigger().purge_log(upto).await?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ control records

    /// Replicate what changed in the settings tables. Returns once a majority has it.
    pub async fn sync_meta(&self) -> Result<(), String> {
        if !self.active() {
            return Err("this node does not lead".into());
        }
        let app = self.app().clone();
        let lsn = tokio::task::spawn_blocking(move || app.cluster.as_ref().unwrap().meta.changes(&app)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))?;
        self.app().journal.wait(lsn).await
    }

    /// An erasure that was done here has to be done on every node.
    pub async fn replicate_erase(&self, req: &crate::privacy::EraseReq) -> Result<(), String> {
        let lsn = self.app().journal.append_control(&json!({"erase": req}).to_string());
        self.app().journal.wait(lsn).await?;
        meta::mark(self.app(), lsn).ok();
        self.forget_log();
        Ok(())
    }

    /// Everything in the log until now has to leave the disk (`upkeep` sees to it).
    fn forget_log(&self) {
        let last = self.raft().metrics().borrow_watched().last_log_index.unwrap_or(0);
        self.purge_to.fetch_max(last, Ordering::SeqCst);
    }

    // ------------------------------------------------------------ status

    /// Members in touch with this (leading) node, itself included, and how many entries the
    /// one furthest behind lacks.
    pub fn ready(&self) -> (usize, u64) {
        let Some(raft) = self.raft.get() else { return (0, 0) };
        let m = raft.metrics().borrow_watched().clone();
        let last = m.last_log_index.unwrap_or(0);
        let up = |id: &u64| *id == self.id || m.heartbeat.as_ref().and_then(|h| h.get(id)).and_then(|t| t.as_ref()).is_some_and(|t| (t.elapsed().as_millis() as u64) < LEASE_MS);
        let behind = m.replication.iter().flatten().map(|(_, l)| last.saturating_sub(l.map(|x| x.index).unwrap_or(0))).max().unwrap_or(0);
        (m.membership_config.voter_ids().filter(up).count(), behind)
    }

    pub fn json(&self) -> J {
        let Some(raft) = self.raft.get() else { return json!({"id": self.id.to_string(), "state": "starting"}) };
        let m = raft.metrics().borrow_watched().clone();
        let voters: BTreeSet<u64> = m.membership_config.voter_ids().collect();
        let last = m.last_log_index.unwrap_or(0);
        let leading = self.active();
        let nodes: Vec<J> = m
            .membership_config
            .nodes()
            .map(|(id, n)| {
                let behind = if *id == self.id { Some(0) } else { m.replication.as_ref().and_then(|r| r.get(id)).map(|l| last.saturating_sub(l.map(|x| x.index).unwrap_or(0))) };
                let seen = m.heartbeat.as_ref().and_then(|h| h.get(id)).and_then(|t| t.as_ref()).map(|t| t.elapsed().as_millis() as u64);
                json!({
                    "id": id.to_string(), "addr": n.addr, "this": *id == self.id, "voter": voters.contains(id), "leader": m.current_leader == Some(*id),
                    // only the leader knows these two
                    "behind": if leading { json!(behind) } else { J::Null },
                    "seen_ms": if leading && *id != self.id { json!(seen) } else { J::Null },
                    "up": if !leading { J::Null } else { json!(*id == self.id || seen.is_some_and(|s| s < LEASE_MS)) },
                })
            })
            .collect();
        json!({
            "id": self.id.to_string(),
            "addr": self.addr(),
            "state": if leading { "leader" } else if m.state == ServerState::Leader { "taking over" } else if voters.contains(&self.id) { "follower" } else { "joining" },
            "leader": self.leader.borrow().clone(),
            "term": m.current_term,
            "leading_for_s": self.since.lock().filter(|_| leading).map(|t| t.elapsed().as_secs()),
            "nodes": nodes,
            "expected": self.args.cluster_peers.len(),
            "last_index": last,
            "applied_index": m.last_applied.map(|x| x.index),
            "log_bytes": self.log.get().map(|l| l.bytes()),
        })
    }
}

// ---------------------------------------------------------------- the state machine

#[derive(Clone)]
pub struct Machine(Arc<Cluster>);

impl Machine {
    /// One record of another leader (or of an earlier run of this server).
    async fn record(&self, r: Wire) -> io::Result<()> {
        let app = self.0.app().clone();
        // the writer takes what is waiting twice a second: do not run away from it while catching up
        while app.journal.backlog.load(Ordering::Relaxed) > 500_000 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        match r.what {
            Payload::Control(text) => {
                let erase = {
                    let app = app.clone();
                    let lsn = r.lsn;
                    tokio::task::spawn_blocking(move || meta::apply(&app, lsn, &text)).await.map_err(io::Error::other)?.map_err(|e| io::Error::other(format!("{e:#}")))?
                };
                if let Some(req) = erase {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    app.protect.jobs.lock().push(crate::protect::Job::Erase(req, tx));
                    // (rows accepted before it are erased too: the writer flushes first)
                    match rx.await {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => return Err(io::Error::other(format!("an erasure failed on this node: {e}"))),
                        Err(_) => return Err(io::Error::other("the writer has stopped")),
                    }
                    meta::mark(&app, r.lsn).map_err(|e| io::Error::other(format!("{e:#}")))?;
                    self.0.forget_log();
                }
                app.journal.replicated(r.lsn);
            }
            Payload::Rows { ds, rows, extra } => app.replay(r.lsn, ds, rows, extra),
        }
        Ok(())
    }
}

impl RaftStateMachine<C> for Machine {
    type SnapshotData = Snap;
    type SnapshotBuilder = Machine;

    async fn applied_state(&mut self) -> Result<(Option<LogId>, StoredMembership), io::Error> {
        let a = self.0.applied.lock().clone();
        Ok((a.log_id, a.membership))
    }

    async fn apply<S>(&mut self, mut entries: S) -> Result<(), io::Error>
    where
        S: futures_util::Stream<Item = Result<EntryResponder<C>, io::Error>> + Unpin + openraft::OptionalSend,
    {
        let c = self.0.clone();
        while let Some(x) = entries.next().await {
            let (entry, done) = x?;
            if c.replaced.load(Ordering::SeqCst) {
                std::future::pending::<()>().await; // `install_snapshot` is starting the process over
            }
            match entry.payload {
                EntryPayload::Blank => {}
                EntryPayload::Membership(m) => *c.last_membership.lock() = StoredMembership::new(Some(entry.log_id), m),
                EntryPayload::Normal(b) => {
                    if b.origin != c.run {
                        if c.led.load(Ordering::SeqCst) {
                            c.restart("another node has led in between");
                            std::future::pending::<()>().await; // (leaving: the next start takes it from the log)
                        }
                        for r in crate::journal::decode(&b.bytes).map_err(io::Error::other)? {
                            self.record(r).await?;
                        }
                    }
                    c.last_lsn.fetch_max(b.upto, Ordering::SeqCst);
                    c.app().journal.set_durable(b.upto);
                }
            }
            let membership = c.last_membership.lock().clone();
            {
                // (a mark every 100 ms is enough: this list is kept until the next checkpoint)
                let next = (c.last_lsn.load(Ordering::SeqCst), Applied { log_id: Some(entry.log_id), membership }, Instant::now());
                let mut p = c.pending.lock();
                match p.back_mut() {
                    Some(b) if b.2.elapsed().as_millis() < 100 => (b.0, b.1) = (next.0, next.1),
                    _ => p.push_back(next),
                }
            }
            if let Some(d) = done {
                d.send(());
            }
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Machine {
        self.clone()
    }

    async fn install_snapshot(&mut self, meta: &SnapshotMeta, snap: Snap) -> Result<(), io::Error> {
        let Snap::File(path) = snap else { return Err(io::Error::other("not a received copy")) };
        if path != self.0.dir.join(INCOMING) {
            std::fs::rename(&path, self.0.dir.join(INCOMING))?;
        }
        log::put_file(&self.0.dir, INSTALL, meta)?;
        // the open database cannot be swapped under its feet: `prepare` does it on the way up
        self.0.replaced.store(true, Ordering::SeqCst);
        let c = self.0.clone();
        std::thread::spawn(move || {
            // (long enough for the leader to hear that it arrived)
            std::thread::sleep(Duration::from_millis(400));
            c.restart("a copy of the whole database arrived from the leader");
        });
        Ok(())
    }

    /// The database is the snapshot: nothing is copied until a node needs it.
    async fn get_current_snapshot(&mut self) -> Result<Option<Snapshot>, io::Error> {
        let a = self.0.applied.lock().clone();
        Ok(a.log_id.map(|id| Snapshot { meta: SnapshotMeta { last_log_id: Some(id), last_membership: a.membership }, snapshot: Snap::Own }))
    }
}

impl RaftSnapshotBuilder<C> for Machine {
    type SnapshotData = Snap;
    async fn build_snapshot(&mut self) -> Result<Snapshot, io::Error> {
        self.0.settle(None).await?;
        let a = self.0.applied.lock().clone();
        Ok(Snapshot { meta: SnapshotMeta { last_log_id: a.log_id, last_membership: a.membership }, snapshot: Snap::Own })
    }
}

// ---------------------------------------------------------------- running

/// Start the node. The writer and the journal thread are running, the database holds what
/// its last run left. Returns where the public listener's connections come out.
pub async fn start(app: Arc<App>) -> Result<net::Front> {
    let c = app.cluster.clone().expect("cluster mode");
    c.app.set(app.clone()).ok();
    c.main.set(tokio::runtime::Handle::current()).ok();
    c.last_lsn.store(app.journal.enqueued(), Ordering::SeqCst);
    let store = LogStore::open(&c.dir).with_context(|| format!("the cluster log in {}", c.dir.display()))?;
    // a copy that was put in place covers everything up to its position
    if let Some(id) = c.applied.lock().log_id {
        use openraft::storage::RaftLogStorage;
        let mut s = store.clone();
        let st = s.get_log_state().await?;
        if st.last_log_id.is_none_or(|l| l.index < id.index) {
            s.purge(id).await?;
        }
    }
    c.log.set(store.clone()).ok();
    let cfg = openraft::Config {
        cluster_name: "featherstat".into(),
        heartbeat_interval: HEARTBEAT_MS,
        election_timeout_min: ELECTION_MS.0,
        election_timeout_max: ELECTION_MS.1,
        max_payload_entries: 64,
        snapshot_policy: openraft::SnapshotPolicy::Never,
        max_in_snapshot_log_to_keep: u64::MAX / 2,
        install_snapshot_timeout: 3_600_000,
        enable_pre_vote: Some(true),
        ..Default::default()
    }
    .validate()?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(3).thread_name("raft").enable_all().build()?;
    c.rt.set(rt.handle().clone()).ok();
    let (c2, cfg) = (c.clone(), Arc::new(cfg));
    let raft = rt.spawn(async move { Raft::new(c2.id, cfg, net::Factory::new(c2.clone()), store, Machine(c2)).await }).await??;
    c.raft.set(raft).ok();
    let front = net::listen(c.clone()).await?;
    rt.spawn(watch(c.clone()));
    rt.spawn(join(c.clone()));
    rt.spawn(upkeep(c.clone()));
    std::mem::forget(rt); // it lives as long as the process
    tracing::info!("cluster: node {} at {} of {}", c.id, c.addr(), c.args.cluster_peers.join(", "));
    Ok(front)
}

/// Follow who leads; take over and step back.
async fn watch(c: Arc<Cluster>) {
    let mut iv = tokio::time::interval(Duration::from_millis(100));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut taking_over: Option<tokio::task::JoinHandle<Result<()>>> = None;
    let mut elected: Option<Instant> = None;
    loop {
        iv.tick().await;
        let m = c.raft().metrics().borrow_watched().clone();
        if let Err(e) = &m.running_state {
            tracing::error!("cluster: {e}");
            tokio::time::sleep(Duration::from_secs(1)).await;
            c.restart("consensus stopped");
        }
        let leads = m.state == ServerState::Leader;
        let addr = m.current_leader.and_then(|l| m.membership_config.nodes().find(|(id, _)| **id == l).map(|(_, n)| n.addr.clone()));
        c.leader.send_if_modified(|x| {
            let new = *x != addr;
            if new {
                match &addr {
                    Some(a) if a == c.addr() => {}
                    Some(a) => tracing::info!("cluster: {a} leads"),
                    None => tracing::warn!("cluster: no leader"),
                }
                *x = addr.clone();
            }
            new
        });
        if leads && elected.is_none() {
            elected = Some(Instant::now());
            taking_over = Some(tokio::spawn(take_over(c.clone())));
        }
        if let Some(t) = taking_over.take_if(|t| t.is_finished()) {
            match t.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => c.restart(&format!("taking over failed ({e:#})")),
                Err(e) => c.restart(&format!("taking over failed ({e})")),
            }
        }
        if let Some(since) = elected {
            if !leads {
                c.restart("another node leads now");
            }
            let voters = m.membership_config.voter_ids().count();
            let quiet = m.last_quorum_acked.as_ref().map(|t| t.elapsed()).unwrap_or_else(|| since.elapsed());
            if voters > 1 && quiet.as_millis() as u64 > LEASE_MS {
                c.restart("no contact with a majority of the nodes");
            }
        }
    }
}

/// This node was elected. Everything the majority has is applied first; then it serves.
async fn take_over(c: Arc<Cluster>) -> Result<()> {
    let t0 = Instant::now();
    c.raft().ensure_linearizable(openraft::ReadPolicy::ReadIndex).await?;
    let app = c.app().clone();
    let a = app.clone();
    c.led.store(true, Ordering::SeqCst);
    let lsn = tokio::task::spawn_blocking(move || -> Result<u64> {
        meta::reload(&a)?;
        crate::defaults::install(&a)?;
        a.cluster.as_ref().unwrap().meta.everything(&a)
    })
    .await??;
    app.journal.wait(lsn).await.map_err(anyhow::Error::msg)?;
    *c.since.lock() = Some(Instant::now());
    c.active.store(true, Ordering::SeqCst);
    {
        let _main = c.main.get().unwrap().enter();
        crate::lead(&app);
    }
    tracing::info!("cluster: this node leads (ready in {} ms, {} nodes)", t0.elapsed().as_millis(), c.raft().metrics().borrow_watched().membership_config.voter_ids().count());
    crate::startup_notice(&app);
    Ok(())
}

/// Become a member: start the cluster (the first node, when nobody has one yet) or ask the leader.
async fn join(c: Arc<Cluster>) {
    let mut said = String::new();
    let mut say = |text: String| {
        if text != said {
            tracing::info!("cluster: {text}");
            said = text;
        }
    };
    let rows = {
        let app = c.app().clone();
        tokio::task::spawn_blocking(move || app.db.read("SELECT (SELECT count(*) FROM events) + (SELECT count(*) FROM requests) + (SELECT count(*) FROM logs) + (SELECT count(*) FROM metrics)").ok().and_then(|t| t.rows[0][0].as_i64()).unwrap_or(0)).await.unwrap_or(0)
    };
    let mut iv = tokio::time::interval(Duration::from_secs(1));
    loop {
        iv.tick().await;
        let m = c.raft().metrics().borrow_watched().clone();
        if m.membership_config.voter_ids().any(|v| v == c.id) {
            return;
        }
        let mut known = 0;
        let mut leader = None;
        for p in c.args.cluster_peers.iter().filter(|p| *p != c.addr()) {
            match net::call(&c, p, "/state", &json!({})).await {
                Ok(s) => {
                    known += 1;
                    if let Some(l) = s["leader"].as_str() {
                        leader = Some(l.to_string());
                    } else if s["member"] == true {
                        leader = leader.or(Some(String::new()));
                    }
                }
                Err(e) => say(format!("waiting for {p} ({e})")),
            }
        }
        match leader {
            Some(l) if l.is_empty() => say("waiting for the cluster to elect a leader".into()),
            Some(l) => {
                // (once the leader has begun, what is here is on its way out or already replaced)
                let fresh = c.applied.lock().log_id.is_none();
                if fresh && rows > 0 && !c.args.cluster_replace_data {
                    say(format!("NOT joining: this node's database holds {rows} rows of its own, which joining would replace with the cluster's. Move {} away, or start with --cluster-replace-data", c.app().cfg.db_path));
                    continue;
                }
                let ask = json!({"id": c.id.to_string(), "addr": c.addr(), "version": env!("CARGO_PKG_VERSION"), "tz_offset_min": c.app().cfg.tz_offset_min});
                match net::call(&c, &l, "/join", &ask).await {
                    Ok(r) => say(format!("joining through {l}: {}", r["state"].as_str().unwrap_or("asked"))),
                    Err(e) => say(format!("{l} did not let this node join: {e}")),
                }
            }
            None if known + 1 == c.args.cluster_peers.len() && c.args.cluster_peers[0] == c.addr() => {
                say("nobody has a cluster yet: starting one with this node's data".into());
                let me = BTreeMap::from([(c.id, BasicNode::new(c.addr()))]);
                if let Err(e) = c.raft().initialize(me).await {
                    tracing::error!("cluster: {e}");
                }
            }
            None if known + 1 == c.args.cluster_peers.len() => say(format!("waiting for {} to start the cluster", c.args.cluster_peers[0])),
            None => {}
        }
    }
}

/// A node asks the leader to become a member. It asks again every second until it is one.
pub(crate) fn asked_to_join(c: &Arc<Cluster>, q: &J) -> Result<J> {
    if !c.active() {
        bail!("this node does not lead");
    }
    let id: u64 = q["id"].as_str().and_then(|s| s.parse().ok()).context("no id")?;
    let addr = q["addr"].as_str().context("no address")?.to_string();
    if !c.args.cluster_peers.contains(&addr) {
        bail!("{addr} is not in this node's FEATHERSTAT_CLUSTER_PEERS ({})", c.args.cluster_peers.join(","));
    }
    let tz = c.app().cfg.tz_offset_min;
    if q["tz_offset_min"].as_i64() != Some(tz) {
        bail!("its home time zone is {} minutes east of UTC, the cluster's is {tz}: set FEATHERSTAT_TZ_OFFSET_MIN={tz} on every node", q["tz_offset_min"]);
    }
    if c.raft().metrics().borrow_watched().membership_config.voter_ids().any(|v| v == id) {
        return Ok(json!({"state": "a member"}));
    }
    let Ok(busy) = c.joining.clone().try_lock_owned() else { return Ok(json!({"state": "copying the data"})) };
    let c = c.clone();
    tokio::spawn(async move {
        let _busy = busy;
        if let Err(e) = admit(&c, id, &addr).await {
            tracing::warn!("cluster: {addr} could not join yet: {e:#}");
        }
    });
    Ok(json!({"state": "copying the data"}))
}

/// Take a node in: copy the data, then give it a vote, in the place of a node that had the
/// same address. The number of votes stays odd: with two, losing either would stop both, so
/// the second node waits (with a full copy, kept up to date) until the third is there too.
async fn admit(c: &Arc<Cluster>, id: u64, addr: &str) -> Result<()> {
    let raft = c.raft();
    let members = || raft.metrics().borrow_watched().membership_config.clone();
    if !members().nodes().any(|(n, _)| *n == id) {
        tracing::info!("cluster: {addr} joins");
        // The log does not hold what this database held when the cluster was started. With its
        // beginning gone, a new node can only start from a copy of the database.
        let log = c.log.get().unwrap();
        if log.purged().is_none() {
            c.shorten(0).await?;
            let t0 = Instant::now();
            while log.purged().is_none() {
                if t0.elapsed() > Duration::from_secs(10) {
                    bail!("the beginning of the log could not be dropped");
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        raft.add_learner(id, BasicNode::new(addr), false).await?;
    }
    // an earlier attempt of a node at the same address, never a member, is in the way of nobody
    let caught_up = |m: &openraft::RaftMetrics<C>, id: u64| {
        let have = m.replication.as_ref().and_then(|r| r.get(&id)).and_then(|l| l.as_ref()).map(|l| l.index);
        have.is_some_and(|h| h + 200 >= m.last_log_index.unwrap_or(0))
    };
    raft.wait(Some(Duration::from_secs(3600))).metrics(|m| caught_up(m, id), "the new node to catch up").await?;
    let now = members();
    let old: BTreeSet<u64> = now.nodes().filter(|(n, x)| **n != id && x.addr == addr).map(|(n, _)| *n).collect();
    let mut voters: BTreeSet<u64> = now.voter_ids().filter(|v| !old.contains(v)).collect();
    let m = raft.metrics().borrow_watched().clone();
    voters.extend(now.nodes().map(|(n, _)| *n).filter(|n| !old.contains(n) && caught_up(&m, *n)));
    voters.insert(id);
    if voters.len() % 2 == 0 {
        return Ok(()); // it asks again
    }
    let n = voters.len();
    raft.change_membership(voters, false).await?;
    let left: BTreeSet<u64> = members().nodes().map(|(n, _)| *n).filter(|n| old.contains(n)).collect();
    if !left.is_empty() {
        raft.change_membership(openraft::ChangeMembers::RemoveNodes(left), false).await?;
        tracing::info!("cluster: {addr} takes the place of the node that was there before");
    }
    tracing::info!("cluster: complete with {n} of {} nodes", c.args.cluster_peers.len());
    Ok(())
}

/// Small jobs: note what is stored, keep the log short, share settings and the salt.
async fn upkeep(c: Arc<Cluster>) {
    let mut iv = tokio::time::interval(Duration::from_secs(1));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let keep = c.args.cluster_log_mb.max(16) << 20;
    let mut salted: BTreeMap<u64, i64> = BTreeMap::new();
    let mut n = 0u64;
    loop {
        iv.tick().await;
        if c.replaced.load(Ordering::SeqCst) {
            return;
        }
        n += 1;
        if let Err(e) = c.note_applied() {
            tracing::error!("cluster: {e}");
        }
        let log = c.log.get().unwrap();
        let gone = c.purge_to.load(Ordering::SeqCst);
        let erase = gone > 0 && log.oldest_on_disk().is_some_and(|o| o <= gone);
        if gone > 0 && !erase {
            c.purge_to.compare_exchange(gone, 0, Ordering::SeqCst, Ordering::SeqCst).ok();
        }
        if erase || (n % 10 == 0 && log.bytes() > keep) {
            if erase {
                log.rotate();
            }
            if let Err(e) = c.shorten(if erase { 0 } else { keep / 2 }).await {
                tracing::warn!("cluster: could not shorten the log: {e:#}");
            }
        }
        if !c.active() {
            salted.clear();
            continue;
        }
        if let Err(e) = c.sync_meta().await {
            tracing::warn!("cluster: settings not replicated yet: {e}");
        }
        let (salt, day) = c.app().salt(crate::app::now_ms());
        let peers: Vec<(u64, String)> = c.raft().metrics().borrow_watched().membership_config.nodes().filter(|(id, _)| **id != c.id).map(|(id, n)| (*id, n.addr.clone())).collect();
        for (id, addr) in peers {
            if salted.get(&id) != Some(&day) && net::call(&c, &addr, "/salt", &json!({"day": day, "salt": salt.to_vec()})).await.is_ok() {
                salted.insert(id, day);
            }
        }
    }
}

/// A leader that is asked to stop hands over first.
pub async fn hand_over(c: &Arc<Cluster>) {
    let led = c.active.swap(false, Ordering::SeqCst);
    if c.leaving.swap(true, Ordering::SeqCst) || !led {
        return;
    }
    let raft = c.raft();
    let m = raft.metrics().borrow_watched().clone();
    let best = m.replication.iter().flatten().filter(|(id, _)| **id != c.id && m.membership_config.voter_ids().any(|v| v == **id)).filter(|(id, _)| m.heartbeat.as_ref().and_then(|h| h.get(id)).and_then(|t| t.as_ref()).is_some_and(|t| t.elapsed().as_millis() < 1500)).max_by_key(|(_, l)| l.map(|x| x.index)).map(|(id, _)| *id);
    let Some(to) = best else { return };
    // what was accepted is with the majority before the leadership moves
    let upto = c.app().journal.enqueued();
    tokio::time::timeout(Duration::from_secs(3), c.app().journal.wait(upto)).await.ok();
    if raft.trigger().transfer_leader(to).await.is_ok() {
        let moved = raft.wait(Some(Duration::from_secs(4))).metrics(|m| m.current_leader.is_some_and(|l| l != c.id), "another leader").await;
        tracing::info!("cluster: handed over: {}", if moved.is_ok() { "yes" } else { "nobody took it in time" });
    }
}

/// Around every request: a node that does not lead answers nothing, and what a request
/// changed in the settings is with a majority before the answer goes out.
pub async fn gate(axum::extract::State(app): axum::extract::State<Arc<App>>, req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(c) = &app.cluster else { return next.run(req).await };
    let no = |code: &str, message: String| {
        let mut r = (axum::http::StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({"error": code, "message": message}))).into_response();
        r.headers_mut().insert("retry-after", axum::http::HeaderValue::from_static("2"));
        r.headers_mut().insert("connection", axum::http::HeaderValue::from_static("close"));
        r
    };
    if !c.active() {
        return no("no_leader", "Another server is taking over. Try again.".into());
    }
    let changes = req.extensions().get::<axum::extract::MatchedPath>().and_then(|m| crate::auth::rule_for(req.method().as_str(), m.as_str())).is_some_and(|r| r.mutates);
    let resp = next.run(req).await;
    if changes && resp.status().is_success() {
        if let Err(e) = c.sync_meta().await {
            return no("not_confirmed", format!("The change was made here, but the other servers have not confirmed it ({e}). Check it, and try again if it is not there."));
        }
    }
    resp
}
