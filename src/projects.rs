//! Projects and their sources (docs/PROJECTS.md).
//!
//! One server is one team. A **project** is one product; a **source** is one part of it
//! that sends data (the website, the iOS app, a backend service, a database …). On every
//! stored row the project is the `site` column and the source is the `origin` column:
//! both hold the *slug*, which is what filters and SQL read. A project's and a source's
//! identity is its UUID (`id`): that is what the API, keys, exports and the audit log
//! use; the name is a label that can be changed at any time, and the slug is fixed once
//! rows carry it (an import into another server may give it a new one).
//!
//! An ingest key belongs to one source, and so decides project and source of everything
//! sent with it. The records live in `meta_projects` and `meta_sources`, created here on
//! demand, and are held in memory: the ingest path never touches the database for them.

use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::audit::Entry;
use crate::auth::{self, KeyInfo, Scope as KeyScope, Who};
use crate::db::{run, Db};
use crate::filter::Expr;
use crate::ingest::{Row, Val, EVENTS, LOGS, METRICS, REQUESTS, SPANS};
use crate::schema::{Dataset, Ms, DATASETS};
use anyhow::{anyhow, bail, Result};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use parking_lot::RwLock;
use serde_json::{json, Value as J};
use std::collections::HashSet;
use std::sync::Arc;

pub const DDL: &str = "CREATE TABLE IF NOT EXISTS meta_projects (id VARCHAR, slug VARCHAR, name VARCHAR, created_at BIGINT, updated_at BIGINT, removed_at BIGINT);
CREATE TABLE IF NOT EXISTS meta_sources (id VARCHAR, project_id VARCHAR, slug VARCHAR, name VARCHAR, kind VARCHAR, domains VARCHAR, created_at BIGINT, updated_at BIGINT, removed_at BIGINT);";

/// What a source is. The value is a label for people (and picks the setup instructions).
pub const KINDS: [&str; 5] = ["website", "mobile_app", "backend_service", "database", "other"];

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub created_at: Ms,
    pub updated_at: Ms,
    /// 0 = active. A removed project accepts no data (its keys are refused); its rows stay.
    pub removed_at: Ms,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: String,
    pub project_id: String,
    pub slug: String,
    pub name: String,
    pub kind: String,
    /// Page hosts a website's beacons may come from (`example.com`, `*.example.com`). Empty = any.
    pub domains: Vec<String>,
    pub created_at: Ms,
    pub updated_at: Ms,
    pub removed_at: Ms,
}

/// A version-4 UUID.
pub fn uuid() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = auth::hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn is_uuid(s: &str) -> bool {
    s.len() == 36 && s.bytes().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() })
}

/// A slug from a name: lower-case letters, digits, `-`, `_`, `.`; at most 64 bytes.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(64).collect()
}

/// Is this usable as the stored value of `site` / `origin`? (What older senders stored is
/// taken as it is; this is the rule for new ones.)
pub fn valid_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b'.'))
}

fn guess_kind(origin: &str, ds: usize) -> &'static str {
    match origin {
        "web" | "website" => "website",
        "ios" | "android" | "mobile" | "app" => "mobile_app",
        "db" | "database" | "postgres" | "mysql" => "database",
        _ if ds == EVENTS && origin != "server" => "other",
        _ => "backend_service",
    }
}

#[derive(Default)]
struct Inner {
    projects: Vec<Project>,
    sources: Vec<Source>,
    /// (project slug, source slug) pairs that have a record: the ingest path's fast check
    known: HashSet<(String, String)>,
}

impl Inner {
    fn reindex(&mut self) {
        self.known = self.sources.iter().filter_map(|s| self.projects.iter().find(|p| p.id == s.project_id).map(|p| (p.slug.clone(), s.slug.clone()))).collect();
        // a project without sources is known too
        self.known.extend(self.projects.iter().map(|p| (p.slug.clone(), String::new())));
    }
}

pub struct Registry {
    db: Arc<Db>,
    inner: RwLock<Inner>,
    write: parking_lot::Mutex<()>,
}

fn z(v: Ms) -> J {
    if v == 0 { J::Null } else { json!(v) }
}

impl Project {
    pub fn json(&self) -> J {
        json!({"id": self.id, "slug": self.slug, "name": self.name, "created_at": self.created_at, "updated_at": self.updated_at, "removed_at": z(self.removed_at)})
    }
}

fn read_all(conn: &duckdb::Connection) -> Result<(Vec<Project>, Vec<Source>)> {
    let projects = run(conn, "SELECT id, slug, name, created_at, updated_at, removed_at FROM meta_projects ORDER BY created_at, slug")?
        .rows
        .iter()
        .map(|r| Project { id: r[0].key(), slug: r[1].key(), name: r[2].key(), created_at: r[3].as_i64().unwrap_or(0), updated_at: r[4].as_i64().unwrap_or(0), removed_at: r[5].as_i64().unwrap_or(0) })
        .collect();
    let sources = run(conn, "SELECT id, project_id, slug, name, kind, domains, created_at, updated_at, removed_at FROM meta_sources ORDER BY created_at, slug")?
        .rows
        .iter()
        .map(|r| Source { id: r[0].key(), project_id: r[1].key(), slug: r[2].key(), name: r[3].key(), kind: r[4].key(), domains: serde_json::from_str(&r[5].key()).unwrap_or_default(), created_at: r[6].as_i64().unwrap_or(0), updated_at: r[7].as_i64().unwrap_or(0), removed_at: r[8].as_i64().unwrap_or(0) })
        .collect();
    Ok((projects, sources))
}

pub fn put_project(conn: &duckdb::Connection, p: &Project) -> Result<()> {
    conn.execute("DELETE FROM meta_projects WHERE id = ?", [&p.id])?;
    conn.execute("INSERT INTO meta_projects VALUES (?, ?, ?, ?, ?, ?)", duckdb::params![p.id, p.slug, p.name, p.created_at, p.updated_at, p.removed_at])?;
    Ok(())
}

pub fn put_source(conn: &duckdb::Connection, s: &Source) -> Result<()> {
    conn.execute("DELETE FROM meta_sources WHERE id = ?", [&s.id])?;
    conn.execute("INSERT INTO meta_sources VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)", duckdb::params![s.id, s.project_id, s.slug, s.name, s.kind, serde_json::to_string(&s.domains)?, s.created_at, s.updated_at, s.removed_at])?;
    Ok(())
}

/// One-time step on a database that has rows from before projects and sources existed
/// (`meta_kv.projects_v` is not set). Nothing is deleted:
///
/// * the new `origin` column of old rows is filled from what the row already says about
///   its sender — `platform` for events and sessions, `service` for requests, logs and
///   metrics — so old data can be filtered and split by source like new data;
/// * every distinct `site` becomes a project, every (site, origin) pair a source;
/// * requests, logs, metrics and checks had no `site` before: when the database has
///   exactly one project they are filed under it (the server's own `featherstat` metrics
///   excepted); with several projects they stay without one and show under "All projects".
fn adopt_existing(conn: &duckdb::Connection) -> Result<()> {
    let done = run(conn, "SELECT v FROM meta_kv WHERE k = 'projects_v'")?.rows.first().map(|r| r[0].key()).unwrap_or_default();
    if done == "1" {
        return Ok(());
    }
    let has = |sql: &str| run(conn, sql).map(|t| !t.rows.is_empty()).unwrap_or(false);
    let t0 = std::time::Instant::now();
    let now = now_ms();
    // (looked up before the transaction: a statement that fails inside one aborts it)
    let registered: Vec<String> = if has("SELECT 1 FROM information_schema.tables WHERE table_name = 'meta_sites'") { run(conn, "SELECT id FROM meta_sites ORDER BY 1")?.rows.iter().map(|r| r[0].key()).collect() } else { Vec::new() };
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<(usize, usize, i64)> {
        let mut filled = 0i64;
        for (table, from) in [("events", "platform"), ("sessions", "platform"), ("requests", "service"), ("logs", "service"), ("metrics", "service")] {
            if has(&format!("SELECT 1 FROM {table} WHERE origin IS NULL LIMIT 1")) {
                filled += conn.execute(&format!("UPDATE {table} SET origin = coalesce({from}, '') WHERE origin IS NULL"), [])? as i64;
            }
        }
        let (mut projects, mut sources) = read_all(conn)?;
        let mut slugs: Vec<String> = run(conn, "SELECT DISTINCT site FROM events WHERE coalesce(site, '') <> '' UNION SELECT DISTINCT site FROM sessions WHERE coalesce(site, '') <> '' ORDER BY 1")?.rows.iter().map(|r| r[0].key()).collect();
        // sites that were registered (allowed domains, quotas) are projects even without rows
        for id in &registered {
            if !slugs.contains(id) {
                slugs.push(id.clone());
            }
        }
        let mut made = 0;
        for slug in &slugs {
            if !projects.iter().any(|p| &p.slug == slug) {
                let p = Project { id: uuid(), slug: slug.clone(), name: slug.clone(), created_at: now + made as Ms, updated_at: now, removed_at: 0 };
                put_project(conn, &p)?;
                projects.push(p);
                made += 1;
            }
        }
        if let [only] = projects.as_slice() {
            let site = crate::db::quote(&only.slug);
            for table in ["requests", "logs", "metrics"] {
                if has(&format!("SELECT 1 FROM {table} WHERE site IS NULL AND coalesce(service, '') <> 'featherstat' LIMIT 1")) {
                    conn.execute(&format!("UPDATE {table} SET site = {site} WHERE site IS NULL AND coalesce(service, '') <> 'featherstat'"), [])?;
                }
            }
            if has("SELECT 1 FROM checks WHERE site IS NULL LIMIT 1") {
                conn.execute(&format!("UPDATE checks SET site = {site} WHERE site IS NULL"), [])?;
            }
        }
        let mut made_sources = 0;
        for (ds, table) in [(EVENTS, "events"), (REQUESTS, "requests"), (LOGS, "logs"), (METRICS, "metrics")] {
            for r in &run(conn, &format!("SELECT DISTINCT site, origin FROM {table} WHERE coalesce(site, '') <> '' AND coalesce(origin, '') <> '' ORDER BY 1, 2"))?.rows {
                let (site, origin) = (r[0].key(), r[1].key());
                let Some(p) = projects.iter().find(|p| p.slug == site) else { continue };
                if !sources.iter().any(|s| s.project_id == p.id && s.slug == origin) {
                    let s = Source { id: uuid(), project_id: p.id.clone(), slug: origin.clone(), name: origin.clone(), kind: guess_kind(&origin, ds).into(), domains: Vec::new(), created_at: now + made_sources as Ms, updated_at: now, removed_at: 0 };
                    put_source(conn, &s)?;
                    sources.push(s);
                    made_sources += 1;
                }
            }
        }
        conn.execute_batch("DELETE FROM meta_kv WHERE k = 'projects_v'; INSERT INTO meta_kv VALUES ('projects_v', '1');")?;
        Ok((made, made_sources, filled))
    })();
    match res {
        Ok((p, s, filled)) => {
            conn.execute_batch("COMMIT;")?;
            if p + s > 0 || filled > 0 {
                tracing::info!("projects: this database is from before projects and sources. {p} project(s) and {s} source(s) were made from the site / platform / service values it holds; {filled} stored rows got their source filled in ({:.1}s). Nothing was deleted.", t0.elapsed().as_secs_f64());
            }
            Ok(())
        }
        Err(e) => {
            conn.execute_batch("ROLLBACK;").ok();
            Err(e)
        }
    }
}

impl Registry {
    pub fn open(db: &Arc<Db>) -> Result<Registry> {
        let conn = db.connect()?;
        conn.execute_batch(DDL)?;
        adopt_existing(&conn)?;
        let (projects, sources) = read_all(&conn)?;
        let mut inner = Inner { projects, sources, known: HashSet::new() };
        inner.reindex();
        Ok(Registry { db: db.clone(), inner: RwLock::new(inner), write: parking_lot::Mutex::new(()) })
    }

    /// Another node of the cluster changed the tables.
    pub fn reload(&self) -> Result<()> {
        let _w = self.write.lock();
        let (projects, sources) = read_all(&self.db.connect()?)?;
        let mut inner = Inner { projects, sources, known: HashSet::new() };
        inner.reindex();
        *self.inner.write() = inner;
        Ok(())
    }

    fn tx<T>(&self, f: impl FnOnce(&duckdb::Connection) -> Result<T>) -> Result<T> {
        let conn = self.db.connect()?;
        let _g = self.db.gate.read();
        f(&conn)
    }

    // ---- reading

    pub fn projects(&self, with_removed: bool) -> Vec<Project> {
        self.inner.read().projects.iter().filter(|p| with_removed || p.removed_at == 0).cloned().collect()
    }
    /// By UUID or slug (a removed project is found too: its data can still be read).
    pub fn project(&self, id_or_slug: &str) -> Option<Project> {
        let inner = self.inner.read();
        inner.projects.iter().find(|p| p.id == id_or_slug).or_else(|| inner.projects.iter().filter(|p| p.slug == id_or_slug).min_by_key(|p| p.removed_at != 0)).cloned()
    }
    pub fn sources(&self, project_id: &str, with_removed: bool) -> Vec<Source> {
        self.inner.read().sources.iter().filter(|s| s.project_id == project_id && (with_removed || s.removed_at == 0)).cloned().collect()
    }
    pub fn source(&self, id: &str) -> Option<Source> {
        self.inner.read().sources.iter().find(|s| s.id == id).cloned()
    }
    /// A source of one project by UUID or slug.
    pub fn source_in(&self, project_id: &str, id_or_slug: &str) -> Option<Source> {
        let inner = self.inner.read();
        inner.sources.iter().find(|s| s.project_id == project_id && (s.id == id_or_slug || s.slug == id_or_slug)).cloned()
    }

    /// Where a key that belongs to a source files its rows. Err = the refusal.
    pub fn route(&self, source_id: &str) -> Result<(String, String, Vec<String>), &'static str> {
        let inner = self.inner.read();
        let s = inner.sources.iter().find(|s| s.id == source_id).ok_or("this key's source does not exist any more")?;
        let p = inner.projects.iter().find(|p| p.id == s.project_id).ok_or("this key's project does not exist any more")?;
        if s.removed_at != 0 {
            return Err("this key's source was removed: it accepts no data");
        }
        if p.removed_at != 0 {
            return Err("this key's project was removed: it accepts no data");
        }
        Ok((p.slug.clone(), s.slug.clone(), s.domains.clone()))
    }

    /// Rows are arriving for this project and source from a sender without a source key
    /// (FEATHERSTAT_INGEST_TOKEN, an older key, demo mode): make sure both have
    /// a record, so they show in the lists. One hash lookup when they do.
    pub fn observe(&self, site: &str, origin: &str, ds: usize) {
        if site.is_empty() {
            return;
        }
        {
            let inner = self.inner.read();
            if inner.known.contains(&(site.to_string(), origin.to_string())) {
                return;
            }
        }
        let _w = self.write.lock();
        let now = now_ms();
        let mut inner = self.inner.write();
        let res = (|| -> Result<()> {
            let pid = match inner.projects.iter().filter(|p| p.slug == site).min_by_key(|p| p.removed_at != 0) {
                Some(p) => p.id.clone(),
                None => {
                    let p = Project { id: uuid(), slug: site.to_string(), name: site.to_string(), created_at: now, updated_at: now, removed_at: 0 };
                    self.tx(|c| put_project(c, &p))?;
                    tracing::info!("projects: new project '{site}' (first data for it arrived)");
                    inner.projects.push(p.clone());
                    p.id
                }
            };
            if !origin.is_empty() && !inner.sources.iter().any(|s| s.project_id == pid && s.slug == origin) {
                let s = Source { id: uuid(), project_id: pid, slug: origin.to_string(), name: origin.to_string(), kind: guess_kind(origin, ds).into(), domains: Vec::new(), created_at: now, updated_at: now, removed_at: 0 };
                self.tx(|c| put_source(c, &s))?;
                inner.sources.push(s);
            }
            Ok(())
        })();
        if let Err(e) = res {
            tracing::warn!("projects: could not record project '{site}' / source '{origin}': {e:#}");
        }
        inner.reindex();
        // (also when it failed: do not try again for every row)
        inner.known.insert((site.to_string(), origin.to_string()));
    }

    // ---- changes

    pub fn create_project(&self, name: &str, slug: Option<&str>) -> Result<Project> {
        let _w = self.write.lock();
        let name: String = name.trim().chars().take(80).collect();
        let slug = match slug.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => slugify(&name),
        };
        if name.is_empty() && slug.is_empty() {
            bail!("Give the project a name.");
        }
        if !valid_slug(&slug) {
            bail!("The project's short name (slug) is 1–64 of: lower-case letters, digits, '-', '_' and '.'.");
        }
        if self.inner.read().projects.iter().any(|p| p.slug == slug) {
            bail!("There is already a project '{slug}'.");
        }
        let now = now_ms();
        let p = Project { id: uuid(), slug: slug.clone(), name: if name.is_empty() { slug } else { name }, created_at: now, updated_at: now, removed_at: 0 };
        self.tx(|c| put_project(c, &p))?;
        let mut inner = self.inner.write();
        inner.projects.push(p.clone());
        inner.reindex();
        Ok(p)
    }

    /// Rename (the label only: the slug is what stored rows say) and remove / restore.
    pub fn update_project(&self, id: &str, name: Option<&str>, removed: Option<bool>) -> Result<Project> {
        let _w = self.write.lock();
        let mut p = self.inner.read().projects.iter().find(|p| p.id == id).cloned().ok_or_else(|| anyhow!("no such project"))?;
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            p.name = n.chars().take(80).collect();
        }
        let now = now_ms();
        match removed {
            Some(true) if p.removed_at == 0 => p.removed_at = now,
            Some(false) => {
                if self.inner.read().projects.iter().any(|o| o.id != p.id && o.slug == p.slug && o.removed_at == 0) {
                    bail!("Another project is called '{}' now.", p.slug);
                }
                p.removed_at = 0
            }
            _ => {}
        }
        p.updated_at = now;
        self.tx(|c| put_project(c, &p))?;
        let mut inner = self.inner.write();
        if let Some(x) = inner.projects.iter_mut().find(|x| x.id == p.id) {
            *x = p.clone();
        }
        inner.reindex();
        Ok(p)
    }

    pub fn create_source(&self, project_id: &str, name: &str, slug: Option<&str>, kind: &str, domains: &[String]) -> Result<Source> {
        let _w = self.write.lock();
        let p = self.inner.read().projects.iter().find(|p| p.id == project_id).cloned().ok_or_else(|| anyhow!("no such project"))?;
        if p.removed_at != 0 {
            bail!("This project was removed. Restore it first.");
        }
        let name: String = name.trim().chars().take(80).collect();
        let slug = match slug.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => slugify(&name),
        };
        if !valid_slug(&slug) {
            bail!("The source's short name (slug) is 1–64 of: lower-case letters, digits, '-', '_' and '.'. Give a name or a slug.");
        }
        let kind = if kind.trim().is_empty() { "other" } else { kind.trim() };
        if !KINDS.contains(&kind) {
            bail!("The type is one of: {}.", KINDS.join(", "));
        }
        if self.inner.read().sources.iter().any(|s| s.project_id == p.id && s.slug == slug) {
            bail!("The project '{}' already has a source '{slug}'.", p.slug);
        }
        let now = now_ms();
        let s = Source { id: uuid(), project_id: p.id.clone(), slug: slug.clone(), name: if name.is_empty() { slug } else { name }, kind: kind.into(), domains: clean_domains(domains), created_at: now, updated_at: now, removed_at: 0 };
        self.tx(|c| put_source(c, &s))?;
        let mut inner = self.inner.write();
        inner.sources.push(s.clone());
        inner.reindex();
        Ok(s)
    }

    pub fn update_source(&self, id: &str, name: Option<&str>, kind: Option<&str>, domains: Option<&[String]>, removed: Option<bool>) -> Result<Source> {
        let _w = self.write.lock();
        let mut s = self.inner.read().sources.iter().find(|s| s.id == id).cloned().ok_or_else(|| anyhow!("no such source"))?;
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            s.name = n.chars().take(80).collect();
        }
        if let Some(k) = kind.map(str::trim).filter(|k| !k.is_empty()) {
            if !KINDS.contains(&k) {
                bail!("The type is one of: {}.", KINDS.join(", "));
            }
            s.kind = k.into();
        }
        if let Some(d) = domains {
            s.domains = clean_domains(d);
        }
        let now = now_ms();
        match removed {
            Some(true) if s.removed_at == 0 => s.removed_at = now,
            Some(false) => s.removed_at = 0,
            _ => {}
        }
        s.updated_at = now;
        self.tx(|c| put_source(c, &s))?;
        let mut inner = self.inner.write();
        if let Some(x) = inner.sources.iter_mut().find(|x| x.id == s.id) {
            *x = s.clone();
        }
        Ok(s)
    }
}

fn clean_domains(d: &[String]) -> Vec<String> {
    let mut out: Vec<String> = d.iter().map(|x| crate::protect::norm_domain(x)).filter(|x| !x.is_empty()).collect();
    out.dedup();
    out.truncate(50);
    out
}

// ------------------------------------------------------------- stamping rows

/// Put project and source on a row that is about to be stored. `site` is the project the
/// key decides (or, for a sender without a source key, the one the row names); `origin`
/// the key's source. Without one the row's source is what it says about its sender:
/// `platform` for events, `service` for the rest.
pub fn stamp(ds: usize, row: &mut Row, site: Option<&str>, origin: Option<&str>) {
    let d = &DATASETS[ds];
    let (si, oi) = crate::schema::scope_cols(d);
    if row.v.len() < d.fields.len() {
        row.v.resize(d.fields.len(), Val::S(String::new()));
    }
    if let (Some(i), Some(site)) = (si, site) {
        row.v[i] = Val::S(site.to_string());
    }
    if let Some(i) = oi {
        let o = match origin {
            Some(o) => o.to_string(),
            None if !row.s(i).is_empty() => return,
            None => match ds {
                EVENTS => row.s(crate::ingest::ev::PLATFORM).to_string(),
                REQUESTS | LOGS | SPANS => row.s(0).to_string(),
                METRICS => row.s(2).to_string(),
                _ => String::new(),
            },
        };
        row.v[i] = Val::S(o);
    }
}

impl App {
    /// Stamp rows from an ingest request with the key's project and source, and make sure
    /// project and source are on record. `named` = the project a row names itself (only
    /// believed when the key decides none).
    pub fn stamp_rows(&self, ds: usize, rows: &mut [Row], key: &KeyInfo, named: Option<&str>) {
        let site = key.site.as_deref().or(named);
        for r in rows.iter_mut() {
            stamp(ds, r, site, key.origin.as_deref());
        }
        if key.origin.is_none() {
            // (a source key's project and source exist by definition)
            let (si, oi) = crate::schema::scope_cols(&DATASETS[ds]);
            if let Some(si) = si {
                for r in rows.iter() {
                    self.projects.observe(r.s(si), oi.map(|i| r.s(i)).unwrap_or(""), ds);
                }
            }
        }
    }
}

// --------------------------------------------------------------------- scope

/// The project (and source) a reading request is limited to: `?project=<uuid or slug>`
/// and `?source=<uuid or slug>` on the URL of any query-type route. None = all projects.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scope {
    /// the project's slug: what rows hold in `site`
    pub project: Option<String>,
    /// the source's slug: what rows hold in `origin`
    pub source: Option<String>,
}

impl Scope {
    pub fn resolve(app: &App, project: Option<&str>, source: Option<&str>) -> Result<Scope, ApiError> {
        let bad = |m: String| ApiError(StatusCode::BAD_REQUEST, m);
        let project = project.map(str::trim).filter(|p| !p.is_empty() && *p != "*");
        let source = source.map(str::trim).filter(|s| !s.is_empty() && *s != "*");
        let mut p = match project {
            Some(x) => Some(app.projects.project(x).ok_or_else(|| bad(format!("no such project: {x}")))?),
            None => None,
        };
        let s = match (source, &p) {
            (None, _) => None,
            (Some(x), Some(p)) => Some(app.projects.source_in(&p.id, x).ok_or_else(|| bad(format!("the project '{}' has no source '{x}'", p.slug)))?),
            (Some(x), None) => {
                // a source's UUID says which project it is
                let s = app.projects.source(x).ok_or_else(|| bad("a source is named by its UUID, or by its slug together with ?project=".to_string()))?;
                p = app.projects.project(&s.project_id);
                Some(s)
            }
        };
        Ok(Scope { project: p.map(|p| p.slug), source: s.map(|s| s.slug) })
    }

    pub fn is_all(&self) -> bool {
        self.project.is_none() && self.source.is_none()
    }

    /// The scope as a filter on one dataset. (Uptime checks belong to a project, not to a
    /// source: a source scope does not narrow them.)
    pub fn expr(&self, ds: &Dataset) -> Expr {
        let mut v = Vec::new();
        if let (Some(p), true) = (&self.project, ds.field("site").is_some()) {
            v.push(Expr::In("site".into(), vec![p.clone()]));
        }
        if let (Some(s), true) = (&self.source, ds.field("origin").is_some()) {
            v.push(Expr::In("origin".into(), vec![s.clone()]));
        }
        match v.len() {
            0 => Expr::True,
            1 => v.pop().unwrap(),
            _ => Expr::And(v),
        }
    }

    /// The scope as SQL on one dataset's raw table (`TRUE` when there is none).
    pub fn sql(&self, ds: &Dataset) -> String {
        self.expr(ds).sql(ds).unwrap_or_else(|_| "TRUE".into())
    }

    /// A filter text with the scope added to it.
    pub fn with(&self, ds: &Dataset, filter: Option<&str>) -> String {
        let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let mut out = match filter.map(str::trim).filter(|f| !f.is_empty()) {
            Some(f) if !self.is_all() => format!("({f})"),
            Some(f) => f.to_string(),
            None => String::new(),
        };
        if let (Some(p), true) = (&self.project, ds.field("site").is_some()) {
            out += &format!(" site:{}", q(p));
        }
        if let (Some(s), true) = (&self.source, ds.field("origin").is_some()) {
            out += &format!(" origin:{}", q(s));
        }
        out.trim().to_string()
    }
}

fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    let raw = query?.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)?;
    // percent-decoding (slugs and UUIDs rarely need it; older site names may)
    let b = raw.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Scope {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut axum::http::request::Parts, _: &S) -> Result<Self, Self::Rejection> {
        let app = parts.extensions.get::<crate::auth::TheApp>().map(|o| o.0.clone()).ok_or_else(|| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "no server state".into()))?;
        let q = parts.uri.query();
        Scope::resolve(&app, query_param(q, "project").as_deref(), query_param(q, "source").as_deref())
    }
}

// ---------------------------------------------------------------------- HTTP

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/projects", get(list).post(create))
        .route("/api/projects/{id}", get(one).put(update).delete(remove))
        .route("/api/projects/{id}/restore", post(restore))
        .route("/api/projects/{id}/sources", get(sources).post(source_create))
        .route("/api/sources/{id}", get(source_one).put(source_update).delete(source_remove))
        .route("/api/sources/{id}/restore", post(source_restore))
        .route("/api/sources/{id}/keys", get(source_keys).post(source_key_create))
        .route("/api/sources/{id}/keys/{key}", delete(source_key_revoke))
        .route("/api/sources/{id}/rotate-key", post(source_rotate))
}

fn err(status: StatusCode, msg: impl Into<String>) -> ApiError {
    ApiError(status, msg.into())
}

fn log(app: &App, who: &Who, action: &str, target: &str, detail: J) {
    let (actor, kind) = who.principal.as_ref().map(|p| (p.actor(), p.kind.name())).unwrap_or(("".into(), "anonymous"));
    app.audit.add(Entry::new(&actor, kind, action, target, &who.ip, detail));
}

fn by(who: &Who) -> String {
    who.principal.as_ref().map(|p| if p.email.is_empty() { p.actor() } else { p.email.clone() }).unwrap_or_default()
}

pub fn base_url() -> String {
    crate::notify::settings().public_url.clone().unwrap_or_else(|| "https://YOUR-FEATHERSTAT-HOST".into())
}

/// How a source is connected, with `key` where the key goes (`{KEY}` in a template).
pub fn snippet(project: &str, s: &Source, key: &str) -> String {
    let base = base_url();
    match s.kind.as_str() {
        "website" => format!("<script defer src=\"{base}/t.js\" data-site=\"{project}\" data-key=\"{key}\"></script>"),
        "backend_service" | "database" => format!("# OpenTelemetry (logs, metrics, traces)\nOTEL_EXPORTER_OTLP_ENDPOINT={base}\nOTEL_EXPORTER_OTLP_HEADERS=\"Authorization=Bearer {key}\"\n\n# or JSON\ncurl -X POST {base}/api/ingest/logs -H 'Authorization: Bearer {key}' -H 'Content-Type: application/json' -d '[{{\"level\":\"info\",\"message\":\"hello\"}}]'"),
        _ => format!("curl -X POST {base}/api/ingest/events -H 'Authorization: Bearer {key}' -H 'Content-Type: application/json' -d '[{{\"name\":\"app_open\",\"visitor\":\"device-id\"}}]'"),
    }
}

fn source_json(app: &App, s: &Source) -> J {
    let project = app.projects.project(&s.project_id).map(|p| p.slug).unwrap_or_default();
    let keys: Vec<Arc<auth::ApiKey>> = app.auth.keys().into_iter().filter(|k| k.source.as_deref() == Some(s.id.as_str()) && k.active()).collect();
    json!({
        "id": s.id, "project_id": s.project_id, "project": project, "slug": s.slug, "name": s.name, "type": s.kind, "domains": s.domains,
        "created_at": s.created_at, "updated_at": s.updated_at, "removed_at": z(s.removed_at),
        // never a key: its first characters, to tell keys apart, and the snippet with a placeholder
        "active_keys": keys.len(), "key_prefixes": keys.iter().map(|k| k.prefix.clone()).collect::<Vec<_>>(),
        "last_used": keys.iter().map(|k| k.last_used.load(std::sync::atomic::Ordering::Relaxed)).max().filter(|v| *v > 0),
        "snippet_template": snippet(&project, s, "{KEY}"),
    })
}

fn project_json(app: &App, p: &Project, with_removed: bool) -> J {
    let mut j = p.json();
    j["sources"] = json!(app.projects.sources(&p.id, with_removed).iter().map(|s| source_json(app, s)).collect::<Vec<_>>());
    j
}

fn find(app: &App, id: &str) -> Result<Project, ApiError> {
    app.projects.project(id).ok_or_else(|| err(StatusCode::NOT_FOUND, "No such project."))
}
fn find_source(app: &App, id: &str) -> Result<Source, ApiError> {
    app.projects.source(id).ok_or_else(|| err(StatusCode::NOT_FOUND, "No such source."))
}

#[derive(serde::Deserialize)]
struct ListQ {
    removed: Option<String>,
}

fn flag(v: &Option<String>) -> bool {
    matches!(v.as_deref(), Some("1") | Some("true"))
}

/// `GET /api/projects[?removed=1]`: every project with its sources.
async fn list(St(app): St, axum::extract::Query(q): axum::extract::Query<ListQ>) -> Res {
    let all = flag(&q.removed);
    Ok(Json(json!({"projects": app.projects.projects(all).iter().map(|p| project_json(&app, p, all)).collect::<Vec<_>>(), "source_types": KINDS, "public_url": crate::notify::settings().public_url, "url_placeholder": "https://YOUR-FEATHERSTAT-HOST", "key_placeholder": "{KEY}"})))
}

async fn one(St(app): St, Path(id): Path<String>) -> Res {
    Ok(Json(project_json(&app, &find(&app, &id)?, true)))
}

/// `POST /api/projects` `{"name","slug"}`
async fn create(St(app): St, Extension(who): Extension<Who>, Json(body): Json<J>) -> Res {
    let (a, name, slug) = (app.clone(), body["name"].as_str().unwrap_or("").to_string(), body["slug"].as_str().map(str::to_string));
    let p = blocking(move || a.projects.create_project(&name, slug.as_deref())).await?;
    log(&app, &who, "project.create", &p.id, json!({"slug": p.slug, "name": p.name}));
    Ok(Json(project_json(&app, &p, false)))
}

/// `PUT /api/projects/{id}` `{"name"}`: the label. The slug stays: stored rows say it.
async fn update(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>, Json(body): Json<J>) -> Res {
    let p = find(&app, &id)?;
    if body.get("slug").and_then(|v| v.as_str()).map(|s| s != p.slug).unwrap_or(false) {
        return Err(err(StatusCode::BAD_REQUEST, "A project's slug cannot be changed: it is what its stored rows say. Change the name; or export the project and import it under another slug."));
    }
    let (a, name) = (app.clone(), body["name"].as_str().map(str::to_string));
    let p = blocking(move || a.projects.update_project(&p.id, name.as_deref(), None)).await?;
    log(&app, &who, "project.update", &p.id, json!({"slug": p.slug, "name": p.name}));
    Ok(Json(project_json(&app, &p, true)))
}

async fn set_removed(app: Arc<App>, who: Who, id: String, removed: bool) -> Res {
    let p = find(&app, &id)?;
    let a = app.clone();
    let p = blocking(move || a.projects.update_project(&p.id, None, Some(removed))).await?;
    log(&app, &who, if removed { "project.remove" } else { "project.restore" }, &p.id, json!({"slug": p.slug, "name": p.name}));
    Ok(Json(project_json(&app, &p, true)))
}

/// `DELETE /api/projects/{id}`: the project stops accepting data (every key of its sources
/// is refused) and leaves the lists. Its rows are not deleted and can still be read.
async fn remove(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    set_removed(app, who, id, true).await
}
async fn restore(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    set_removed(app, who, id, false).await
}

async fn sources(St(app): St, Path(id): Path<String>, axum::extract::Query(q): axum::extract::Query<ListQ>) -> Res {
    let p = find(&app, &id)?;
    Ok(Json(json!({"project": p.json(), "sources": app.projects.sources(&p.id, flag(&q.removed)).iter().map(|s| source_json(&app, s)).collect::<Vec<_>>(), "source_types": KINDS})))
}

/// A source with its first key: the one place besides rotation where a key is shown.
pub fn new_source(app: &App, project_id: &str, name: &str, slug: Option<&str>, kind: &str, domains: &[String], by: &str) -> Result<J> {
    let s = app.projects.create_source(project_id, name, slug, kind, domains)?;
    let project = app.projects.project(project_id).map(|p| p.slug).unwrap_or_default();
    let (token, key) = app.auth.create_key(&format!("{project}/{}", s.slug), KeyScope::Ingest, Some(&project), Some(&s.id), by)?;
    let mut kj = key.json();
    kj["token"] = json!(token);
    Ok(json!({"source": source_json(app, &s), "key": kj, "snippet": snippet(&project, &s, &token)}))
}

fn domains_of(body: &J) -> Option<Vec<String>> {
    body.get("domains").and_then(|d| d.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
}

/// `POST /api/projects/{id}/sources` `{"name","slug","type","domains"}` → the source,
/// its first ingest key (`key.token`, this one time) and the snippet with that key.
async fn source_create(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>, Json(body): Json<J>) -> Res {
    let p = find(&app, &id)?;
    let (a, who_by) = (app.clone(), by(&who));
    let out = blocking(move || new_source(&a, &p.id, body["name"].as_str().unwrap_or(""), body["slug"].as_str(), body["type"].as_str().unwrap_or(""), &domains_of(&body).unwrap_or_default(), &who_by)).await?;
    log(&app, &who, "source.create", out["source"]["id"].as_str().unwrap_or(""), json!({"project": out["source"]["project"], "slug": out["source"]["slug"], "type": out["source"]["type"], "key": out["key"]["id"]}));
    Ok(Json(out))
}

async fn source_one(St(app): St, Path(id): Path<String>) -> Res {
    Ok(Json(source_json(&app, &find_source(&app, &id)?)))
}

/// `PUT /api/sources/{id}` `{"name","type","domains"}`
async fn source_update(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>, Json(body): Json<J>) -> Res {
    let s = find_source(&app, &id)?;
    if body.get("slug").and_then(|v| v.as_str()).map(|x| x != s.slug).unwrap_or(false) {
        return Err(err(StatusCode::BAD_REQUEST, "A source's slug cannot be changed: it is what its stored rows say. Change the name."));
    }
    let a = app.clone();
    let s = blocking(move || a.projects.update_source(&s.id, body["name"].as_str(), body["type"].as_str(), domains_of(&body).as_deref(), None)).await?;
    log(&app, &who, "source.update", &s.id, json!({"slug": s.slug, "name": s.name, "type": s.kind}));
    Ok(Json(source_json(&app, &s)))
}

async fn source_set_removed(app: Arc<App>, who: Who, id: String, removed: bool) -> Res {
    let s = find_source(&app, &id)?;
    let a = app.clone();
    let s = blocking(move || a.projects.update_source(&s.id, None, None, None, Some(removed))).await?;
    log(&app, &who, if removed { "source.remove" } else { "source.restore" }, &s.id, json!({"slug": s.slug}));
    Ok(Json(source_json(&app, &s)))
}

/// `DELETE /api/sources/{id}`: its keys are refused from now on; its rows stay.
async fn source_remove(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    source_set_removed(app, who, id, true).await
}
async fn source_restore(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    source_set_removed(app, who, id, false).await
}

/// `GET /api/sources/{id}/keys`: the source's keys (never their tokens) and the snippet template.
async fn source_keys(St(app): St, Path(id): Path<String>) -> Res {
    let s = find_source(&app, &id)?;
    let project = app.projects.project(&s.project_id).map(|p| p.slug).unwrap_or_default();
    let keys: Vec<J> = app.auth.keys().iter().filter(|k| k.source.as_deref() == Some(s.id.as_str())).map(|k| k.json()).collect();
    Ok(Json(json!({"source": source_json(&app, &s), "keys": keys, "snippet_template": snippet(&project, &s, "{KEY}")})))
}

fn add_key(app: &App, s: &Source, name: &str, by: &str) -> Result<J> {
    let project = app.projects.project(&s.project_id).map(|p| p.slug).unwrap_or_default();
    let name = if name.trim().is_empty() { format!("{project}/{}", s.slug) } else { name.trim().to_string() };
    let (token, key) = app.auth.create_key(&name, KeyScope::Ingest, Some(&project), Some(&s.id), by)?;
    let mut j = key.json();
    j["token"] = json!(token);
    j["snippet"] = json!(snippet(&project, s, &token));
    Ok(j)
}

/// `POST /api/sources/{id}/keys` `{"name"}` → a further key (`token` and `snippet` this one time).
async fn source_key_create(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>, body: Option<Json<J>>) -> Res {
    let s = find_source(&app, &id)?;
    if s.removed_at != 0 {
        return Err(err(StatusCode::CONFLICT, "This source was removed. Restore it first."));
    }
    let name = body.as_ref().and_then(|b| b.0["name"].as_str()).unwrap_or("").to_string();
    let (a, who_by) = (app.clone(), by(&who));
    let j = blocking(move || add_key(&a, &s, &name, &who_by)).await?;
    log(&app, &who, "key.create", j["id"].as_str().unwrap_or(""), json!({"name": j["name"], "scope": "ingest", "source": id}));
    Ok(Json(j))
}

/// `DELETE /api/sources/{id}/keys/{key}`
async fn source_key_revoke(St(app): St, Extension(who): Extension<Who>, Path((id, key)): Path<(String, String)>) -> Res {
    if !app.auth.keys().iter().any(|k| k.id == key && k.source.as_deref() == Some(id.as_str())) {
        return Err(err(StatusCode::NOT_FOUND, "No such key."));
    }
    let a = app.clone();
    let k = blocking(move || a.auth.revoke_key(&key)).await?;
    log(&app, &who, "key.revoke", &k.id, json!({"name": k.name, "scope": "ingest", "source": id}));
    Ok(Json(k.json()))
}

/// `POST /api/sources/{id}/rotate-key`: a new key, and every key the source had is revoked.
async fn source_rotate(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    let s = find_source(&app, &id)?;
    if s.removed_at != 0 {
        return Err(err(StatusCode::CONFLICT, "This source was removed. Restore it first."));
    }
    let (a, who_by) = (app.clone(), by(&who));
    let j = blocking(move || rotate(&a, &s, &who_by)).await?;
    log(&app, &who, "key.rotate", j["id"].as_str().unwrap_or(""), json!({"source": id, "revoked": j["revoked"]}));
    Ok(Json(j))
}

pub fn rotate(app: &App, s: &Source, by: &str) -> Result<J> {
    let old: Vec<String> = app.auth.keys().iter().filter(|k| k.source.as_deref() == Some(s.id.as_str()) && k.active()).map(|k| k.id.clone()).collect();
    let mut j = add_key(app, s, "", by)?;
    for id in &old {
        app.auth.revoke_key(id)?;
    }
    j["revoked"] = json!(old);
    Ok(j)
}

// ----------------------------------------------------------------------- CLI

#[derive(clap::Subcommand)]
pub enum ProjectCmd {
    /// Create a project
    Add {
        #[arg(long)]
        name: String,
        /// The short name stored on its rows (default: from the name)
        #[arg(long)]
        slug: Option<String>,
    },
    /// List projects with their sources
    List,
    /// Change a project's name (its slug stays: stored rows say it)
    Rename {
        /// UUID or slug
        project: String,
        #[arg(long)]
        name: String,
    },
    /// Stop accepting data for a project (its keys are refused). Its rows are not deleted
    Remove { project: String },
    /// Accept data for a removed project again
    Restore { project: String },
    /// File stored requests, logs, metrics and uptime checks that have no project under
    /// this one (rows from before projects existed, or from senders that name none).
    /// Stop the server first
    Adopt {
        project: String,
        /// Only rows of this service (repeat for more). Without it: every row without a
        /// project, except the server's own `featherstat` metrics
        #[arg(long = "service")]
        services: Vec<String>,
        /// Say how many rows it would be, change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Write everything that belongs to one project into a directory (docs/PROJECTS.md). Stop the server first
    Export {
        project: String,
        /// The directory to create
        #[arg(long)]
        out: String,
    },
    /// Take a project that was exported from another Featherstat. Stop the server first
    Import {
        /// The directory `project export` wrote
        path: String,
        /// Store it under this slug (needed when the slug is taken here)
        #[arg(long = "as")]
        as_slug: Option<String>,
    },
}

#[derive(clap::Subcommand)]
pub enum SourceCmd {
    /// Add a source to a project and print its ingest key (shown this one time)
    Add {
        #[arg(long)]
        project: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        slug: Option<String>,
        /// website, mobile_app, backend_service, database or other
        #[arg(long = "type", default_value = "other")]
        kind: String,
        /// For a website: a page host its beacons may come from (repeat for more)
        #[arg(long = "domain")]
        domains: Vec<String>,
    },
    /// List sources
    List {
        #[arg(long)]
        project: Option<String>,
    },
    /// Stop accepting data from a source (its keys are refused). Its rows are not deleted
    Remove {
        #[arg(long)]
        project: String,
        /// UUID or slug
        source: String,
    },
    /// Replace a source's ingest key(s) with a new one, printed this one time
    RotateKey {
        #[arg(long)]
        project: String,
        source: String,
    },
}

fn note(app: &App, action: &str, target: &str, detail: J) -> Result<()> {
    crate::audit::write_now(&app.db.connect()?, Entry::new("cli", "cli", action, target, "", detail))
}

pub fn project_cli(app: &App, cmd: &ProjectCmd) -> Result<()> {
    let find = |x: &str| app.projects.project(x).ok_or_else(|| anyhow!("there is no project '{x}' (see: featherstat project list)"));
    match cmd {
        ProjectCmd::List => {
            let all = app.projects.projects(true);
            if all.is_empty() {
                println!("no projects yet");
            }
            for p in all {
                println!("{}  {:<24} {}{}", p.id, p.slug, p.name, if p.removed_at != 0 { "  [removed]" } else { "" });
                for s in app.projects.sources(&p.id, true) {
                    println!("    {}  {:<20} {:<16} {}{}", s.id, s.slug, s.kind, s.name, if s.removed_at != 0 { "  [removed]" } else { "" });
                }
            }
        }
        ProjectCmd::Add { name, slug } => {
            let p = app.projects.create_project(name, slug.as_deref())?;
            note(app, "project.create", &p.id, json!({"slug": p.slug, "name": p.name}))?;
            println!("created project {} ({})\nadd a source to get an ingest key: featherstat source add --project {} --name web --type website", p.slug, p.id, p.slug);
        }
        ProjectCmd::Rename { project, name } => {
            let p = app.projects.update_project(&find(project)?.id, Some(name), None)?;
            note(app, "project.update", &p.id, json!({"slug": p.slug, "name": p.name}))?;
            println!("{} is now called \"{}\"", p.slug, p.name);
        }
        ProjectCmd::Remove { project } | ProjectCmd::Restore { project } => {
            let off = matches!(cmd, ProjectCmd::Remove { .. });
            let p = app.projects.update_project(&find(project)?.id, None, Some(off))?;
            note(app, if off { "project.remove" } else { "project.restore" }, &p.id, json!({"slug": p.slug}))?;
            if off {
                println!("{} accepts no data any more (its keys are refused). Its rows were not deleted: the privacy and retention tools do that.", p.slug);
            } else {
                println!("{} accepts data again", p.slug);
            }
        }
        ProjectCmd::Export { .. } | ProjectCmd::Import { .. } | ProjectCmd::Adopt { .. } => unreachable!("handled by transfer::cli"),
    }
    Ok(())
}

pub fn source_cli(app: &App, cmd: &SourceCmd) -> Result<()> {
    let find = |x: &str| app.projects.project(x).ok_or_else(|| anyhow!("there is no project '{x}' (see: featherstat project list)"));
    let find_source = |p: &Project, x: &str| app.projects.source_in(&p.id, x).ok_or_else(|| anyhow!("the project '{}' has no source '{x}' (see: featherstat source list)", p.slug));
    match cmd {
        SourceCmd::List { project } => {
            let ps = match project {
                Some(x) => vec![find(x)?],
                None => app.projects.projects(true),
            };
            for p in ps {
                for s in app.projects.sources(&p.id, true) {
                    let keys = app.auth.keys().iter().filter(|k| k.source.as_deref() == Some(s.id.as_str()) && k.active()).map(|k| format!("{}…", k.prefix)).collect::<Vec<_>>().join(" ");
                    println!("{:<20} {:<20} {:<16} {}  {}{}", p.slug, s.slug, s.kind, s.id, keys, if s.removed_at != 0 { "  [removed]" } else { "" });
                }
            }
        }
        SourceCmd::Add { project, name, slug, kind, domains } => {
            let p = find(project)?;
            let j = new_source(app, &p.id, name, slug.as_deref(), kind, domains, "cli")?;
            note(app, "source.create", j["source"]["id"].as_str().unwrap_or(""), json!({"project": p.slug, "slug": j["source"]["slug"], "type": j["source"]["type"]}))?;
            println!("created source {}/{} ({})\ningest key (shown this one time): {}\n\n{}", p.slug, j["source"]["slug"].as_str().unwrap_or(""), j["source"]["id"].as_str().unwrap_or(""), j["key"]["token"].as_str().unwrap_or(""), j["snippet"].as_str().unwrap_or(""));
        }
        SourceCmd::Remove { project, source } => {
            let p = find(project)?;
            let s = app.projects.update_source(&find_source(&p, source)?.id, None, None, None, Some(true))?;
            note(app, "source.remove", &s.id, json!({"project": p.slug, "slug": s.slug}))?;
            println!("{}/{} accepts no data any more (its keys are refused). Its rows were not deleted.", p.slug, s.slug);
        }
        SourceCmd::RotateKey { project, source } => {
            let p = find(project)?;
            let s = find_source(&p, source)?;
            let j = rotate(app, &s, "cli")?;
            note(app, "key.rotate", j["id"].as_str().unwrap_or(""), json!({"project": p.slug, "source": s.slug, "revoked": j["revoked"]}))?;
            println!("new ingest key of {}/{} (shown this one time): {}\nrevoked {} older key(s)", p.slug, s.slug, j["token"].as_str().unwrap_or(""), j["revoked"].as_array().map(|a| a.len()).unwrap_or(0));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_slugs() {
        let u = uuid();
        assert!(is_uuid(&u) && &u[14..15] == "4" && uuid() != u, "{u}");
        assert!(!is_uuid("acme") && !is_uuid(&u[1..]));
        assert_eq!(slugify("  Acme Admin / v2 "), "acme-admin-v2");
        assert!(valid_slug("admin-service") && valid_slug("db.main_1") && !valid_slug("") && !valid_slug("Web") && !valid_slug("a b"));
        assert_eq!(query_param(Some("a=1&project=plot%20map&source=web"), "project").as_deref(), Some("plot map"));
        assert_eq!(query_param(Some("project=x"), "source"), None);
    }

    #[test]
    fn projects_sources_and_scope() {
        let app = crate::ingest::test_app();
        let p = app.projects.create_project("Acme", None).unwrap();
        assert!(is_uuid(&p.id) && p.slug == "acme");
        assert!(app.projects.create_project("acme", None).is_err(), "slugs are unique");
        assert!(app.projects.create_project("x", Some("Bad Slug")).is_err());
        let web = app.projects.create_source(&p.id, "Web", None, "website", &["https://www.Acme.example/".into()]).unwrap();
        assert_eq!((web.slug.as_str(), web.domains.clone()), ("web", vec!["acme.example".to_string()]));
        assert!(app.projects.create_source(&p.id, "web", None, "website", &[]).is_err());
        assert!(app.projects.create_source(&p.id, "x", None, "spaceship", &[]).is_err());
        let api = app.projects.create_source(&p.id, "admin-service", None, "backend_service", &[]).unwrap();
        assert_eq!(app.projects.route(&api.id).unwrap().0, "acme");
        // by UUID or by slug
        assert_eq!(app.projects.project("acme").unwrap().id, p.id);
        assert_eq!(app.projects.project(&p.id).unwrap().slug, "acme");
        let sc = Scope::resolve(&app, Some(&p.id), Some("web")).unwrap();
        assert_eq!(sc, Scope { project: Some("acme".into()), source: Some("web".into()) });
        assert_eq!(Scope::resolve(&app, None, Some(&api.id)).unwrap(), Scope { project: Some("acme".into()), source: Some("admin-service".into()) });
        assert!(Scope::resolve(&app, Some("nope"), None).is_err() && Scope::resolve(&app, Some("acme"), Some("nope")).is_err() && Scope::resolve(&app, None, Some("web")).is_err());
        assert!(Scope::resolve(&app, None, None).unwrap().is_all());
        let ev = crate::schema::dataset("events").unwrap();
        assert_eq!(sc.sql(ev), "(site = 'acme' AND origin = 'web')");
        assert_eq!(sc.with(ev, Some("name:pageview OR name:signup")), "(name:pageview OR name:signup) site:\"acme\" origin:\"web\"");
        assert_eq!(crate::filter::parse(&sc.with(ev, Some("name:pageview OR name:signup"))).unwrap().sql(ev).unwrap(), "((name = 'pageview' OR name = 'signup') AND site = 'acme' AND origin = 'web')");
        // checks belong to a project, not to a source
        assert_eq!(sc.sql(crate::schema::dataset("checks").unwrap()), "site = 'acme'");
        // removing stops the keys; nothing else
        app.projects.update_source(&api.id, None, None, None, Some(true)).unwrap();
        assert!(app.projects.route(&api.id).is_err() && app.projects.route(&web.id).is_ok());
        app.projects.update_project(&p.id, Some("Acme (old)"), Some(true)).unwrap();
        assert!(app.projects.route(&web.id).is_err());
        assert!(app.projects.projects(false).is_empty() && app.projects.projects(true)[0].name == "Acme (old)");
        assert!(Scope::resolve(&app, Some("acme"), None).is_ok(), "a removed project's data can still be read");
        // senders without a source key put their project and source on record
        app.projects.observe("legacy-site", "ios", EVENTS);
        app.projects.observe("legacy-site", "ios", EVENTS);
        let l = app.projects.project("legacy-site").unwrap();
        assert_eq!(app.projects.sources(&l.id, false).iter().map(|s| (s.slug.clone(), s.kind.clone())).collect::<Vec<_>>(), vec![("ios".to_string(), "mobile_app".to_string())]);
        // a restart reads the same records
        let again = Registry::open(&app.db).unwrap();
        assert_eq!(again.projects(true).len(), 2);
        assert_eq!(again.source(&web.id).unwrap(), app.projects.source(&web.id).unwrap());
    }

    #[test]
    fn rows_get_project_and_source() {
        let app = crate::ingest::test_app();
        let key = |site: Option<&str>, origin: Option<&str>| KeyInfo { id: "k".into(), name: "k".into(), scope: KeyScope::Ingest, site: site.map(String::from), origin: origin.map(String::from), domains: Vec::new() };
        let mut ev = vec![app.event_from_server(&json!({"name": "open", "site": "shop", "platform": "ios", "visitor": "v"}), 1000).unwrap()];
        app.stamp_rows(EVENTS, &mut ev, &key(None, None), None);
        assert_eq!((ev[0].s(0), ev[0].s(crate::ingest::ev::ORIGIN)), ("shop", "ios"), "without a source key the platform is the source");
        app.stamp_rows(EVENTS, &mut ev, &key(Some("acme"), Some("android")), None);
        assert_eq!((ev[0].s(0), ev[0].s(crate::ingest::ev::ORIGIN)), ("acme", "android"), "a source key decides both");
        let mut rq = vec![App::request_row(&json!({"service": "api", "route": "/x", "status": 200}), 1000).unwrap()];
        app.stamp_rows(REQUESTS, &mut rq, &key(None, None), Some("shop"));
        assert_eq!((rq[0].s(9), rq[0].s(10)), ("shop", "api"));
        app.stamp_rows(REQUESTS, &mut rq, &key(Some("acme"), Some("admin-service")), Some("shop"));
        assert_eq!((rq[0].s(9), rq[0].s(10)), ("acme", "admin-service"), "the row cannot name another project");
        let shop = app.projects.project("shop").unwrap();
        assert_eq!(app.projects.sources(&shop.id, false).iter().map(|s| s.slug.clone()).collect::<Vec<_>>(), vec!["ios", "api"]);
    }
}
