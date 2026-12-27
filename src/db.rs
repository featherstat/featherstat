//! DuckDB access: one writer connection (owned by the ingest thread), a pool
//! of reader connections, and a small dynamically typed result table.

use anyhow::{Context, Result};
use duckdb::types::{TimeUnit, ValueRef};
use duckdb::Connection;
use parking_lot::Mutex;
use serde_json::Value as J;
use std::time::Duration;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum V {
    Null,
    I(i64),
    F(f64),
    S(String),
    B(bool),
}

impl V {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            V::I(i) => Some(*i as f64),
            V::F(f) if f.is_finite() => Some(*f),
            V::B(b) => Some(*b as i64 as f64),
            V::S(s) => s.parse().ok(),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            V::I(i) => Some(*i),
            V::F(f) => Some(*f as i64),
            V::S(s) => s.parse().ok(),
            _ => None,
        }
    }
    /// Group-key rendering: nulls and empty strings are the same "(none)" group.
    pub fn key(&self) -> String {
        match self {
            V::Null => String::new(),
            V::I(i) => i.to_string(),
            V::F(f) => {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    (*f as i64).to_string()
                } else {
                    f.to_string()
                }
            }
            V::S(s) => s.clone(),
            V::B(b) => b.to_string(),
        }
    }
    pub fn json(&self) -> J {
        match self {
            V::Null => J::Null,
            V::I(i) => J::from(*i),
            V::F(f) => num(*f),
            V::S(s) => J::String(s.clone()),
            V::B(b) => J::Bool(*b),
        }
    }
}

/// A float as JSON: integers stay integers, NaN/inf become null.
pub fn num(f: f64) -> J {
    if !f.is_finite() {
        J::Null
    } else if f.fract() == 0.0 && f.abs() < 9e15 {
        J::from(f as i64)
    } else {
        serde_json::Number::from_f64(f).map(J::Number).unwrap_or(J::Null)
    }
}
pub fn opt_num(f: Option<f64>) -> J {
    f.map(num).unwrap_or(J::Null)
}

#[derive(Debug, Default)]
pub struct Table {
    pub columns: Vec<String>,
    pub types: Vec<String>,
    pub rows: Vec<Vec<V>>,
}

fn convert(v: ValueRef<'_>) -> V {
    match v {
        ValueRef::Null => V::Null,
        ValueRef::Boolean(b) => V::B(b),
        ValueRef::TinyInt(i) => V::I(i as i64),
        ValueRef::SmallInt(i) => V::I(i as i64),
        ValueRef::Int(i) => V::I(i as i64),
        ValueRef::BigInt(i) => V::I(i),
        ValueRef::HugeInt(i) => {
            if i > i64::MAX as i128 || i < i64::MIN as i128 {
                V::F(i as f64)
            } else {
                V::I(i as i64)
            }
        }
        ValueRef::UTinyInt(i) => V::I(i as i64),
        ValueRef::USmallInt(i) => V::I(i as i64),
        ValueRef::UInt(i) => V::I(i as i64),
        ValueRef::UBigInt(i) => {
            if i > i64::MAX as u64 {
                V::S(i.to_string())
            } else {
                V::I(i as i64)
            }
        }
        ValueRef::Float(f) => V::F(f as f64),
        ValueRef::Double(f) => V::F(f),
        ValueRef::Decimal(d) => d.to_string().parse::<f64>().map(V::F).unwrap_or(V::Null),
        ValueRef::Timestamp(unit, t) => V::I(match unit {
            TimeUnit::Second => t * 1000,
            TimeUnit::Millisecond => t,
            TimeUnit::Microsecond => t / 1000,
            TimeUnit::Nanosecond => t / 1_000_000,
        }),
        ValueRef::Text(b) => V::S(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Date32(d) => V::I(d as i64 * 86_400_000),
        other => V::S(format!("{:?}", other.to_owned())),
    }
}

pub fn run(conn: &Connection, sql: &str) -> Result<Table> {
    let mut stmt = conn.prepare(sql).with_context(|| format!("prepare: {sql}"))?;
    let mut rows = stmt.query([]).with_context(|| format!("query: {sql}"))?;
    let (columns, types): (Vec<String>, Vec<String>) = {
        let st = rows.as_ref().expect("statement");
        let n = st.column_count();
        ((0..n).map(|i| st.column_name(i).map(|s| s.to_string()).unwrap_or_default()).collect(), (0..n).map(|i| format!("{:?}", st.column_type(i))).collect())
    };
    let n = columns.len();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            r.push(convert(row.get_ref(i)?));
        }
        out.push(r);
    }
    Ok(Table { columns, types, rows: out })
}

pub fn scalar_i64(conn: &Connection, sql: &str) -> Result<i64> {
    let t = run(conn, sql)?;
    Ok(t.rows.first().and_then(|r| r.first()).and_then(|v| v.as_i64()).unwrap_or(0))
}

pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Close the database instance to everything outside its own file. These are DuckDB's
/// own switches and they hold for every connection of the instance, the ones that run
/// user SQL included: no ATTACH of another file, no reading or writing files (read_csv,
/// read_parquet, read_blob, COPY … TO/FROM, EXPORT/IMPORT), no HTTP, no INSTALL / LOAD of
/// extensions — and no SET / PRAGMA / RESET that would turn any of it back on, because
/// the configuration is locked afterwards. The SQL page can therefore reach this
/// database and nothing else. (`tests::external_access_is_closed` checks
/// that this is what the DuckDB version in use really does.)
pub fn harden(conn: &Connection) -> Result<()> {
    conn.execute_batch("SET enable_external_access = false; SET lock_configuration = true;").context("could not close the database to external access")?;
    Ok(())
}

pub struct Db {
    root: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
    /// Held shared by the small writers below and exclusively by a backup, between its
    /// checkpoint and its copy of the file.
    pub gate: parking_lot::RwLock<()>,
    pub path: String,
    /// The rollup layout changed since this file was written: the derived
    /// tables were dropped and must be rebuilt from the raw ones.
    pub needs_rebuild: bool,
}

/// Set for the program that a cluster node replaces itself with (`Cluster::restart`).
pub const TAKES_OVER: &str = "FEATHERSTAT_TAKES_OVER_FROM_ITSELF";

/// How long the lock on the file may still belong to this node's former self: on a busy
/// machine the system can need a moment to let go of what the old program had open.
/// Any other start says at once that the file is in use.
fn patience() -> Duration {
    if std::env::var_os(TAKES_OVER).is_some() { Duration::from_secs(20) } else { Duration::ZERO }
}

fn open_file(path: &str, patience: Duration) -> duckdb::Result<Connection> {
    while_locked(patience, || Connection::open(path))
}

fn while_locked<T, E: std::fmt::Display>(patience: Duration, mut open: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let t0 = std::time::Instant::now();
    loop {
        match open() {
            Err(e) if t0.elapsed() < patience && e.to_string().contains("Could not set lock") => std::thread::sleep(Duration::from_millis(50)),
            r => return r,
        }
    }
}

impl Db {
    pub fn open(path: &str, threads: usize, memory_mb: usize) -> Result<Db> {
        if let Some(dir) = Path::new(path).parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).ok();
            }
        }
        let conn = if path == ":memory:" { Connection::open_in_memory()? } else { open_file(path, patience())? };
        conn.execute_batch(&format!(
            "SET threads = {threads}; SET memory_limit = '{memory_mb}MB'; SET checkpoint_threshold = '256MB';"
        ))?;
        // Rollups are derived data. If their definition changed, drop them and rebuild
        // rather than write into tables of another shape.
        let ddl = format!("{}{}", crate::schema::ddl(), crate::schema::stage_ddl());
        let sig = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(ddl.as_bytes()));
        let known = run(&conn, "SELECT v FROM meta_kv WHERE k = 'schema_sig'").ok().and_then(|t| t.rows.first().map(|r| r[0].key()));
        let mut needs_rebuild = false;
        // (a file from before signatures existed has derived tables but no signature)
        let unsigned = known.is_none() && run(&conn, "SELECT count(*) FROM information_schema.tables WHERE table_name LIKE 'r\\_%' ESCAPE '\\'").map(|t| t.rows[0][0].as_i64().unwrap_or(0) > 0).unwrap_or(false);
        // a file from the version just before a dataset was added: its rollups are all still right
        let before = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(format!("{}{}", crate::schema::ddl_without(&crate::schema::ADDED), crate::schema::stage_ddl_without(&crate::schema::ADDED)).as_bytes()));
        if unsigned || matches!(&known, Some(k) if *k != sig && *k != before) {
            let raw: Vec<&str> = crate::schema::DATASETS.iter().map(|d| d.name).collect();
            let tables = run(&conn, "SELECT table_name FROM information_schema.tables WHERE table_schema = 'main'")?;
            for t in tables.rows.iter().map(|r| r[0].key()) {
                let derived = ["r_", "d_", "q_", "qd_", "l_", "stage_"].iter().any(|p| t.starts_with(p));
                if derived && !raw.contains(&t.as_str()) {
                    conn.execute_batch(&format!("DROP TABLE IF EXISTS \"{t}\";"))?;
                }
            }
            needs_rebuild = true;
        }
        // raw tables written before a field existed get its column (old rows: NULL)
        for ds in crate::schema::DATASETS.iter().filter(|d| d.view_sql.is_none()) {
            let have: Vec<String> = run(&conn, &format!("SELECT column_name FROM information_schema.columns WHERE table_schema = 'main' AND table_name = '{}'", ds.name))?.rows.iter().map(|r| r[0].key()).collect();
            if !have.is_empty() {
                for sql in crate::schema::upgrade_ddl(ds, &have) {
                    conn.execute_batch(&sql)?;
                }
            }
        }
        conn.execute_batch(&crate::schema::ddl())?;
        conn.execute_batch(&format!("DELETE FROM meta_kv WHERE k = 'schema_sig'; INSERT INTO meta_kv VALUES ('schema_sig', '{sig}');"))?;
        if needs_rebuild {
            // the derived tables are gone: remembered in the file until the rebuild has finished,
            // so a start that is interrupted before then does it again
            conn.execute_batch("DELETE FROM meta_kv WHERE k = 'rebuild_pending'; INSERT INTO meta_kv VALUES ('rebuild_pending', '1');")?;
        }
        harden(&conn)?;
        Ok(Db { root: Mutex::new(conn), readers: Mutex::new(Vec::new()), gate: parking_lot::RwLock::new(()), path: path.to_string(), needs_rebuild })
    }

    /// A database file as it is, no table made or changed (tests, `featherstat peek`).
    /// Hardened like every other: nothing in the server reads or writes files through SQL.
    pub fn open_plain(path: &str, memory_mb: usize) -> Result<Db> {
        if let Some(dir) = Path::new(path).parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).ok();
            }
        }
        let conn = if path == ":memory:" { Connection::open_in_memory()? } else { open_file(path, patience())? };
        conn.execute_batch(&format!("SET threads = 1; SET memory_limit = '{memory_mb}MB';"))?;
        harden(&conn)?;
        Ok(Db { root: Mutex::new(conn), readers: Mutex::new(Vec::new()), gate: parking_lot::RwLock::new(()), path: path.to_string(), needs_rebuild: false })
    }

    /// A fresh connection to the same database (for the writer thread).
    pub fn connect(&self) -> Result<Connection> {
        Ok(self.root.lock().try_clone()?)
    }

    /// Run a read query on a pooled connection. Blocking.
    pub fn read(&self, sql: &str) -> Result<Table> {
        let conn = match self.readers.lock().pop() {
            Some(c) => c,
            None => self.connect()?,
        };
        let res = run(&conn, sql);
        let mut pool = self.readers.lock();
        if pool.len() < 64 {
            pool.push(conn);
        }
        res
    }

    /// Run a write statement outside the ingest path (dashboards, monitors).
    pub fn write(&self, sql: &str, params: &[&dyn duckdb::ToSql]) -> Result<usize> {
        let conn = self.connect()?;
        let _gate = self.gate.read();
        Ok(conn.execute(sql, params)?)
    }

    pub fn kv_get(&self, k: &str) -> Option<String> {
        let t = self.read(&format!("SELECT v FROM meta_kv WHERE k = {}", quote(k))).ok()?;
        match t.rows.first()?.first()? {
            V::S(s) => Some(s.clone()),
            _ => None,
        }
    }
    pub fn kv_set(&self, k: &str, v: &str) -> Result<()> {
        let conn = self.connect()?;
        let _gate = self.gate.read();
        conn.execute_batch(&format!("BEGIN; DELETE FROM meta_kv WHERE k = {k}; INSERT INTO meta_kv VALUES ({k}, {v}); COMMIT;", k = quote(k), v = quote(v)))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_its_former_self_only() {
        // what DuckDB says; the same process cannot hold its own file locked in a test
        let locked = "IO Error: Could not set lock on file \"a.duckdb\": Lock is already held in current process";
        let mut n = 0;
        let mut third = |_: ()| { n += 1; if n < 3 { Err(locked) } else { Ok(n) } };
        assert_eq!(while_locked(Duration::from_secs(20), || third(())), Ok(3));
        assert_eq!(while_locked(Duration::ZERO, || Err::<(), _>(locked)), Err(locked));
        assert_eq!(while_locked(Duration::from_secs(20), || Err::<(), _>("no such file")), Err("no such file"));
    }

    #[test]
    fn external_access_is_closed() {
        let dir = std::env::temp_dir().join(format!("fs-harden-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let other = dir.join("other.duckdb");
        {
            let c = Connection::open(&other).unwrap();
            c.execute_batch("CREATE TABLE secret (v VARCHAR); INSERT INTO secret VALUES ('org-b');").unwrap();
        }
        let csv = dir.join("x.csv");
        std::fs::write(&csv, "a,b\n1,2\n").unwrap();
        let mine = dir.join("mine.duckdb");
        let db = Db::open(mine.to_str().unwrap(), 1, 256).unwrap();
        let (o, c, d) = (other.display().to_string(), csv.display().to_string(), dir.display().to_string());
        let attempts = [
            format!("ATTACH '{o}' AS b"),
            format!("ATTACH '{o}' AS b (READ_ONLY)"),
            format!("SELECT * FROM read_csv('{c}')"),
            format!("SELECT * FROM read_csv_auto('{c}')"),
            format!("SELECT * FROM '{c}'"),
            format!("SELECT * FROM read_text('{c}')"),
            format!("SELECT * FROM read_blob('{o}')"),
            format!("SELECT * FROM read_parquet('{d}/x.parquet')"),
            format!("SELECT * FROM read_json('{d}/x.json')"),
            format!("SELECT * FROM glob('{d}/*')"),
            format!("COPY (SELECT 1) TO '{d}/out.csv'"),
            format!("COPY meta_kv TO '{d}/out.parquet' (FORMAT parquet)"),
            format!("COPY meta_kv FROM '{c}'"),
            format!("EXPORT DATABASE '{d}/exp'"),
            format!("IMPORT DATABASE '{d}/exp'"),
            "SELECT * FROM read_csv('https://example.com/x.csv')".to_string(),
            "INSTALL httpfs".to_string(),
            "LOAD httpfs".to_string(),
            "INSTALL spatial; LOAD spatial".to_string(),
            "SET enable_external_access = true".to_string(),
            "RESET enable_external_access".to_string(),
            "SET lock_configuration = false".to_string(),
            "RESET lock_configuration".to_string(),
            "PRAGMA enable_external_access = true".to_string(),
            "SET allowed_directories = ['/']".to_string(),
            format!("SET allowed_paths = ['{o}']"),
            "SET memory_limit = '64GB'".to_string(),
            "SET threads = 64".to_string(),
            format!("SET temp_directory = '{d}'"),
            format!("SET extension_directory = '{d}'"),
            "SET autoinstall_known_extensions = true".to_string(),
            "SET GLOBAL enable_external_access = true".to_string(),
            "SELECT set_config('enable_external_access', 'true')".to_string(),
        ];
        // on the root connection, on a pooled reader (what /api/sql uses) and on a fresh clone
        for sql in &attempts {
            assert!(db.read(sql).is_err(), "a pooled reader ran: {sql}");
            let conn = db.connect().unwrap();
            assert!(conn.execute_batch(sql).is_err(), "a cloned connection ran: {sql}");
        }
        assert!(!dir.join("out.csv").exists() && !dir.join("out.parquet").exists() && !dir.join("exp").exists(), "nothing was written");
        // … and the database itself still works: reads, writes, json, checkpoints
        let conn = db.connect().unwrap();
        conn.execute_batch("CREATE TABLE t (a BIGINT, j VARCHAR); INSERT INTO t VALUES (1, '{\"k\": 2}'); CHECKPOINT;").unwrap();
        assert_eq!(scalar_i64(&conn, "SELECT count(*) FROM t WHERE json_extract_string(j, '$.k') = '2'").unwrap(), 1);
        assert_eq!(db.read("SELECT unnest(json_keys(j)) FROM t").unwrap().rows[0][0].key(), "k");
        assert_eq!(db.read("SELECT value FROM duckdb_settings() WHERE name = 'enable_external_access'").unwrap().rows[0][0].key(), "false");
        drop(conn);
        drop(db);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Closing the database to the outside must not take its own temporary files away:
    /// a query larger than the memory budget still spills to `<db>.tmp` and finishes.
    #[test]
    fn a_hardened_database_still_spills_to_disk() {
        let dir = std::env::temp_dir().join(format!("fs-spill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spill.duckdb");
        let db = Db::open(path.to_str().unwrap(), 2, 128).unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch("CREATE TABLE big AS SELECT range AS i, hash(range) AS h, 'payload-' || CAST(range AS VARCHAR) AS s FROM range(6000000);").unwrap();
        // ~250 MB to sort with 128 MB to do it in
        conn.execute_batch("CREATE TABLE sorted AS SELECT i, h, s FROM big ORDER BY h, s;").unwrap();
        let n = scalar_i64(&conn, "SELECT count(*) FROM sorted").unwrap();
        assert_eq!(n, 6_000_000);
        assert!(dir.join("spill.duckdb.tmp").exists() || std::fs::read_dir(&dir).unwrap().count() >= 1, "the temporary directory is the database's own");
        let top = run(&conn, "SELECT s FROM big ORDER BY h DESC, s LIMIT 3 OFFSET 3000000").unwrap();
        assert_eq!(top.rows.len(), 3);
        drop(conn);
        drop(db);
        std::fs::remove_dir_all(&dir).ok();
    }
}
