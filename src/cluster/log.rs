//! The replicated log on disk (`<db>.raft/`), as OpenRaft wants it.
//!
//! `<first index>.seg` files of records `[u32 len][u64 xxh3][postcard(entry)]`, appended and
//! fsynced by a thread of their own; `vote` and `purged` are small files replaced atomically.
//! A torn record can only be at the end of the last segment (it was never acknowledged): it is
//! cut off when the log is opened. Damage anywhere else is an error, not something to skip.

use super::{LogId, StoredMembership, Vote, C};
use openraft::storage::{IOFlushed, LogState, RaftLogReader, RaftLogStorage};
use parking_lot::Mutex;
use serde::{de::DeserializeOwned, Serialize};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io;
use std::ops::{Bound, RangeBounds};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

type Entry = <C as openraft::RaftTypeConfig>::Entry;

const HEAD: usize = 12;
const ROTATE_BYTES: u64 = 16 << 20;

fn bad(what: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Replace a small file so that a crash leaves either the old or the new content.
pub fn put_file<T: Serialize>(dir: &Path, name: &str, v: &T) -> io::Result<()> {
    use std::io::Write;
    let tmp = dir.join(format!("{name}.tmp"));
    let mut f = File::create(&tmp)?;
    f.write_all(&serde_json::to_vec(v)?)?;
    f.sync_all()?;
    std::fs::rename(&tmp, dir.join(name))?;
    sync_dir(dir)
}

pub fn get_file<T: DeserializeOwned>(dir: &Path, name: &str) -> io::Result<Option<T>> {
    match std::fs::read(dir.join(name)) {
        Ok(b) => serde_json::from_slice(&b).map(Some).map_err(|e| bad(format!("{}/{name}: {e}", dir.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// How far this node's database is known to hold the log for good (`applied`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Default, Debug)]
pub struct Applied {
    pub log_id: Option<LogId>,
    pub membership: StoredMembership,
}

struct Seg {
    first: u64,
    path: PathBuf,
    file: Arc<File>,
    len: u64,
}

struct Rec {
    id: LogId,
    file: Arc<File>,
    off: u64,
    len: u32,
}

struct Inner {
    segs: VecDeque<Seg>,
    recs: VecDeque<Rec>,
    purged: Option<LogId>,
    vote: Option<Vote>,
}

enum Io {
    Sync(Arc<File>, IOFlushed<C>),
    Barrier(std::sync::mpsc::Sender<()>),
}

#[derive(Clone)]
pub struct LogStore {
    dir: Arc<PathBuf>,
    inner: Arc<Mutex<Inner>>,
    io: std::sync::mpsc::Sender<Io>,
    rotate: Arc<AtomicBool>,
}

fn seg_path(dir: &Path, first: u64) -> PathBuf {
    dir.join(format!("{first:020}.seg"))
}

impl LogStore {
    pub fn open(dir: &Path) -> io::Result<LogStore> {
        std::fs::create_dir_all(dir)?;
        let purged: Option<LogId> = get_file(dir, "purged")?;
        let mut inner = Inner { segs: VecDeque::new(), recs: VecDeque::new(), purged, vote: get_file(dir, "vote")? };
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "seg")).collect();
        paths.sort();
        let count = paths.len();
        let mut next: Option<u64> = None;
        for (n, path) in paths.into_iter().enumerate() {
            let first: u64 = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse().ok()).ok_or_else(|| bad(format!("{}: not a log segment", path.display())))?;
            let data = std::fs::read(&path)?;
            let file = Arc::new(OpenOptions::new().read(true).write(true).open(&path)?);
            let mut off = 0usize;
            while data.len() - off >= HEAD {
                let len = u32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as usize;
                let hash = u64::from_le_bytes(data[off + 4..off + 12].try_into().unwrap());
                let Some(body) = data.get(off + HEAD..off + HEAD + len) else { break };
                if len == 0 || xxhash_rust::xxh3::xxh3_64(body) != hash {
                    break;
                }
                let e: Entry = postcard::from_bytes(body).map_err(|e| bad(format!("{}: {e}", path.display())))?;
                if next.is_some_and(|x| x != e.log_id.index) {
                    return Err(bad(format!("{}: the log jumps to {}", path.display(), e.log_id.index)));
                }
                next = Some(e.log_id.index + 1);
                if inner.purged.is_none_or(|p| e.log_id.index > p.index) {
                    inner.recs.push_back(Rec { id: e.log_id, file: file.clone(), off: off as u64, len: len as u32 });
                }
                off += HEAD + len;
            }
            if off < data.len() {
                if n + 1 < count {
                    return Err(bad(format!("{}: damaged at byte {off}", path.display())));
                }
                tracing::warn!("cluster log: an unfinished write of {} bytes was cut off (it was never acknowledged)", data.len() - off);
                file.set_len(off as u64)?;
                file.sync_all()?;
            }
            inner.segs.push_back(Seg { first, path, file, len: off as u64 });
        }
        if let (Some(r), want) = (inner.recs.front(), inner.purged.map(|p| p.index + 1).unwrap_or(0)) {
            if r.id.index != want {
                return Err(bad(format!("the cluster log starts at {} and should start at {want}", r.id.index)));
            }
        }
        // (everything on disk is covered by a snapshot that was put in place)
        if inner.recs.is_empty() {
            for s in inner.segs.drain(..) {
                std::fs::remove_file(&s.path)?;
            }
        }
        let (io, rx) = std::sync::mpsc::channel::<Io>();
        std::thread::Builder::new().name("raft-log".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut todo = vec![first];
                todo.extend(rx.try_iter());
                // one fsync covers every append that was waiting for the same file
                let mut at = 0;
                while at < todo.len() {
                    let Io::Sync(file, _) = &todo[at] else {
                        if let Io::Barrier(tx) = &todo[at] {
                            tx.send(()).ok();
                        }
                        at += 1;
                        continue;
                    };
                    let file = file.clone();
                    let end = todo[at..].iter().position(|x| !matches!(x, Io::Sync(f, _) if Arc::ptr_eq(f, &file))).map(|n| at + n).unwrap_or(todo.len());
                    let res = file.sync_data();
                    if let Err(e) = &res {
                        tracing::error!("cluster log: {e}");
                    }
                    for x in todo.splice(at..end, std::iter::empty()) {
                        if let Io::Sync(_, cb) = x {
                            cb.io_completed(res.as_ref().map(|_| ()).map_err(|e| io::Error::new(e.kind(), e.to_string())));
                        }
                    }
                }
            }
        })?;
        Ok(LogStore { dir: Arc::new(dir.to_path_buf()), inner: Arc::new(Mutex::new(inner)), io, rotate: Default::default() })
    }

    /// Wait until every append before this call is on disk.
    fn drain(&self) {
        let (tx, rx) = std::sync::mpsc::channel();
        if self.io.send(Io::Barrier(tx)).is_ok() {
            rx.recv().ok();
        }
    }

    pub fn bytes(&self) -> u64 {
        self.inner.lock().segs.iter().map(|s| s.len).sum()
    }

    pub fn purged(&self) -> Option<u64> {
        self.inner.lock().purged.map(|p| p.index)
    }

    /// The oldest entry still in a file, purged or not.
    pub fn oldest_on_disk(&self) -> Option<u64> {
        self.inner.lock().segs.front().map(|s| s.first)
    }

    /// Start a new file with the next entry, so that the current one can go when it is purged.
    pub fn rotate(&self) {
        self.rotate.store(true, Ordering::SeqCst);
    }

    /// The index up to which the log can go so that about `keep` bytes stay.
    pub fn cut_for(&self, keep: u64) -> Option<u64> {
        let g = self.inner.lock();
        let mut sum = 0u64;
        for r in g.recs.iter().rev() {
            sum += r.len as u64 + HEAD as u64;
            if sum > keep {
                return Some(r.id.index);
            }
        }
        None
    }
}

impl RaftLogReader<C> for LogStore {
    async fn try_get_log_entries<RB: RangeBounds<u64> + Clone + std::fmt::Debug + openraft::OptionalSend>(&mut self, range: RB) -> Result<Vec<Entry>, io::Error> {
        let lo = match range.start_bound() {
            Bound::Included(x) => *x,
            Bound::Excluded(x) => *x + 1,
            Bound::Unbounded => 0,
        };
        let hi = match range.end_bound() {
            Bound::Included(x) => *x + 1,
            Bound::Excluded(x) => *x,
            Bound::Unbounded => u64::MAX,
        };
        let at: Vec<(Arc<File>, u64, u32)> = {
            let g = self.inner.lock();
            let Some(first) = g.recs.front().map(|r| r.id.index) else { return Ok(Vec::new()) };
            let from = lo.saturating_sub(first) as usize;
            g.recs.iter().skip(from).take_while(|r| r.id.index < hi).map(|r| (r.file.clone(), r.off, r.len)).collect()
        };
        let mut out = Vec::with_capacity(at.len());
        for (file, off, len) in at {
            let mut buf = vec![0u8; len as usize];
            file.read_exact_at(&mut buf, off + HEAD as u64)?;
            out.push(postcard::from_bytes(&buf).map_err(bad)?);
        }
        Ok(out)
    }

    async fn read_vote(&mut self) -> Result<Option<Vote>, io::Error> {
        Ok(self.inner.lock().vote)
    }
}

impl RaftLogStorage<C> for LogStore {
    type LogReader = LogStore;

    async fn get_log_state(&mut self) -> Result<LogState<C>, io::Error> {
        let g = self.inner.lock();
        Ok(LogState { last_purged_log_id: g.purged, last_log_id: g.recs.back().map(|r| r.id).or(g.purged) })
    }

    async fn get_log_reader(&mut self) -> LogStore {
        self.clone()
    }

    async fn save_vote(&mut self, vote: &Vote) -> Result<(), io::Error> {
        self.drain();
        put_file(&self.dir, "vote", vote)?;
        self.inner.lock().vote = Some(*vote);
        Ok(())
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<C>) -> Result<(), io::Error>
    where
        I: IntoIterator<Item = Entry> + openraft::OptionalSend,
        I::IntoIter: openraft::OptionalSend,
    {
        let mut buf: Vec<u8> = Vec::new();
        let mut ids: Vec<(LogId, usize, u32)> = Vec::new();
        for e in entries {
            let body = postcard::to_allocvec(&e).map_err(bad)?;
            ids.push((e.log_id, buf.len(), body.len() as u32));
            buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
            buf.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
            buf.extend_from_slice(&body);
        }
        let Some(first) = ids.first().map(|x| x.0.index) else {
            callback.io_completed(Ok(()));
            return Ok(());
        };
        let full = self.rotate.swap(false, Ordering::SeqCst) || self.inner.lock().segs.back().is_none_or(|s| s.len >= ROTATE_BYTES);
        if full {
            // the previous segment is complete on disk before a later one exists
            self.drain();
            let path = seg_path(&self.dir, first);
            let file = Arc::new(OpenOptions::new().create(true).truncate(true).read(true).write(true).open(&path)?);
            sync_dir(&self.dir)?;
            self.inner.lock().segs.push_back(Seg { first, path, file, len: 0 });
        }
        let file = {
            let mut g = self.inner.lock();
            let seg = g.segs.back_mut().unwrap();
            let base = seg.len;
            seg.file.write_all_at(&buf, base)?;
            seg.len += buf.len() as u64;
            let file = seg.file.clone();
            for (id, off, len) in ids {
                g.recs.push_back(Rec { id, file: file.clone(), off: base + off as u64, len });
            }
            file
        };
        self.io.send(Io::Sync(file, callback)).map_err(|_| io::Error::other("the log thread has stopped"))
    }

    async fn truncate_after(&mut self, last: Option<LogId>) -> Result<(), io::Error> {
        self.drain();
        let mut g = self.inner.lock();
        let keep = last.map(|l| l.index + 1).unwrap_or(0);
        let mut cut: Option<(Arc<File>, u64)> = None;
        while g.recs.back().is_some_and(|r| r.id.index >= keep) {
            let r = g.recs.pop_back().unwrap();
            cut = Some((r.file, r.off));
        }
        let Some((file, off)) = cut else { return Ok(()) };
        while g.segs.back().is_some_and(|s| s.first >= keep) {
            let s = g.segs.pop_back().unwrap();
            std::fs::remove_file(&s.path)?;
        }
        if let Some(s) = g.segs.back_mut().filter(|s| Arc::ptr_eq(&s.file, &file)) {
            s.file.set_len(off)?;
            s.file.sync_all()?;
            s.len = off;
        }
        sync_dir(&self.dir)
    }

    async fn purge(&mut self, id: LogId) -> Result<(), io::Error> {
        let mut g = self.inner.lock();
        if g.purged.is_some_and(|p| p.index >= id.index) {
            return Ok(());
        }
        put_file(&self.dir, "purged", &Some(id))?;
        g.purged = Some(id);
        while g.recs.front().is_some_and(|r| r.id.index <= id.index) {
            g.recs.pop_front();
        }
        // a segment goes when the one after it starts at or before the first entry still needed
        while g.segs.len() > 1 && g.segs[1].first <= id.index + 1 {
            let s = g.segs.pop_front().unwrap();
            std::fs::remove_file(&s.path)?;
        }
        if g.recs.is_empty() {
            for s in g.segs.drain(..) {
                std::fs::remove_file(&s.path)?;
            }
        }
        sync_dir(&self.dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openraft::entry::RaftEntry;
    use openraft::storage::RaftLogStorageExt;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fs-raftlog-{name}-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn entry(term: u64, i: u64) -> Entry {
        let id = super::super::log_id(term, 1, i);
        Entry::new(id, openraft::EntryPayload::Normal(super::super::Blob { first: i, upto: i, origin: 7, bytes: vec![i as u8; 100] }))
    }

    #[tokio::test]
    async fn survives_a_reopen_a_torn_tail_a_truncation_and_a_purge() {
        let d = dir("basic");
        let mut l = LogStore::open(&d).unwrap();
        l.blocking_append((0..10).map(|i| entry(1, i))).await.unwrap();
        l.truncate_after(Some(super::super::log_id(1, 1, 6))).await.unwrap();
        l.blocking_append((7..9).map(|i| entry(2, i))).await.unwrap();
        drop(l);
        // half a record, as a power cut leaves it
        let seg = seg_path(&d, 0);
        let mut b = std::fs::read(&seg).unwrap();
        let whole = b.len();
        b.extend_from_slice(&[9, 0, 0, 0, 1, 2, 3]);
        std::fs::write(&seg, &b).unwrap();
        let mut l = LogStore::open(&d).unwrap();
        assert_eq!(std::fs::metadata(&seg).unwrap().len() as usize, whole);
        let all = l.try_get_log_entries(0..100).await.unwrap();
        assert_eq!(all.iter().map(|e| (super::super::term_of(&e.log_id), e.log_id.index)).collect::<Vec<_>>(), vec![(1, 0), (1, 1), (1, 2), (1, 3), (1, 4), (1, 5), (1, 6), (2, 7), (2, 8)]);
        l.purge(super::super::log_id(1, 1, 4)).await.unwrap();
        drop(l);
        let mut l = LogStore::open(&d).unwrap();
        assert_eq!(l.try_get_log_entries(..).await.unwrap().first().unwrap().log_id.index, 5);
        assert_eq!(l.get_log_state().await.unwrap().last_log_id.unwrap().index, 8);
        // a snapshot beyond the end of the log empties it
        l.purge(super::super::log_id(3, 1, 50)).await.unwrap();
        drop(l);
        let mut l = LogStore::open(&d).unwrap();
        assert_eq!(l.get_log_state().await.unwrap().last_log_id.unwrap().index, 50);
        assert_eq!(l.bytes(), 0);
        l.blocking_append([entry(3, 51)]).await.unwrap();
        assert_eq!(l.try_get_log_entries(51..=51).await.unwrap().len(), 1);
        std::fs::remove_dir_all(&d).ok();
    }

    #[tokio::test]
    async fn damage_in_the_middle_is_an_error() {
        let d = dir("damage");
        let mut l = LogStore::open(&d).unwrap();
        l.blocking_append([entry(1, 0)]).await.unwrap();
        l.inner.lock().segs.back_mut().unwrap().len = ROTATE_BYTES; // the next append starts a new segment
        l.blocking_append([entry(1, 1)]).await.unwrap();
        drop(l);
        let seg = seg_path(&d, 0);
        let mut b = std::fs::read(&seg).unwrap();
        b[40] ^= 0xff;
        std::fs::write(&seg, &b).unwrap();
        assert!(LogStore::open(&d).is_err());
        std::fs::remove_dir_all(&d).ok();
    }
}
