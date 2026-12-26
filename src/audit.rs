//! The audit log: who did what, and when. Entries are queued in memory and written
//! in batches (a request never waits for it); `meta_audit` is its own table, created
//! on demand like the alert tables, and pruned after `FEATHERSTAT_AUDIT_DAYS`.

use crate::app::now_ms;
use crate::db::{quote, V};
use crate::schema::Ms;
use anyhow::Result;
use duckdb::Connection;
use parking_lot::Mutex;
use serde_json::{json, Value as J};
use std::sync::atomic::{AtomicI64, Ordering};

pub const DDL: &str = "CREATE TABLE IF NOT EXISTS meta_audit (seq BIGINT, ts BIGINT, actor VARCHAR, kind VARCHAR, action VARCHAR, target VARCHAR, ip VARCHAR, detail VARCHAR);";

#[derive(Clone, Debug)]
pub struct Entry {
    pub ts: Ms,
    /// An email, `key:<name>`, `shared password`, `local`, `cli` — or, for a failed login, the name that was tried.
    pub actor: String,
    /// `user` | `key` | `shared` | `local` | `cli` | `anonymous`
    pub kind: String,
    /// e.g. `login`, `login.failed`, `user.create`, `dashboard.update`, `sql.run`
    pub action: String,
    pub target: String,
    pub ip: String,
    pub detail: J,
}

impl Entry {
    pub fn new(actor: &str, kind: &str, action: &str, target: &str, ip: &str, detail: J) -> Entry {
        Entry { ts: now_ms(), actor: actor.into(), kind: kind.into(), action: action.into(), target: target.into(), ip: ip.into(), detail }
    }
}

pub struct Audit {
    queue: Mutex<Vec<Entry>>,
    seq: AtomicI64,
}

impl Default for Audit {
    fn default() -> Self {
        Audit { queue: Mutex::new(Vec::new()), seq: AtomicI64::new(now_ms() * 1000) }
    }
}

impl Audit {
    pub fn add(&self, e: Entry) {
        let mut q = self.queue.lock();
        // a flood (a script hammering /api/sql) must not grow without bound between flushes
        if q.len() < 50_000 {
            q.push(e);
        }
    }

    /// Number the next entries after what is in the table (another node may have written it).
    pub fn reseed(&self, conn: &Connection) -> Result<()> {
        let last = crate::db::scalar_i64(conn, "SELECT coalesce(max(seq), 0) FROM meta_audit")?;
        self.seq.fetch_max((now_ms() * 1000).max(last + 1), Ordering::SeqCst);
        Ok(())
    }

    /// Write what is queued. Called every few seconds, before the log is read, and at shutdown.
    pub fn flush(&self, conn: &Connection) -> Result<usize> {
        let batch = std::mem::take(&mut *self.queue.lock());
        if batch.is_empty() {
            return Ok(0);
        }
        let n = batch.len();
        if let Err(e) = insert(conn, &batch, &self.seq) {
            // keep them for the next attempt
            let mut q = self.queue.lock();
            let newer = std::mem::replace(&mut *q, batch);
            q.extend(newer);
            return Err(e);
        }
        Ok(n)
    }
}

pub fn insert(conn: &Connection, batch: &[Entry], seq: &AtomicI64) -> Result<()> {
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<()> {
        let mut stmt = conn.prepare("INSERT INTO meta_audit VALUES (?, ?, ?, ?, ?, ?, ?, ?)")?;
        for e in batch {
            let detail = if e.detail.is_null() { String::new() } else { e.detail.to_string() };
            stmt.execute(duckdb::params![seq.fetch_add(1, Ordering::SeqCst), e.ts, e.actor, e.kind, e.action, e.target, e.ip, detail])?;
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

/// One entry written at once (the CLI, which has no background task).
pub fn write_now(conn: &Connection, e: Entry) -> Result<()> {
    conn.execute_batch(DDL)?;
    insert(conn, &[e], &AtomicI64::new(now_ms() * 1000))
}

pub fn prune(conn: &Connection, days: u32) -> Result<usize> {
    if days == 0 {
        return Ok(0);
    }
    Ok(conn.execute("DELETE FROM meta_audit WHERE ts < ?", [now_ms() - days as i64 * 86_400_000])?)
}

#[derive(Default)]
pub struct Filter {
    pub action: Option<String>,
    pub actor: Option<String>,
    pub q: Option<String>,
    pub before: Option<i64>,
    pub limit: usize,
}

/// Newest first. `next` is the cursor for the page after this one.
pub fn query(conn: &Connection, f: &Filter) -> Result<(Vec<J>, J)> {
    let mut wh = vec!["TRUE".to_string()];
    if let Some(a) = f.action.as_deref().filter(|s| !s.is_empty()) {
        // "user" matches user.create, user.delete …; "login" matches login and login.failed
        wh.push(format!("(action = {a} OR starts_with(action, {p}))", a = quote(a), p = quote(&format!("{a}."))));
    }
    if let Some(a) = f.actor.as_deref().filter(|s| !s.is_empty()) {
        wh.push(format!("contains(lower(actor), {})", quote(&a.to_lowercase())));
    }
    if let Some(q) = f.q.as_deref().filter(|s| !s.is_empty()) {
        let q = quote(&q.to_lowercase());
        wh.push(format!("(contains(lower(actor), {q}) OR contains(lower(action), {q}) OR contains(lower(target), {q}) OR contains(lower(detail), {q}) OR contains(ip, {q}))"));
    }
    if let Some(b) = f.before {
        wh.push(format!("seq < {b}"));
    }
    let limit = f.limit.clamp(1, 500);
    let t = crate::db::run(conn, &format!("SELECT seq, ts, actor, kind, action, target, ip, detail FROM meta_audit WHERE {} ORDER BY seq DESC LIMIT {}", wh.join(" AND "), limit + 1))?;
    let more = t.rows.len() > limit;
    let mut next = J::Null;
    let rows: Vec<J> = t
        .rows
        .iter()
        .take(limit)
        .map(|r| {
            let detail = match &r[7] {
                V::S(s) if !s.is_empty() => serde_json::from_str(s).unwrap_or(J::Null),
                _ => J::Null,
            };
            if more {
                next = J::String(r[0].key());
            }
            json!({"id": r[0].key(), "ts": r[1].json(), "actor": r[2].key(), "kind": r[3].key(), "action": r[4].key(), "target": r[5].key(), "ip": r[6].key(), "detail": detail})
        })
        .collect();
    Ok((rows, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_filtered_paged_and_pruned() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(DDL).unwrap();
        let a = Audit::default();
        for i in 0..5 {
            let mut e = Entry::new("ana@example.com", "user", if i % 2 == 0 { "login" } else { "dashboard.update" }, &format!("d{i}"), "10.0.0.1", json!({"n": i}));
            e.ts = now_ms() - i * 1000;
            a.add(e);
        }
        let mut old = Entry::new("old@example.com", "user", "login.failed", "", "10.0.0.2", J::Null);
        old.ts = now_ms() - 40 * 86_400_000;
        a.add(old);
        assert_eq!(a.flush(&conn).unwrap(), 6);
        assert_eq!(a.flush(&conn).unwrap(), 0);

        let (all, next) = query(&conn, &Filter { limit: 100, ..Default::default() }).unwrap();
        assert_eq!(all.len(), 6);
        assert!(next.is_null());
        // newest (last inserted) first
        assert_eq!(all[0]["actor"], "old@example.com");
        assert_eq!(all[1]["detail"]["n"], 4);

        let (logins, _) = query(&conn, &Filter { action: Some("login".into()), limit: 100, ..Default::default() }).unwrap();
        assert_eq!(logins.len(), 4, "login and login.failed");
        let (dash, _) = query(&conn, &Filter { q: Some("DASHBOARD".into()), limit: 100, ..Default::default() }).unwrap();
        assert_eq!(dash.len(), 2);

        let (page, next) = query(&conn, &Filter { limit: 4, ..Default::default() }).unwrap();
        assert_eq!(page.len(), 4);
        let (rest, next2) = query(&conn, &Filter { limit: 4, before: next.as_str().and_then(|s| s.parse().ok()), ..Default::default() }).unwrap();
        assert_eq!(rest.len(), 2);
        assert!(next2.is_null());

        assert_eq!(prune(&conn, 30).unwrap(), 1);
        assert_eq!(prune(&conn, 0).unwrap(), 0, "0 = keep forever");
        assert_eq!(query(&conn, &Filter { limit: 100, ..Default::default() }).unwrap().0.len(), 5);
    }
}
