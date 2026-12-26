//! The settings tables (accounts, projects, dashboards, alerts …) on every node.
//!
//! They are written in many places with ordinary SQL. The leader compares each table with
//! what it last sent and puts the difference in the log: after every request that changes
//! something, before the request is answered, and once a second for what background tasks
//! write. A new leader starts with everything, which also corrects a node that had written
//! a change down but lost the leadership before anybody else knew of it.

use crate::app::App;
use crate::db::{quote, run, V};
use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Map, Value as J};
use std::collections::{HashMap, HashSet};

/// Compared row by row.
const TABLES: &[&str] = &["meta_alert_channels", "meta_alert_rules", "meta_alert_state", "meta_auth_invites", "meta_auth_keys", "meta_auth_sessions", "meta_auth_users", "meta_dashboards", "meta_insight_findings", "meta_monitors", "meta_projects", "meta_settings", "meta_sites", "meta_sources", "meta_kv"];
/// Only added to at the end (`seq`), and pruned at the start.
const LOGS: &[&str] = &["meta_audit", "meta_alert_history"];
/// The entries of `meta_kv` that are settings. All others describe this node's own file.
const KEYS: &str = "k IN ('defaults', 'insights_settings', 'platform_imported', 'projects_v')";
/// The position of the last control record this database has applied.
const MARK: &str = "cluster_meta_lsn";
/// Tables that hold only what this node knows (listed so that a test can tell a new table
/// nobody thought about from one that is left out on purpose).
#[cfg(test)]
const LOCAL: &[&str] = &["meta_erasure_log", "meta_idem", "meta_idem_stage"];
/// Extra log entries of a leader that was cut off are at most this much older than its successor.
const LOG_OVERLAP_MS: i64 = 3_600_000;

#[derive(Default)]
struct Known {
    print: String,
    rows: HashSet<String>,
    /// logs: the newest and the oldest position sent
    last: i64,
    first: i64,
}

#[derive(Default)]
pub struct Sync(Mutex<HashMap<&'static str, Known>>);

fn filter(table: &str) -> &'static str {
    if table == "meta_kv" { KEYS } else { "true" }
}

/// (name, type) of a table's columns, in the order of their names.
fn columns(conn: &duckdb::Connection, table: &str) -> Result<Vec<(String, String)>> {
    Ok(run(conn, &format!("SELECT column_name, data_type FROM duckdb_columns() WHERE table_name = {} AND NOT internal ORDER BY 1", quote(table)))?.rows.iter().map(|r| (r[0].key(), r[1].key())).collect())
}

/// A row as JSON text, the same on every node (`from` = "" or an alias with a dot).
fn row_json(cols: &[String], from: &str) -> String {
    format!("to_json(struct_pack({}))::VARCHAR", cols.iter().map(|c| format!("{c} := {from}{c}")).collect::<Vec<_>>().join(", "))
}

/// The shape of a table's rows for `from_json`.
fn shape(cols: &[(String, String)]) -> String {
    quote(&json!([cols.iter().map(|(c, t)| (c.clone(), json!(t))).collect::<Map<_, _>>()]).to_string())
}

fn parse(v: &V) -> Result<J> {
    Ok(serde_json::from_str(&v.key())?)
}

impl Sync {
    /// Put what changed since the last call into the log. Returns the position to wait for.
    pub fn changes(&self, app: &App) -> Result<u64> {
        self.collect(app, false)
    }
    /// A new leader: everything.
    pub fn everything(&self, app: &App) -> Result<u64> {
        self.collect(app, true)
    }

    fn collect(&self, app: &App, full: bool) -> Result<u64> {
        // (held until the record is in the log, so records are in the order they were read)
        let mut known = self.0.lock();
        let conn = app.db.connect()?;
        let mut out = Map::new();
        for &t in TABLES {
            let cols = columns(&conn, t)?;
            if cols.is_empty() {
                continue; // made on first use
            }
            let names: Vec<String> = cols.iter().map(|c| c.0.clone()).collect();
            let k = known.entry(t).or_default();
            let print = run(&conn, &format!("SELECT count(*)::VARCHAR || ':' || coalesce(sum(hash({}))::VARCHAR, '') FROM {t} WHERE {}", names.join(", "), filter(t)))?.rows[0][0].key();
            if !full && print == k.print {
                continue;
            }
            let rows = run(&conn, &format!("SELECT md5(j), j FROM (SELECT {} AS j FROM {t} WHERE {})", row_json(&names, ""), filter(t)))?;
            let mut now = HashSet::with_capacity(rows.rows.len());
            let mut ins = Vec::new();
            for r in &rows.rows {
                let h = r[0].key();
                if full || !k.rows.contains(&h) {
                    ins.push(parse(&r[1])?);
                }
                now.insert(h);
            }
            let del: Vec<&String> = if full { Vec::new() } else { k.rows.difference(&now).collect() };
            if full || !del.is_empty() || !ins.is_empty() {
                out.insert(t.into(), json!({"cols": names, "full": full, "del": del, "ins": ins}));
            }
            *k = Known { print, rows: now, ..Default::default() };
        }
        for &t in LOGS {
            let cols = columns(&conn, t)?;
            if cols.is_empty() {
                continue;
            }
            let names: Vec<String> = cols.iter().map(|c| c.0.clone()).collect();
            let k = known.entry(t).or_default();
            let ends = run(&conn, &format!("SELECT coalesce(min(seq), 0), coalesce(max(seq), 0) FROM {t}"))?;
            let (first, last) = (ends.rows[0][0].as_i64().unwrap_or(0), ends.rows[0][1].as_i64().unwrap_or(0));
            if !full && first == k.first && last == k.last {
                continue;
            }
            let since = crate::app::now_ms() - LOG_OVERLAP_MS;
            let which = if full { format!("ts >= {since}") } else { format!("seq > {}", k.last) };
            let rows = run(&conn, &format!("SELECT {} FROM {t} WHERE {which} AND seq <= {last} ORDER BY seq", row_json(&names, "")))?;
            let ins = rows.rows.iter().map(|r| parse(&r[0])).collect::<Result<Vec<J>>>()?;
            out.insert(t.into(), json!({"cols": names, "since": if full { json!(since) } else { J::Null }, "first": first, "ins": ins}));
            *k = Known { first, last, ..Default::default() };
        }
        if out.is_empty() {
            // (what an earlier call sent may still be on its way: whoever asks waits for that too)
            return Ok(app.journal.enqueued());
        }
        Ok(app.journal.append_control(&json!({"meta": out}).to_string()))
    }
}

pub fn mark(app: &App, lsn: u64) -> Result<()> {
    app.db.kv_set(MARK, &lsn.to_string())
}

fn marked(app: &App) -> u64 {
    app.db.kv_get(MARK).and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn insert(conn: &duckdb::Connection, table: &str, cols: &[(String, String)], rows: &J) -> Result<()> {
    if rows.as_array().is_none_or(|r| r.is_empty()) {
        return Ok(());
    }
    let names: Vec<&str> = cols.iter().map(|c| c.0.as_str()).collect();
    let picked: Vec<String> = names.iter().map(|c| format!("r.{c}")).collect();
    conn.execute(&format!("INSERT INTO {table} ({}) SELECT {} FROM (SELECT unnest(from_json(?::JSON, {})) AS r)", names.join(", "), picked.join(", "), shape(cols)), [rows.to_string()])?;
    Ok(())
}

/// A control record of the leader, on another node (or again, after a restart). Applying one
/// twice, or to a database that is already past it, ends in the same place. An erasure is
/// handed back: the writer thread has to do it.
pub fn apply(app: &App, lsn: u64, text: &str) -> Result<Option<crate::privacy::EraseReq>> {
    if lsn <= marked(app) {
        return Ok(None);
    }
    let j: J = serde_json::from_str(text)?;
    if j["erase"].is_object() {
        return Ok(Some(serde_json::from_value(j["erase"].clone())?));
    }
    // tables a module makes on first use
    crate::alerts::ensure(app)?;
    crate::insights::feed::ensure(app)?;
    let mut tries = 0;
    loop {
        match write(app, lsn, &j) {
            Ok(()) => break,
            // another connection was writing to the same rows
            Err(_) if tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(e),
        }
    }
    if j["meta"].get("meta_settings").is_some() || j["meta"].get("meta_sites").is_some() {
        app.protect.reload(&app.db)?;
    }
    Ok(None)
}

fn write(app: &App, lsn: u64, j: &J) -> Result<()> {
    let conn = app.db.connect()?;
    let _gate = app.db.gate.read();
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<()> {
        for (t, d) in j["meta"].as_object().into_iter().flatten() {
            let Some(t) = TABLES.iter().chain(LOGS).find(|x| *x == t) else {
                tracing::warn!("cluster: the leader sent a table this version does not know: {t}");
                continue;
            };
            let have = columns(&conn, t)?;
            let theirs: Vec<String> = serde_json::from_value(d["cols"].clone())?;
            // (during an upgrade one side can have a column the other does not)
            let cols: Vec<(String, String)> = have.into_iter().filter(|c| theirs.contains(&c.0)).collect();
            if LOGS.contains(t) {
                if let Some(since) = d["since"].as_i64() {
                    conn.execute_batch(&format!("DELETE FROM {t} WHERE ts >= {since};"))?;
                }
                let seqs: Vec<i64> = d["ins"].as_array().into_iter().flatten().filter_map(|r| r["seq"].as_i64()).collect();
                if let (Some(a), Some(b)) = (seqs.iter().min(), seqs.iter().max()) {
                    conn.execute_batch(&format!("DELETE FROM {t} WHERE seq BETWEEN {a} AND {b};"))?;
                }
                conn.execute_batch(&format!("DELETE FROM {t} WHERE seq < {};", d["first"].as_i64().unwrap_or(0)))?;
            } else if d["full"] == true {
                conn.execute_batch(&format!("DELETE FROM {t} WHERE {};", filter(t)))?;
            } else {
                let shared: Vec<String> = cols.iter().map(|c| c.0.clone()).collect();
                let mut gone: Vec<String> = serde_json::from_value(d["del"].clone())?;
                // rows that are here already (a record applied before) must not be there twice
                let again = run(&conn, &format!("SELECT md5({}) FROM (SELECT unnest(from_json({}::JSON, {})) AS r)", row_json(&shared, "r."), quote(&d["ins"].to_string()), shape(&cols)));
                gone.extend(again?.rows.iter().map(|r| r[0].key()));
                if !gone.is_empty() {
                    let list: Vec<String> = gone.iter().map(|h| quote(h)).collect();
                    conn.execute_batch(&format!("DELETE FROM {t} WHERE {} AND md5({}) IN ({});", filter(t), row_json(&shared, ""), list.join(",")))?;
                }
            }
            insert(&conn, t, &cols, &d["ins"]).with_context(|| format!("replicated rows of {t}"))?;
        }
        conn.execute_batch(&format!("DELETE FROM meta_kv WHERE k = '{MARK}'; INSERT INTO meta_kv VALUES ('{MARK}', '{lsn}'); COMMIT;"))?;
        Ok(())
    })();
    if res.is_err() {
        conn.execute_batch("ROLLBACK;").ok();
    }
    res
}

/// Before this node serves: read again what was loaded into memory when it started.
pub fn reload(app: &App) -> Result<()> {
    app.projects.reload()?;
    app.auth.reload()?;
    app.protect.reload(&app.db)?;
    crate::alerts::reseed(app)?;
    app.bump_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(app: &App, t: &str) -> Vec<String> {
        let conn = app.db.connect().unwrap();
        let cols: Vec<String> = columns(&conn, t).unwrap().into_iter().map(|c| c.0).collect();
        run(&conn, &format!("SELECT {} AS j FROM {t} WHERE {} ORDER BY 1", row_json(&cols, ""), filter(t))).unwrap().rows.iter().map(|r| r[0].key()).collect()
    }

    /// Every settings table reaches the other node, twice-applied and re-applied records
    /// change nothing, and a node that is ahead by an unconfirmed change is corrected.
    #[test]
    fn a_follower_ends_up_with_the_leaders_settings() {
        let (a, b) = (crate::ingest::test_app(), crate::ingest::test_app());
        crate::alerts::ensure(&a).unwrap();
        crate::insights::feed::ensure(&a).unwrap();
        let sync = Sync::default();
        let mut sent: Vec<(u64, String)> = Vec::new();
        let mut step = |full: bool| {
            let before = a.journal.enqueued();
            let lsn = if full { sync.everything(&a) } else { sync.changes(&a) }.unwrap();
            if lsn > before {
                let text = a.journal.last_control();
                assert!(apply(&b, lsn, &text).unwrap().is_none());
                sent.push((lsn, text));
            }
            lsn > before
        };
        assert!(step(true));
        assert!(!step(false), "nothing changed, nothing is sent");
        a.db.write("INSERT INTO meta_dashboards VALUES ('d1', '{\"title\":\"O''Brien \\\"é\\\"\"}', 5)", &[]).unwrap();
        a.db.write("INSERT INTO meta_auth_users (id, email, name, role, pw, created_at, updated_at, disabled) VALUES ('u1', 'a@example.com', 'A', 'admin', 'x', 1, 1, NULL), ('u2', 'b@example.com', 'B', 'viewer', 'y', 9007199254740993, 1, true)", &[]).unwrap();
        a.db.kv_set("defaults", "7").unwrap();
        a.db.kv_set("wm", "[1,2,3,4]").unwrap();
        let ts = crate::app::now_ms();
        for i in 1..=5 {
            a.db.write(&format!("INSERT INTO meta_audit VALUES ({i}, {ts}, 'x', 'user', 'login', '', '', '')"), &[]).unwrap();
        }
        assert!(step(false));
        a.db.write("UPDATE meta_dashboards SET updated_at = 6", &[]).unwrap();
        a.db.write("DELETE FROM meta_auth_users WHERE id = 'u1'", &[]).unwrap();
        a.db.write("DELETE FROM meta_audit WHERE seq < 3", &[]).unwrap();
        a.db.write(&format!("INSERT INTO meta_audit VALUES (6, {ts}, 'x', 'user', 'logout', '', '', '')"), &[]).unwrap();
        assert!(step(false));
        for t in TABLES.iter().chain(LOGS) {
            assert_eq!(dump(&a, t), dump(&b, t), "{t}");
        }
        assert_eq!(dump(&b, "meta_audit").len(), 4);
        assert_ne!(b.db.kv_get("wm").as_deref(), Some("[1,2,3,4]"), "a node's own positions stay its own");
        // applied again: ignored; applied again to a database that forgot how far it was: the same end
        for (lsn, text) in &sent {
            apply(&b, *lsn, text).unwrap();
        }
        mark(&b, 0).unwrap();
        for (lsn, text) in &sent {
            apply(&b, *lsn, text).unwrap();
        }
        // something b had written as a leader that nobody else ever got
        b.db.write("INSERT INTO meta_dashboards VALUES ('lost', '{}', 1)", &[]).unwrap();
        b.db.write(&format!("INSERT INTO meta_audit VALUES (99, {ts}, 'lost', 'user', 'login', '', '', '')"), &[]).unwrap();
        assert!(Sync::default().everything(&a).unwrap() > 0);
        apply(&b, a.journal.enqueued(), &a.journal.last_control()).unwrap();
        for t in TABLES.iter().chain(LOGS) {
            assert_eq!(dump(&a, t), dump(&b, t), "{t}");
        }
    }

    /// A new `meta_` table has to be put in one of the lists.
    #[test]
    fn every_settings_table_is_accounted_for() {
        let a = crate::ingest::test_app();
        crate::alerts::ensure(&a).unwrap();
        crate::insights::feed::ensure(&a).unwrap();
        let conn = a.db.connect().unwrap();
        for r in run(&conn, "SELECT DISTINCT table_name FROM duckdb_tables() WHERE table_name LIKE 'meta\\_%' ESCAPE '\\'").unwrap().rows {
            let t = r[0].key();
            assert!(TABLES.iter().chain(LOGS).chain(LOCAL).any(|x| *x == t), "{t} is in none of the lists of cluster/meta.rs: is it replicated?");
        }
    }
}
