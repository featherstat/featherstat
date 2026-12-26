//! The ingest journal (write-ahead log).
//!
//! Every batch of rows `App::ingest` accepts is appended here, in the order
//! the sessionizer saw it, and fsynced before the request is acknowledged
//! (`FEATHERSTAT_ACK=durable`, the default). One fsync covers every request
//! that was waiting (group commit). The writer thread records the position it
//! has applied in the same DuckDB transaction as the rows themselves
//! (`meta_kv`: `journal_applied`, `journal_sess`), so after a crash the
//! records past that position are replayed exactly once.
//!
//! On disk: `<db>.journal/<first lsn>.fsj`, each a 16-byte header (magic +
//! the database's id) followed by records `[u32 len][u64 xxh3][payload]`,
//! payload = `lsn u64, dataset u8, rows u32, rows…`. A segment is only ever
//! appended to by the process that created it; a restart starts a new one, so
//! a torn tail is simply where reading that segment stops.

use crate::app::App;
use crate::db::Db;
use crate::ingest::{Row, Val, NDS};
use crate::schema::DATASETS;
use anyhow::Result;
use parking_lot::{Condvar, Mutex};
use serde_json::{json, Value as J};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MAGIC: &[u8; 8] = b"FSJRNL01";
const HEADER: usize = 16;
/// A segment this large is closed so that the applied part of the journal can be deleted.
const ROTATE_BYTES: u64 = 8 << 20;
/// Rows waiting for the writer beyond this are refused (503): the database is not keeping up.
pub const MAX_BACKLOG: usize = 2_000_000;
/// How long an ingest request waits for its fsync before answering 503.
const ACK_TIMEOUT: Duration = Duration::from_secs(5);

/// Durability, backup and proxy settings of `featherstat serve`.
#[derive(clap::Args, Clone, Debug)]
pub struct DurArgs {
    /// When ingest is acknowledged: `durable` = after the rows are fsynced to the journal,
    /// `fast` = at once (a crash can lose the last few milliseconds)
    #[arg(long, env = "FEATHERSTAT_ACK", default_value = "durable", value_parser = ["durable", "fast"])]
    pub ack: String,
    /// Directory for database backups (default: `backups/` next to the database)
    #[arg(long, env = "FEATHERSTAT_BACKUP_DIR")]
    pub backup_dir: Option<String>,
    /// Take a backup this often, e.g. `6h`, `30m`, `1d` (unset = only on request)
    #[arg(long, env = "FEATHERSTAT_BACKUP_EVERY")]
    pub backup_every: Option<String>,
    /// How many backups to keep in the backup directory (0 = all)
    #[arg(long, env = "FEATHERSTAT_BACKUP_KEEP", default_value_t = 7)]
    pub backup_keep: usize,
    /// Proxies whose forwarded-for headers are believed, as a comma-separated CIDR list
    /// (default: loopback and private ranges; `none` = trust nobody)
    #[arg(long, env = "FEATHERSTAT_TRUSTED_PROXIES")]
    pub trusted_proxies: Option<String>,
}

impl Default for DurArgs {
    fn default() -> Self {
        DurArgs { ack: "durable".into(), backup_dir: None, backup_every: None, backup_keep: 7, trusted_proxies: None }
    }
}

/// What `App::ingest` hands back: where the rows sit in the journal, or why they were refused.
pub struct Ticket {
    pub lsn: u64,
    pub err: Option<String>,
}

pub struct Rec {
    pub lsn: u64,
    pub ds: usize,
    pub rows: Vec<Row>,
    pub extra: Extra,
}

/// One record of a group commit that came from another node (src/cluster).
pub struct Wire {
    pub lsn: u64,
    pub what: Payload,
}

pub enum Payload {
    Rows { ds: usize, rows: Vec<Row>, extra: Extra },
    /// not rows: a change to the settings, an erasure (JSON)
    Control(String),
}

/// The dataset number that marks a control record.
const CONTROL: u8 = 250;

/// What travels with a record's rows and is committed in the same transaction as them:
/// idempotency keys (so a retried request is recognised after a crash too) and the
/// stream reader's position. Written after the rows; a build that does not know a
/// trailer ignores it.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Extra {
    /// (key, expires at, rows stored under it)
    pub keys: Vec<(u64, i64, u32)>,
    /// (meta_kv key, value)
    pub bridge: Option<(String, String)>,
}

impl Extra {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.bridge.is_none()
    }
}

const TRAILER_KEYS: u8 = 1;
const TRAILER_BRIDGE: u8 = 2;

#[derive(Clone, Copy, Default)]
struct Durable {
    lsn: u64,
    failed: bool,
}

struct Seg {
    path: PathBuf,
    last: u64,
    bytes: u64,
}

struct Active {
    file: File,
    seg: Seg,
}

struct Inner {
    /// encoded records not yet handed to the journal thread
    buf: Vec<u8>,
    buf_first: u64,
    next: u64,
    error: Option<String>,
    closed: Vec<Seg>,
    replay: Vec<Rec>,
}

pub struct Journal {
    dir: Option<PathBuf>,
    db_id: u64,
    inner: Mutex<Inner>,
    cv: Condvar,
    durable: tokio::sync::watch::Sender<Durable>,
    /// Records up to here are in the database, session state included, and checkpointed.
    keep_after: AtomicU64,
    applied: AtomicU64,
    sess: AtomicU64,
    disk_bytes: AtomicU64,
    /// Close the segment being written at the next opportunity (see `rotate`).
    rotate: std::sync::atomic::AtomicBool,
    /// Segments closed so far (so a caller of `rotate` can tell when it happened).
    rotations: AtomicU64,
    /// Rows accepted but not yet taken by the writer.
    pub backlog: AtomicUsize,
    pub fast: bool,
    /// The last record of another node taken up in this run (see `App::replay`).
    pub replayed: AtomicU64,
    #[cfg(test)]
    control: Mutex<String>,
    /// The position the database had applied when it was opened.
    pub applied0: u64,
}

/// All records of a group commit. Err = it is damaged, or from a newer version.
pub fn decode(bytes: &[u8]) -> Result<Vec<Wire>, String> {
    let mut out = Vec::new();
    let (mut seen, mut bad) = (0, None);
    scan(bytes, |lsn, rest| {
        seen += rest.len() + 8 + 12;
        let mut c = Cur(rest);
        if rest.first() == Some(&CONTROL) {
            match String::from_utf8(rest[1..].to_vec()) {
                Ok(s) => out.push(Wire { lsn, what: Payload::Control(s) }),
                Err(_) => bad = Some(lsn),
            }
            return;
        }
        match decode_rows(&mut c) {
            Some((ds, rows)) => out.push(Wire { lsn, what: Payload::Rows { ds, rows, extra: decode_extra(&mut c) } }),
            None => bad = Some(lsn),
        }
    });
    match bad {
        Some(lsn) => Err(format!("record {lsn} was written by a version with other fields: upgrade this node")),
        None if seen != bytes.len() => Err("a damaged group commit".into()),
        None => Ok(out),
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn encode(out: &mut Vec<u8>, lsn: u64, ds: usize, rows: &[Row], extra: &Extra) {
    let start = out.len();
    out.extend_from_slice(&[0u8; 12]);
    out.extend_from_slice(&lsn.to_le_bytes());
    out.push(ds as u8);
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    for r in rows {
        out.extend_from_slice(&r.ts.to_le_bytes());
        out.extend_from_slice(&(r.v.len() as u16).to_le_bytes());
        for v in &r.v {
            match v {
                Val::S(s) => {
                    out.push(0);
                    put_str(out, s);
                }
                Val::N(None) => out.push(1),
                Val::N(Some(f)) => {
                    out.push(2);
                    out.extend_from_slice(&f.to_le_bytes());
                }
                Val::I(i) => {
                    out.push(3);
                    out.extend_from_slice(&i.to_le_bytes());
                }
                Val::J(None) => out.push(4),
                Val::J(Some(s)) => {
                    out.push(5);
                    put_str(out, s);
                }
            }
        }
    }
    if !extra.keys.is_empty() {
        out.push(TRAILER_KEYS);
        out.extend_from_slice(&(extra.keys.len() as u32).to_le_bytes());
        for (k, exp, n) in &extra.keys {
            out.extend_from_slice(&k.to_le_bytes());
            out.extend_from_slice(&exp.to_le_bytes());
            out.extend_from_slice(&n.to_le_bytes());
        }
    }
    if let Some((k, v)) = &extra.bridge {
        out.push(TRAILER_BRIDGE);
        put_str(out, k);
        put_str(out, v);
    }
    let len = (out.len() - start - 12) as u32;
    let hash = xxhash_rust::xxh3::xxh3_64(&out[start + 12..]);
    out[start..start + 4].copy_from_slice(&len.to_le_bytes());
    out[start + 4..start + 12].copy_from_slice(&hash.to_le_bytes());
}

struct Cur<'a>(&'a [u8]);

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
}

/// The rows of one record's payload (after its lsn). None = not rows this build understands.
fn decode_rows(c: &mut Cur) -> Option<(usize, Vec<Row>)> {
    let ds = c.u8()? as usize;
    if ds >= NDS {
        return None;
    }
    let n = c.u32()? as usize;
    let mut rows = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let ts = c.u64()? as i64;
        let nv = c.u16()? as usize;
        // (a record written before a field was added at the end of its dataset is shorter:
        // `App::accept` pads it)
        if nv > DATASETS[ds].fields.len() {
            return None;
        }
        let mut v = Vec::with_capacity(nv);
        for _ in 0..nv {
            v.push(match c.u8()? {
                0 => Val::S(c.str()?),
                1 => Val::N(None),
                2 => Val::N(Some(f64::from_le_bytes(c.take(8)?.try_into().unwrap()))),
                3 => Val::I(c.u64()? as i64),
                4 => Val::J(None),
                5 => Val::J(Some(c.str()?)),
                _ => return None,
            });
        }
        rows.push(Row { ts, v });
    }
    Some((ds, rows))
}

/// What follows the rows of a record. Stops at anything it does not know.
fn decode_extra(c: &mut Cur) -> Extra {
    let mut x = Extra::default();
    while let Some(tag) = c.u8() {
        match tag {
            TRAILER_KEYS => {
                let Some(n) = c.u32() else { break };
                for _ in 0..n {
                    let (Some(k), Some(exp), Some(cnt)) = (c.u64(), c.u64(), c.u32()) else { return x };
                    x.keys.push((k, exp as i64, cnt));
                }
            }
            TRAILER_BRIDGE => {
                let (Some(k), Some(v)) = (c.str(), c.str()) else { break };
                x.bridge = Some((k, v));
            }
            _ => break,
        }
    }
    x
}

/// Walk the intact records of a segment body: `f(lsn, payload after the lsn)`.
fn scan(body: &[u8], mut f: impl FnMut(u64, &[u8])) {
    let mut c = Cur(body);
    loop {
        let Some(len) = c.u32() else { return };
        let Some(hash) = c.u64() else { return };
        let Some(payload) = c.take(len as usize) else { return };
        if len < 13 || xxhash_rust::xxh3::xxh3_64(payload) != hash {
            return;
        }
        f(u64::from_le_bytes(payload[..8].try_into().unwrap()), &payload[8..]);
    }
}

fn sync_dir(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        d.sync_all().ok();
    }
}

pub fn dir_for(db_path: &str) -> PathBuf {
    PathBuf::from(format!("{db_path}.journal"))
}

impl Journal {
    /// Read what a previous run left behind. Nothing is written until `run` starts.
    pub fn open(db_path: &str, db: &Db, fast: bool) -> Result<Journal> {
        let num = |k: &str| db.kv_get(k).and_then(|s| s.parse::<u64>().ok());
        for k in ["journal_applied", "journal_sess"] {
            if num(k).is_none() {
                db.kv_set(k, "0")?;
            }
        }
        let (applied0, sess0) = (num("journal_applied").unwrap_or(0), num("journal_sess").unwrap_or(0));
        let db_id = match num("journal_db") {
            Some(id) => id,
            None => {
                let id = rand::random::<u64>() | 1;
                db.kv_set("journal_db", &id.to_string())?;
                id
            }
        };
        let dir = if db_path == ":memory:" { None } else { Some(dir_for(db_path)) };
        let keep = applied0.min(sess0);
        let mut inner = Inner { buf: Vec::new(), buf_first: 0, next: applied0 + 1, error: None, closed: Vec::new(), replay: Vec::new() };
        let mut disk = 0;
        if let Some(dir) = &dir {
            std::fs::create_dir_all(dir)?;
            let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map(|x| x == "fsj").unwrap_or(false)).collect();
            files.sort();
            let mut seen = 0u64;
            let mut skipped = 0usize;
            for path in files {
                let data = std::fs::read(&path)?;
                if data.len() < HEADER || &data[..8] != MAGIC {
                    std::fs::remove_file(&path).ok();
                    continue;
                }
                if u64::from_le_bytes(data[8..16].try_into().unwrap()) != db_id {
                    let aside = path.with_extension("orphan");
                    tracing::warn!("journal segment {} belongs to another database: set aside as {}", path.display(), aside.display());
                    std::fs::rename(&path, &aside).ok();
                    continue;
                }
                let mut last = 0;
                scan(&data[HEADER..], |lsn, rest| {
                    last = last.max(lsn);
                    if lsn <= seen {
                        return;
                    }
                    seen = lsn;
                    if lsn > keep {
                        let mut cur = Cur(rest);
                        match decode_rows(&mut cur) {
                            Some((ds, rows)) => inner.replay.push(Rec { lsn, ds, rows, extra: decode_extra(&mut cur) }),
                            None => skipped += 1,
                        }
                    }
                });
                if last == 0 {
                    std::fs::remove_file(&path).ok();
                    continue;
                }
                disk += data.len() as u64;
                inner.closed.push(Seg { path, last, bytes: data.len() as u64 });
            }
            if skipped > 0 {
                tracing::warn!("{skipped} journal records were written by a build with a different row layout and cannot be replayed");
            }
            if let Some(first) = inner.replay.iter().find(|r| r.lsn > applied0) {
                if first.lsn > applied0 + 1 {
                    tracing::warn!("the journal resumes at record {} but the database has applied up to {}: the records between are missing (a restored backup?)", first.lsn, applied0);
                }
            }
            inner.next = seen.max(applied0) + 1;
        }
        let inner_next = inner.next;
        Ok(Journal {
            dir,
            db_id,
            inner: Mutex::new(inner),
            cv: Condvar::new(),
            // what was read back from disk is on disk
            durable: tokio::sync::watch::channel(Durable { lsn: inner_next - 1, failed: false }).0,
            keep_after: AtomicU64::new(0),
            applied: AtomicU64::new(applied0),
            sess: AtomicU64::new(sess0),
            disk_bytes: AtomicU64::new(disk),
            rotate: std::sync::atomic::AtomicBool::new(false),
            rotations: AtomicU64::new(0),
            backlog: AtomicUsize::new(0),
            fast,
            replayed: AtomicU64::new(keep),
            #[cfg(test)]
            control: Default::default(),
            applied0,
        })
    }

    /// The records a previous run journaled after the position `min(applied0, sess0)`.
    pub fn take_replay(&self) -> Vec<Rec> {
        std::mem::take(&mut self.inner.lock().replay)
    }

    /// Why new rows cannot be taken right now, if they cannot.
    pub fn refusing(&self) -> Option<String> {
        if self.backlog.load(Ordering::Relaxed) > MAX_BACKLOG {
            return Some("the writer is behind: too many rows are waiting".into());
        }
        self.inner.lock().error.as_ref().map(|e| format!("journal: {e}"))
    }

    /// Queue rows for the next group commit. Call with the buffers lock held, so
    /// journal order is buffer order.
    pub fn append(&self, ds: usize, rows: &[Row], extra: &Extra) -> u64 {
        let mut g = self.inner.lock();
        let lsn = g.next;
        g.next += 1;
        if self.dir.is_some() {
            if g.buf.is_empty() {
                g.buf_first = lsn;
            }
            encode(&mut g.buf, lsn, ds, rows, extra);
            drop(g);
            self.cv.notify_one();
        }
        lsn
    }

    /// Queue a record that is not rows (JSON text), in cluster mode.
    pub fn append_control(&self, text: &str) -> u64 {
        #[cfg(test)]
        {
            *self.control.lock() = text.to_string();
        }
        let mut g = self.inner.lock();
        let lsn = g.next;
        g.next += 1;
        if self.dir.is_some() {
            if g.buf.is_empty() {
                g.buf_first = lsn;
            }
            let mut body = Vec::with_capacity(text.len() + 9);
            body.extend_from_slice(&lsn.to_le_bytes());
            body.push(CONTROL);
            body.extend_from_slice(text.as_bytes());
            g.buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
            g.buf.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
            g.buf.extend_from_slice(&body);
            drop(g);
            self.cv.notify_one();
        }
        lsn
    }
    #[cfg(test)]
    pub fn last_control(&self) -> String {
        self.control.lock().clone()
    }

    /// A record of another node was taken up: positions go on after it.
    pub fn replicated(&self, lsn: u64) {
        let mut g = self.inner.lock();
        g.next = g.next.max(lsn + 1);
    }

    /// A majority of the nodes has everything up to `lsn`.
    pub fn set_durable(&self, lsn: u64) {
        self.durable.send_modify(|d| *d = Durable { lsn: d.lsn.max(lsn), failed: false });
    }

    /// The position up to which the checkpointed file holds everything.
    pub fn kept(&self) -> u64 {
        self.keep_after.load(Ordering::SeqCst)
    }

    /// The last position handed out.
    pub fn enqueued(&self) -> u64 {
        self.inner.lock().next - 1
    }

    /// Wait until record `lsn` is on disk.
    pub async fn wait(&self, lsn: u64) -> Result<(), String> {
        if self.dir.is_none() || lsn == 0 {
            return Ok(());
        }
        let mut rx = self.durable.subscribe();
        let res = tokio::time::timeout(ACK_TIMEOUT, rx.wait_for(|d| d.lsn >= lsn || d.failed)).await;
        match res {
            Ok(Ok(d)) if d.lsn >= lsn => Ok(()),
            _ => Err(self.inner.lock().error.clone().map(|e| format!("journal: {e}")).unwrap_or_else(|| "journal: write timed out".into())),
        }
    }

    /// The same, for the writer thread. False = not durable within `max` (or the journal is failing).
    pub fn wait_blocking(&self, lsn: u64, max: Duration) -> bool {
        if self.dir.is_none() || lsn == 0 {
            return true;
        }
        let t0 = std::time::Instant::now();
        loop {
            let d = *self.durable.borrow();
            if d.lsn >= lsn {
                return true;
            }
            if d.failed || t0.elapsed() > max {
                return false;
            }
            std::thread::sleep(Duration::from_micros(300));
        }
    }

    /// The writer committed everything up to `applied`; session state up to `sess`.
    pub fn committed(&self, applied: u64, sess: Option<u64>) {
        self.applied.store(applied, Ordering::SeqCst);
        if let Some(s) = sess {
            self.sess.store(s, Ordering::SeqCst);
        }
    }

    /// The position up to which the database holds everything, sessions included.
    pub fn settled(&self) -> u64 {
        self.sess.load(Ordering::SeqCst).min(self.applied.load(Ordering::SeqCst))
    }

    /// The database was checkpointed while it held everything up to `lsn`: older segments may go.
    pub fn release(&self, lsn: u64) {
        self.keep_after.fetch_max(lsn, Ordering::SeqCst);
        self.cv.notify_one();
    }

    /// Close the segment being written, so that once the database has caught up and is
    /// checkpointed nothing written before now is left in the journal (an erasure must
    /// not leave the erased rows there until the segment happens to fill up). Returns
    /// when the journal thread has done it, or after `max`.
    pub fn rotate(&self, max: Duration) -> bool {
        if self.dir.is_none() {
            return true;
        }
        let before = self.rotations.load(Ordering::SeqCst);
        self.rotate.store(true, Ordering::SeqCst);
        self.cv.notify_one();
        let t0 = std::time::Instant::now();
        while self.rotate.load(Ordering::SeqCst) && self.rotations.load(Ordering::SeqCst) == before {
            if t0.elapsed() > max {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
            self.cv.notify_one();
        }
        true
    }

    /// How many segment files are on disk (for tests and the erase report).
    pub fn segments(&self) -> usize {
        self.dir.as_ref().and_then(|d| std::fs::read_dir(d).ok()).map(|d| d.filter_map(|e| e.ok()).filter(|e| e.path().extension().map(|x| x == "fsj").unwrap_or(false)).count()).unwrap_or(0)
    }

    pub fn disk_bytes(&self) -> u64 {
        self.disk_bytes.load(Ordering::Relaxed)
    }

    pub fn json(&self) -> J {
        let (next, error) = {
            let g = self.inner.lock();
            (g.next, g.error.clone())
        };
        json!({
            "enabled": self.dir.is_some(),
            "ack": if self.fast { "fast" } else { "durable" },
            "lsn": next - 1,
            "durable_lsn": self.durable.borrow().lsn,
            "applied_lsn": self.applied.load(Ordering::SeqCst),
            "bytes": self.disk_bytes(),
            "backlog_rows": self.backlog.load(Ordering::Relaxed),
            "error": error,
        })
    }

    fn write(&self, dir: &Path, active: &mut Option<Active>, bytes: &[u8], first: u64, upto: u64) -> std::io::Result<()> {
        if active.is_none() {
            let path = dir.join(format!("{first:020}.fsj"));
            let mut file = OpenOptions::new().create(true).write(true).truncate(true).open(&path)?;
            let mut header = [0u8; HEADER];
            header[..8].copy_from_slice(MAGIC);
            header[8..].copy_from_slice(&self.db_id.to_le_bytes());
            file.write_all(&header)?;
            sync_dir(dir);
            *active = Some(Active { file, seg: Seg { path, last: 0, bytes: HEADER as u64 } });
        }
        let a = active.as_mut().unwrap();
        a.file.write_all(bytes)?;
        a.file.sync_data()?;
        a.seg.last = upto;
        a.seg.bytes += bytes.len() as u64;
        Ok(())
    }

    /// Close the active segment when it is large or wholly applied, and delete applied ones.
    fn gc(&self, active: &mut Option<Active>) {
        let keep = self.keep_after.load(Ordering::SeqCst);
        let mut gone = Vec::new();
        let mut g = self.inner.lock();
        let asked = self.rotate.swap(false, Ordering::SeqCst);
        if matches!(active, Some(a) if a.seg.last > 0 && (asked || a.seg.bytes > ROTATE_BYTES || a.seg.last <= keep)) {
            g.closed.push(active.take().unwrap().seg);
        }
        if asked {
            self.rotations.fetch_add(1, Ordering::SeqCst);
        }
        let mut i = 0;
        while i < g.closed.len() {
            if g.closed[i].last <= keep {
                gone.push(g.closed.remove(i).path);
            } else {
                i += 1;
            }
        }
        let bytes = g.closed.iter().map(|s| s.bytes).sum::<u64>() + active.as_ref().map(|a| a.seg.bytes).unwrap_or(0);
        drop(g);
        self.disk_bytes.store(bytes, Ordering::Relaxed);
        for p in gone {
            std::fs::remove_file(p).ok();
        }
    }
}

/// The journal thread: write and fsync whatever has queued up, tell the waiters, repeat.
pub fn run(app: Arc<App>) {
    let j = &app.journal;
    let Some(dir) = j.dir.clone() else { return };
    let mut active: Option<Active> = None;
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let (first, upto) = {
            let mut g = j.inner.lock();
            if g.buf.is_empty() {
                j.cv.wait_for(&mut g, Duration::from_secs(1));
            }
            bytes.clear();
            std::mem::swap(&mut g.buf, &mut bytes);
            (g.buf_first, g.next - 1)
        };
        if !bytes.is_empty() {
            // in a cluster the group commit is one entry of the replicated log instead of a
            // piece of this file, and "written" means that a majority of the nodes has it
            let written = match &app.cluster {
                Some(c) => c.propose(first, upto, bytes.clone()).map_err(std::io::Error::other),
                None => j.write(&dir, &mut active, &bytes, first, upto),
            };
            match written {
                Ok(()) => {
                    if j.inner.lock().error.take().is_some() {
                        tracing::info!("journal is writable again");
                    }
                    j.set_durable(upto);
                }
                Err(e) => {
                    tracing::error!("journal write failed: {e} (ingest answers 503 until it works again)");
                    // the segment may end in half a record: never append to it again
                    if let Some(a) = active.take() {
                        if a.seg.last > 0 {
                            j.inner.lock().closed.push(a.seg);
                        } else {
                            std::fs::remove_file(&a.seg.path).ok();
                        }
                    }
                    {
                        // keep the records (their rows are already with the writer) and try again
                        let mut g = j.inner.lock();
                        g.error = Some(e.to_string());
                        bytes.extend_from_slice(&g.buf);
                        std::mem::swap(&mut g.buf, &mut bytes);
                        g.buf_first = first;
                    }
                    j.durable.send_modify(|d| d.failed = true);
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
        j.gc(&mut active);
        // the server is going down: the writer
        // has flushed and nothing more will be queued
        // (a node that no longer leads can bring nothing more to the majority: what it has not
        // brought there was never acknowledged)
        if app.stopped.load(std::sync::atomic::Ordering::SeqCst) && (app.cluster.is_some() || j.inner.lock().buf.is_empty()) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_round_trip_and_stop_at_a_torn_tail() {
        let n = DATASETS[crate::ingest::REQUESTS].fields.len();
        let row = |ts: i64| Row { ts, v: (0..n).map(|i| match i % 4 { 0 => Val::S(format!("s{i}é")), 1 => Val::N(Some(1.5)), 2 => Val::N(None), _ => Val::I(-7) }).collect() };
        let mut buf = Vec::new();
        let extra = Extra { keys: vec![(7, 99, 2), (u64::MAX, -1, 0)], bridge: Some(("bridge:x".into(), "{\"seq\":5}".into())) };
        encode(&mut buf, 41, crate::ingest::REQUESTS, &[row(1), row(2)], &extra);
        encode(&mut buf, 42, crate::ingest::REQUESTS, &[row(3)], &Extra::default());
        let whole = buf.len();
        encode(&mut buf, 43, crate::ingest::REQUESTS, &[row(4)], &Extra::default());
        buf.truncate(whole + 20);
        let mut got = Vec::new();
        let mut extras = Vec::new();
        scan(&buf, |lsn, rest| {
            let mut c = Cur(rest);
            got.push((lsn, decode_rows(&mut c).unwrap()));
            extras.push(decode_extra(&mut c));
        });
        // idempotency keys and the reader's position ride along with their rows
        assert_eq!(extras, vec![extra, Extra::default()]);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].0, got[0].1.0, got[0].1.1.len()), (41, crate::ingest::REQUESTS, 2));
        assert_eq!(got[1].1.1[0].ts, 3);
        assert!(matches!(&got[1].1.1[0].v[0], Val::S(s) if s == "s0é"));
        // a flipped bit ends the scan there
        buf[30] ^= 1;
        let mut count = 0;
        scan(&buf, |_, _| count += 1);
        assert_eq!(count, 0);
    }
}
