//! Online backup and restore.
//!
//! A backup is taken by the writer thread between two flushes: it writes out
//! everything it holds (session state included), runs CHECKPOINT so the
//! database file alone is the whole database, and copies that file — as a
//! copy-on-write clone where the filesystem has them (APFS; reflink-capable
//! filesystems through the kernel's copy), which takes milliseconds whatever
//! the size. Ingest is not stopped: requests keep being journaled and
//! acknowledged, and are applied when the writer resumes. Queries keep
//! running. The copy goes to a temporary name, is fsynced, opened read-only
//! as a check, and only then renamed into place.

use crate::api::St;
use crate::app::{now_ms, App, Config};
use crate::schema::Ms;
use anyhow::{anyhow, bail, Context, Result};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use duckdb::Connection;
use parking_lot::Mutex;
use serde_json::{json, Value as J};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

const PREFIX: &str = "featherstat-";
const SUFFIX: &str = ".duckdb";

#[derive(Default, Clone)]
struct Status {
    at: Ms,
    file: String,
    bytes: u64,
    ms: f64,
    method: String,
    error: String,
    error_at: Ms,
}

pub struct Backups {
    pub dir: PathBuf,
    pub every: Option<Duration>,
    pub keep: usize,
    status: Mutex<Status>,
    pub waiting: Mutex<Vec<tokio::sync::oneshot::Sender<Result<J, String>>>>,
    /// wall-clock ms of the next scheduled backup (i64::MAX = none)
    next_at: AtomicI64,
}

/// `90s`, `30m`, `6h`, `1d`; a bare number is seconds.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let (num, unit) = match s.find(|c: char| !c.is_ascii_digit() && c != '.') {
        Some(i) => (&s[..i], s[i..].trim()),
        None => (s, "s"),
    };
    let n: f64 = num.parse().ok()?;
    let secs = match unit {
        "s" | "sec" => n,
        "m" | "min" => n * 60.0,
        "h" => n * 3600.0,
        "d" => n * 86_400.0,
        _ => return None,
    };
    (secs >= 1.0).then(|| Duration::from_secs_f64(secs))
}

fn utc_stamp(ms: Ms) -> String {
    unsafe {
        let t: libc::time_t = (ms / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&t, &mut tm);
        format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

/// The backups in `dir`, oldest first.
fn list(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    v.retain(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX)).unwrap_or(false));
    v.sort();
    v
}

fn mtime_ms(p: &Path) -> Ms {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as Ms).unwrap_or(0)
}

/// Copy `src` to `dst`, sharing blocks when the filesystem can.
fn copy_file(src: &Path, dst: &Path) -> Result<&'static str> {
    std::fs::remove_file(dst).ok();
    // FEATHERSTAT_BACKUP_CLONE=0 forces a byte-for-byte copy: for measuring what a
    // filesystem without clones costs.
    if std::env::var("FEATHERSTAT_BACKUP_CLONE").as_deref() == Ok("0") {
        use std::io::{Read, Write};
        let (mut from, mut to) = (std::fs::File::open(src)?, std::fs::File::create(dst)?);
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                return Ok("plain copy");
            }
            to.write_all(&buf[..n])?;
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let (s, d) = (std::ffi::CString::new(src.as_os_str().as_bytes())?, std::ffi::CString::new(dst.as_os_str().as_bytes())?);
        if unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), 0) } == 0 {
            return Ok("clone");
        }
    }
    // (on Linux this is copy_file_range, which reflinks on btrfs and XFS)
    std::fs::copy(src, dst).with_context(|| format!("copying to {}", dst.display()))?;
    Ok("copy")
}

fn sync_path(p: &Path) -> Result<()> {
    std::fs::File::open(p)?.sync_all()?;
    Ok(())
}

impl Backups {
    pub fn new(cfg: &Config) -> Result<Backups> {
        let dir = match &cfg.dur.backup_dir {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => Path::new(&cfg.db_path).parent().unwrap_or(Path::new("")).join("backups"),
        };
        let every = match cfg.dur.backup_every.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(parse_duration(s).ok_or_else(|| anyhow!("FEATHERSTAT_BACKUP_EVERY: cannot read '{s}' (use e.g. 30m, 6h, 1d)"))?),
            None => None,
        };
        let mut status = Status::default();
        if let Some(last) = list(&dir).last() {
            status.at = mtime_ms(last);
            status.file = last.display().to_string();
            status.bytes = std::fs::metadata(last).map(|m| m.len()).unwrap_or(0);
        }
        // the schedule carries over a restart; a server with no backup yet takes one soon
        let next = match every {
            Some(e) if status.at > 0 => (status.at + e.as_millis() as Ms).max(now_ms() + 10_000),
            Some(e) => now_ms() + (e.as_millis() as Ms).min(60_000),
            None => i64::MAX,
        };
        Ok(Backups { dir, every, keep: cfg.dur.backup_keep, status: Mutex::new(status), waiting: Mutex::new(Vec::new()), next_at: AtomicI64::new(next) })
    }

    /// Someone asked for a backup, or the schedule says so.
    pub fn due(&self) -> bool {
        now_ms() >= self.next_at.load(Ordering::Relaxed) || !self.waiting.lock().is_empty()
    }

    pub fn json(&self) -> J {
        let s = self.status.lock().clone();
        let next = self.next_at.load(Ordering::Relaxed);
        let none = |x: Ms| if x > 0 && x < i64::MAX { J::from(x) } else { J::Null };
        json!({
            "dir": self.dir.display().to_string(),
            "every_s": self.every.map(|e| e.as_secs()),
            "keep": self.keep,
            "last_at": none(s.at),
            "last_file": if s.file.is_empty() { J::Null } else { J::String(s.file) },
            "last_bytes": s.bytes,
            "last_ms": crate::db::num((s.ms * 10.0).round() / 10.0),
            "last_method": if s.method.is_empty() { J::Null } else { J::String(s.method) },
            "last_error": if s.error.is_empty() { J::Null } else { J::String(s.error) },
            "last_error_at": none(s.error_at),
            "next_at": none(next),
        })
    }
}

/// Checkpoint, and copy the file while nothing else writes to it. On the writer thread,
/// right after a flush that also wrote the session state.
pub fn settle(app: &App, conn: &Connection, copy: Option<&Path>) -> Result<&'static str> {
    let _gate = app.db.gate.write();
    let mut tries = 0;
    loop {
        match conn.execute_batch("CHECKPOINT;") {
            Ok(()) => break,
            Err(e) if tries >= 40 => bail!("checkpoint failed: {e}"),
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let method = match copy {
        Some(to) => copy_file(Path::new(&app.db.path), to)?,
        None => "",
    };
    // the file holds everything up to here: the journal before it is no longer needed
    app.journal.release(app.journal.settled());
    Ok(method)
}

fn take(app: &App, conn: &Connection) -> Result<J> {
    let b = &app.backup;
    let t0 = Instant::now();
    let now = now_ms();
    std::fs::create_dir_all(&b.dir).with_context(|| format!("creating {}", b.dir.display()))?;
    let stamp = utc_stamp(now);
    let dest = b.dir.join(format!("{PREFIX}{stamp}{SUFFIX}"));
    let tmp = b.dir.join(format!(".{PREFIX}{stamp}.tmp"));
    let method = settle(app, conn, Some(&tmp))?;
    let copied_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let check = (|| -> Result<()> {
        sync_path(&tmp)?;
        // the copy must open as a database before it may be called a backup
        // (opened on its own, read-only: the live database is closed to ATTACH, see db::harden)
        let res = Connection::open_with_flags(&tmp, duckdb::Config::default().access_mode(duckdb::AccessMode::ReadOnly)?).context("the copy does not open").and_then(|c| crate::db::scalar_i64(&c, "SELECT count(*) FROM meta_kv"));
        if res.context("the copy cannot be read")? == 0 {
            bail!("the copy has no metadata");
        }
        std::fs::rename(&tmp, &dest)?;
        sync_path(&b.dir).ok();
        Ok(())
    })();
    if let Err(e) = check {
        std::fs::remove_file(&tmp).ok();
        return Err(e);
    }
    let bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    let mut removed = 0;
    if b.keep > 0 {
        let all = list(&b.dir);
        for old in all.iter().take(all.len().saturating_sub(b.keep)) {
            if std::fs::remove_file(old).is_ok() {
                removed += 1;
            }
        }
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    {
        let mut s = b.status.lock();
        s.at = now;
        s.file = dest.display().to_string();
        s.bytes = bytes;
        s.ms = ms;
        s.method = method.to_string();
        s.error.clear();
    }
    tracing::info!("backup written: {} ({:.1} MB, {method}, {ms:.0} ms)", dest.display(), bytes as f64 / 1e6);
    Ok(json!({
        "ok": true,
        "file": dest.display().to_string(),
        "bytes": bytes,
        "method": method,
        "ms": crate::db::num((ms * 10.0).round() / 10.0),
        "copy_ms": crate::db::num((copied_ms * 10.0).round() / 10.0),
        "pruned": removed,
        "journal_lsn": app.journal.settled(),
    }))
}

/// Take a backup now. Runs on the writer thread, right after a flush that also wrote the session state.
pub fn run(app: &App, conn: &Connection) {
    let b = &app.backup;
    let waiting = std::mem::take(&mut *b.waiting.lock());
    let res = take(app, conn).map_err(|e| format!("{e:#}"));
    if let Err(e) = &res {
        tracing::error!("backup failed: {e}");
        let mut s = b.status.lock();
        s.error = e.clone();
        s.error_at = now_ms();
    }
    // a failed scheduled backup is tried again in a minute
    let next = match (b.every, &res) {
        (Some(e), Ok(_)) => now_ms() + e.as_millis() as Ms,
        (Some(e), Err(_)) => now_ms() + (e.as_millis() as Ms).min(60_000),
        (None, _) => i64::MAX,
    };
    b.next_at.store(next, Ordering::Relaxed);
    for w in waiting {
        let _ = w.send(res.clone());
    }
}

/// `POST /api/admin/backup`
pub async fn handler(St(app): St) -> Response {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.backup.waiting.lock().push(tx);
    match tokio::time::timeout(Duration::from_secs(300), rx).await {
        Ok(Ok(Ok(j))) => Json(j).into_response(),
        Ok(Ok(Err(e))) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"ok": false, "error": e}))).into_response(),
        _ => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"ok": false, "error": "the writer did not get to the backup in time"}))).into_response(),
    }
}

/// `featherstat restore --from <backup>`: put a backup where the database is.
/// What is there now is kept next to it under a `.before-restore-<time>` name.
pub fn restore(from: &str, db_path: &str, force: bool) -> Result<()> {
    let src = Path::new(from);
    if !src.is_file() {
        bail!("{from}: no such file");
    }
    let counts = {
        let conn = Connection::open_with_flags(src, duckdb::Config::default().access_mode(duckdb::AccessMode::ReadOnly)?).with_context(|| format!("{from} does not open as a database"))?;
        let events = crate::db::scalar_i64(&conn, "SELECT count(*) FROM events").context("not a Featherstat database")?;
        let newest = crate::db::scalar_i64(&conn, "SELECT coalesce(max(ts), 0) FROM events")?;
        (events, newest)
    };
    if crate::cluster::dir_for(db_path).exists() {
        bail!("this is a node of a cluster: the others would put the current data back. Stop all nodes, move {db_path}.raft away on every one, restore on the first node, and let the others join it again (docs/CLUSTER.md, \"Starting over from one node\")");
    }
    let dst = Path::new(db_path);
    let stamp = utc_stamp(now_ms());
    let journal = crate::journal::dir_for(db_path);
    let wal = PathBuf::from(format!("{db_path}.wal"));
    if dst.exists() {
        if !force {
            bail!("{db_path} exists. Stop the server and pass --force to replace it (the current file is kept as {db_path}.before-restore-{stamp})");
        }
        if let Err(e) = Connection::open(dst) {
            if e.to_string().to_lowercase().contains("lock") {
                bail!("{db_path} is in use: stop the server first ({e})");
            }
        }
    }
    if let Some(dir) = dst.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = PathBuf::from(format!("{db_path}.restore-tmp"));
    copy_file(src, &tmp)?;
    sync_path(&tmp)?;
    // set the old database, its WAL and its journal aside: none of them belong to the restored file
    for p in [dst.to_path_buf(), wal, journal] {
        if p.exists() {
            let aside = PathBuf::from(format!("{}.before-restore-{stamp}", p.display()));
            std::fs::rename(&p, &aside).with_context(|| format!("moving {} aside", p.display()))?;
            println!("kept {}", aside.display());
        }
    }
    std::fs::rename(&tmp, dst)?;
    if let Some(dir) = dst.parent().filter(|d| !d.as_os_str().is_empty()) {
        sync_path(dir).ok();
    }
    println!("restored {db_path} from {from}: {} events, newest at {} (unix ms). Start the server as usual.", counts.0, counts.1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("6h"), Some(Duration::from_secs(21_600)));
        assert_eq!(parse_duration("30m"), Some(Duration::from_secs(1800)));
        assert_eq!(parse_duration("1d"), Some(Duration::from_secs(86_400)));
        assert_eq!(parse_duration("90"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("1.5h"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("6x"), None);
        assert_eq!(parse_duration(""), None);
        assert_eq!(utc_stamp(0), "19700101T000000Z");
    }
}
