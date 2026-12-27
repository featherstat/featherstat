//! Moving a project to another Featherstat: `featherstat project export` and
//! `featherstat project import` (docs/PROJECTS.md, "Moving a project to another server").
//!
//! An export is a directory in an open format — one Parquet file per dataset with the
//! project's rows, `meta.json` with its records (sources, ingest key hashes, pinned
//! dashboards, alert rules, monitors, ingest rules, insights settings) and
//! `manifest.json` (format version, the project's and sources' UUIDs, row counts, time
//! ranges and the SHA-256 of every file). Nothing of another project and no account is
//! in it. The visitor-hash salt is not in it either.
//!
//! Both commands run with the server stopped. The server's own database connections
//! cannot read or write files (`db::harden`), on purpose; these commands open the file
//! with a connection of their own, which no HTTP request can reach.

use crate::app::{now_ms, App, Config};
use crate::audit::{self, Entry};
use crate::db::{quote, run};
use crate::ingest::Writer;
use crate::projects::{self, ProjectCmd};
use crate::schema::{Ms, DATASETS};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value as J};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const FORMAT: &str = "featherstat-project-export";
pub const FORMAT_VERSION: i64 = 1;

fn sha256_file(path: &Path) -> Result<(String, u64)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).with_context(|| format!("{} is missing", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        h.update(&buf[..k]);
        n += k as u64;
    }
    Ok((crate::auth::hex(&h.finalize()), n))
}

/// The stored tables (event properties are a view over events: they travel inside them).
fn tables() -> Vec<(usize, &'static str)> {
    DATASETS.iter().enumerate().filter(|(_, d)| d.view_sql.is_none()).map(|(i, d)| (i, d.name)).collect()
}

/// Open the database as the server would (bringing a file of an older version up to
/// date), put whatever the journal still holds into it, and close it again: afterwards
/// the file alone is the whole truth.
fn settle(cfg: &Config) -> Result<Arc<App>> {
    let mut cfg = cfg.clone();
    cfg.demo = false;
    let app = Arc::new(App::new(cfg).map_err(|e| {
        let text = format!("{e:#}");
        if text.to_lowercase().contains("lock") { anyhow!("the database is in use: stop the server first (export and import work on the file itself).\n\n{text}") } else { e }
    })?);
    let mut w = Writer::new(app.clone())?;
    w.recover()?;
    if app.db.kv_get(crate::ingest::REBUILD_PENDING).as_deref() == Some("1") {
        tracing::info!("the rollups of this database are not up to date (a rebuild is pending): rebuilding first");
        w.rebuild()?;
    }
    drop(w);
    Ok(app)
}

fn docs(conn: &duckdb::Connection, table: &str) -> Vec<(String, J)> {
    run(conn, &format!("SELECT id, doc FROM {table}")).map(|t| t.rows.iter().filter_map(|r| serde_json::from_str::<J>(&r[1].key()).ok().map(|d| (r[0].key(), d))).collect()).unwrap_or_default()
}

pub fn export(cfg: &Config, project: &str, out: &str) -> Result<J> {
    let dir = PathBuf::from(out);
    if dir.exists() && std::fs::read_dir(&dir).map(|mut d| d.next().is_some()).unwrap_or(true) {
        bail!("{} exists already and is not empty: name a new directory", dir.display());
    }
    let app = settle(cfg)?;
    let p = app.projects.project(project).ok_or_else(|| anyhow!("there is no project '{project}' (see: featherstat project list)"))?;
    let sources = app.projects.sources(&p.id, true);
    let keys: Vec<J> = app
        .auth
        .keys()
        .iter()
        .filter(|k| k.source.as_ref().map(|s| sources.iter().any(|x| &x.id == s)).unwrap_or(false) || (k.source.is_none() && k.scope == crate::auth::Scope::Ingest && k.site.as_deref() == Some(p.slug.as_str())))
        .map(|k| json!({"id": k.id, "name": k.name, "scope": k.scope.name(), "source": k.source, "hash": crate::auth::hex(&k.hash), "prefix": k.prefix, "created_at": k.created_at, "created_by": k.created_by,
                        "last_used": k.last_used.load(std::sync::atomic::Ordering::Relaxed), "revoked_at": k.revoked_at.load(std::sync::atomic::Ordering::Relaxed)}))
        .collect();
    let (off_min, db_path) = (app.cfg.tz_offset_min, app.cfg.db_path.clone());
    drop(app);

    std::fs::create_dir_all(&dir)?;
    let conn = duckdb::Connection::open(&db_path)?;
    let site = quote(&p.slug);
    let mut datasets = serde_json::Map::new();
    let mut files = serde_json::Map::new();
    for (_, name) in tables() {
        let file = format!("{name}.parquet");
        let path = dir.join(&file);
        conn.execute_batch(&format!("COPY (SELECT * FROM {name} WHERE site = {site} ORDER BY ts) TO {} (FORMAT parquet, COMPRESSION zstd)", quote(&path.display().to_string()))).with_context(|| format!("writing {file}"))?;
        let t = run(&conn, &format!("SELECT count(*), min(ts), max(ts) FROM {name} WHERE site = {site}"))?;
        let written = run(&conn, &format!("SELECT count(*) FROM read_parquet({})", quote(&path.display().to_string())))?.rows[0][0].as_i64().unwrap_or(-1);
        let rows = t.rows[0][0].as_i64().unwrap_or(0);
        if written != rows {
            bail!("{file} has {written} rows, the table has {rows}: the export is not complete");
        }
        let (sha, bytes) = sha256_file(&path)?;
        datasets.insert(name.to_string(), json!({"rows": rows, "min_ts": t.rows[0][1].json(), "max_ts": t.rows[0][2].json(), "file": file}));
        files.insert(file, json!({"bytes": bytes, "sha256": sha}));
    }
    let props = run(&conn, &format!("SELECT count(*) FROM event_props WHERE site = {site}")).map(|t| t.rows[0][0].as_i64().unwrap_or(0)).unwrap_or(0);
    datasets.insert("event_props".into(), json!({"rows": props, "file": null, "note": "derived from events.props when the events are imported"}));
    let pinned = |d: &J| d["project"].as_str() == Some(p.id.as_str());
    let meta = json!({
        "project": p.json(),
        "sources": sources.iter().map(|s| json!({"id": s.id, "slug": s.slug, "name": s.name, "type": s.kind, "domains": s.domains, "created_at": s.created_at, "updated_at": s.updated_at, "removed_at": s.removed_at})).collect::<Vec<_>>(),
        "keys": keys,
        "dashboards": docs(&conn, "meta_dashboards").into_iter().filter(|(_, d)| pinned(d)).map(|(_, d)| d).collect::<Vec<_>>(),
        "alert_rules": docs(&conn, "meta_alert_rules").into_iter().filter(|(_, d)| pinned(d)).map(|(_, d)| d).collect::<Vec<_>>(),
        "monitors": docs(&conn, "meta_monitors").into_iter().filter(|(_, d)| pinned(d)).map(|(_, d)| d).collect::<Vec<_>>(),
        "ingest_rules": docs(&conn, "meta_sites").into_iter().find(|(id, _)| *id == p.slug).map(|(_, d)| d),
        "insights_settings": run(&conn, "SELECT v FROM meta_kv WHERE k = 'insights_settings'").ok().and_then(|t| t.rows.first().and_then(|r| serde_json::from_str::<J>(&r[0].key()).ok())),
    });
    drop(conn);
    std::fs::write(dir.join("meta.json"), serde_json::to_vec_pretty(&meta)?)?;
    let (sha, bytes) = sha256_file(&dir.join("meta.json"))?;
    files.insert("meta.json".into(), json!({"bytes": bytes, "sha256": sha}));
    let manifest = json!({
        "format": FORMAT, "format_version": FORMAT_VERSION, "featherstat_version": env!("CARGO_PKG_VERSION"), "exported_at": now_ms(),
        "project": {"id": p.id, "slug": p.slug, "name": p.name},
        "sources": sources.iter().map(|s| json!({"id": s.id, "slug": s.slug, "type": s.kind})).collect::<Vec<_>>(),
        "home_tz_offset_min": off_min,
        "datasets": datasets,
        "counts": {"keys": meta["keys"].as_array().map(|a| a.len()), "dashboards": meta["dashboards"].as_array().map(|a| a.len()), "alert_rules": meta["alert_rules"].as_array().map(|a| a.len()), "monitors": meta["monitors"].as_array().map(|a| a.len())},
        "files": files,
        "contains": {"accounts": false, "other_projects": false, "visitor_salt": false, "ingest_key_hashes": true},
    });
    std::fs::write(dir.join("manifest.json"), serde_json::to_vec_pretty(&manifest)?)?;
    Ok(manifest)
}

/// Read and check an export: the manifest, and every file's size and SHA-256.
fn read_export(dir: &Path) -> Result<(J, J)> {
    let refuse = |why: String| anyhow!("{} is not a usable project export: {why}. Nothing was imported.", dir.display());
    let manifest: J = serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).map_err(|e| refuse(format!("manifest.json cannot be read ({e})")))?).map_err(|e| refuse(format!("manifest.json is not valid JSON ({e})")))?;
    if manifest["format"] != FORMAT {
        return Err(refuse("manifest.json does not say it is one".into()));
    }
    match manifest["format_version"].as_i64() {
        Some(v) if v == FORMAT_VERSION => {}
        Some(v) if v > FORMAT_VERSION => return Err(refuse(format!("it has format version {v}, this Featherstat ({}) reads version {FORMAT_VERSION}: upgrade first", env!("CARGO_PKG_VERSION")))),
        _ => return Err(refuse("its format version is missing".into())),
    }
    if !projects::is_uuid(manifest["project"]["id"].as_str().unwrap_or("")) || manifest["project"]["slug"].as_str().unwrap_or("").is_empty() {
        return Err(refuse("the project's UUID or slug is missing".into()));
    }
    let files = manifest["files"].as_object().ok_or_else(|| refuse("the list of files is missing".into()))?;
    let mut need: Vec<String> = vec!["meta.json".into()];
    need.extend(manifest["datasets"].as_object().into_iter().flatten().filter_map(|(_, d)| d["file"].as_str().map(str::to_string)));
    for name in &need {
        if name.contains('/') || name.contains("..") {
            return Err(refuse(format!("the file name '{name}' is not allowed")));
        }
        let want = files.get(name).ok_or_else(|| refuse(format!("{name} has no checksum in the manifest")))?;
        let (sha, bytes) = sha256_file(&dir.join(name)).map_err(|e| refuse(format!("{e:#}")))?;
        if Some(bytes) != want["bytes"].as_u64() || Some(sha.as_str()) != want["sha256"].as_str() {
            return Err(refuse(format!("{name} is not the file that was exported (its size or checksum differs: truncated or changed)")));
        }
    }
    let meta: J = serde_json::from_slice(&std::fs::read(dir.join("meta.json"))?).map_err(|e| refuse(format!("meta.json is not valid JSON ({e})")))?;
    if meta["project"]["id"] != manifest["project"]["id"] {
        return Err(refuse("meta.json is about another project than the manifest".into()));
    }
    Ok((manifest, meta))
}

pub fn import(cfg: &Config, path: &str, as_slug: Option<&str>) -> Result<J> {
    let dir = PathBuf::from(path);
    let (manifest, meta) = read_export(&dir)?;
    let (pid, old_slug) = (manifest["project"]["id"].as_str().unwrap_or("").to_string(), manifest["project"]["slug"].as_str().unwrap_or("").to_string());
    let app = settle(cfg)?;
    if let Some(p) = app.projects.project(&pid) {
        bail!("this server already has the project {pid} ('{}'): the same project is not imported twice. Nothing was imported.", p.slug);
    }
    let slug = match as_slug.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => old_slug.clone(),
    };
    if as_slug.is_some() && !projects::valid_slug(&slug) {
        bail!("--as: a slug is 1–64 of: lower-case letters, digits, '-', '_' and '.'. Nothing was imported.");
    }
    if app.projects.projects(true).iter().any(|p| p.slug == slug) {
        bail!("this server already has a project called '{slug}' (another one). Give the imported project another slug: featherstat project import {path} --as <new-slug>  : its rows are stored under the new slug. Nothing was imported.");
    }
    // rows that already say this slug would be mixed into the project
    let stray: i64 = tables().iter().map(|(_, t)| app.db.read(&format!("SELECT count(*) FROM {t} WHERE site = {}", quote(&slug))).map(|t| t.rows[0][0].as_i64().unwrap_or(0)).unwrap_or(0)).sum();
    if stray > 0 {
        bail!("this server already stores {stray} rows under '{slug}' (without a project record). Import under another slug: --as <new-slug>. Nothing was imported.");
    }
    for s in meta["sources"].as_array().into_iter().flatten() {
        if app.projects.source(s["id"].as_str().unwrap_or("")).is_some() {
            bail!("this server already has the source {} of that project. Nothing was imported.", s["id"]);
        }
    }
    let have_keys: Vec<String> = app.auth.keys().iter().map(|k| crate::auth::hex(&k.hash)).collect();
    let cfg2 = app.cfg.clone();
    drop(app);

    let conn = duckdb::Connection::open(&cfg2.db_path)?;
    conn.execute_batch(crate::projects::DDL)?;
    conn.execute_batch("CREATE TABLE IF NOT EXISTS meta_alert_rules (id VARCHAR, doc VARCHAR); CREATE TABLE IF NOT EXISTS meta_sites (id VARCHAR, doc VARCHAR);")?;
    crate::auth::store::ensure(&conn)?;
    let now = now_ms();
    let mut spans: Vec<(usize, Ms, Ms)> = Vec::new();
    let mut report = serde_json::Map::new();
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<()> {
        for (ds_idx, name) in tables() {
            let d = &manifest["datasets"][name];
            let Some(file) = d["file"].as_str() else { continue };
            let want = d["rows"].as_i64().unwrap_or(0);
            let f = quote(&dir.join(file).display().to_string());
            // only columns this version stores (a newer export may have more; an older one fewer: those stay NULL)
            let cols: Vec<String> = run(&conn, &format!("SELECT name FROM parquet_schema({f})"))?.rows.iter().map(|r| r[0].key()).collect();
            let ds = &DATASETS[ds_idx];
            let take: Vec<String> = ds.columns().iter().filter(|c| cols.iter().any(|x| x == *c)).map(|c| if *c == "site" { format!("{} AS site", quote(&slug)) } else { c.to_string() }).collect();
            if !take.iter().any(|c| c == "ts") || !cols.iter().any(|c| c == "site") {
                bail!("{file} is not a table of {name} rows");
            }
            let n = conn.execute(&format!("INSERT INTO {name} BY NAME SELECT {} FROM read_parquet({f})", take.join(", ")), []).with_context(|| format!("reading {file}"))? as i64;
            if n != want {
                bail!("{file} holds {n} rows, the manifest says {want}");
            }
            if n > 0 {
                let (lo, hi) = (d["min_ts"].as_i64().unwrap_or(0), d["max_ts"].as_i64().unwrap_or(0));
                spans.push((ds_idx, lo, hi));
                if name == "events" {
                    spans.push((crate::ingest::EVENT_PROPS, lo, hi));
                }
            }
            report.insert(name.to_string(), json!(n));
        }
        let p = &meta["project"];
        conn.execute("INSERT INTO meta_projects VALUES (?, ?, ?, ?, ?, 0)", duckdb::params![pid, slug, p["name"].as_str().unwrap_or(&slug), p["created_at"].as_i64().unwrap_or(now), now])?;
        for s in meta["sources"].as_array().into_iter().flatten() {
            conn.execute(
                "INSERT INTO meta_sources VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                duckdb::params![s["id"].as_str().unwrap_or(""), pid, s["slug"].as_str().unwrap_or(""), s["name"].as_str().unwrap_or(""), s["type"].as_str().unwrap_or("other"), s["domains"].to_string(), s["created_at"].as_i64().unwrap_or(now), now, s["removed_at"].as_i64().unwrap_or(0)],
            )?;
        }
        let mut keys = 0;
        for k in meta["keys"].as_array().into_iter().flatten() {
            let hash = k["hash"].as_str().unwrap_or("");
            if hash.len() != 64 || have_keys.iter().any(|h| h == hash) {
                continue;
            }
            // (ingest keys only, whatever the file says: an import never brings a key that can read)
            conn.execute(
                "INSERT INTO meta_auth_keys (id, name, scope, site, hash, prefix, created_at, created_by, last_used, revoked_at, source) VALUES (?, ?, 'ingest', ?, ?, ?, ?, ?, ?, ?, ?)",
                duckdb::params![format!("k{}", crate::auth::hex(&rand::random::<[u8; 6]>())), k["name"].as_str().unwrap_or("imported"), slug, hash, k["prefix"].as_str().unwrap_or(""), k["created_at"].as_i64().unwrap_or(now), k["created_by"].as_str().unwrap_or("import"), k["last_used"].as_i64().unwrap_or(0), k["revoked_at"].as_i64().unwrap_or(0), k["source"].as_str().unwrap_or("")],
            )?;
            keys += 1;
        }
        report.insert("keys".into(), json!(keys));
        for (table, list) in [("meta_dashboards", "dashboards"), ("meta_alert_rules", "alert_rules"), ("meta_monitors", "monitors")] {
            let mut n = 0;
            for d in meta[list].as_array().into_iter().flatten() {
                let mut d = d.clone();
                let mut id = d["id"].as_str().unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                let taken = |id: &str| run(&conn, &format!("SELECT 1 FROM {table} WHERE id = {}", quote(id))).map(|t| !t.rows.is_empty()).unwrap_or(false);
                if taken(&id) {
                    id = format!("{id}-{}", crate::auth::hex(&rand::random::<[u8; 3]>()));
                    d["id"] = json!(id);
                }
                if table == "meta_alert_rules" {
                    // channels are the other server's: the rule arrives without any, and switched off
                    d["channels"] = json!([]);
                    d["enabled"] = json!(false);
                }
                if table == "meta_monitors" && d["notify"].is_object() {
                    d["notify"]["channels"] = json!([]);
                }
                if table == "meta_dashboards" {
                    conn.execute("INSERT INTO meta_dashboards VALUES (?, ?, ?)", duckdb::params![id, d.to_string(), now])?;
                } else {
                    conn.execute(&format!("INSERT INTO {table} VALUES (?, ?)"), duckdb::params![id, d.to_string()])?;
                }
                n += 1;
            }
            report.insert(list.into(), json!(n));
        }
        if let Some(rules) = meta["ingest_rules"].as_object() {
            let mut r = J::Object(rules.clone());
            r["id"] = json!(slug);
            conn.execute("INSERT INTO meta_sites VALUES (?, ?)", duckdb::params![slug, r.to_string()])?;
        }
        if meta["insights_settings"].is_object() && run(&conn, "SELECT 1 FROM meta_kv WHERE k = 'insights_settings'")?.rows.is_empty() {
            conn.execute("INSERT INTO meta_kv VALUES ('insights_settings', ?)", [meta["insights_settings"].to_string()])?;
        }
        // from here until the rollups of the imported days are rebuilt, a start rebuilds everything
        conn.execute_batch(&format!("DELETE FROM meta_kv WHERE k = '{k}'; INSERT INTO meta_kv VALUES ('{k}', '1');", k = crate::ingest::REBUILD_PENDING))?;
        Ok(())
    })();
    if let Err(e) = res {
        conn.execute_batch("ROLLBACK;").ok();
        return Err(anyhow!("{e:#}. Nothing was imported: the database is as it was."));
    }
    conn.execute_batch("COMMIT; CHECKPOINT;")?;
    audit::write_now(&conn, Entry::new("cli", "cli", "project.import", &pid, "", json!({"slug": slug, "exported_as": old_slug, "from": path, "rows": report.clone(), "exported_at": manifest["exported_at"]})))?;
    drop(conn);
    // the rollups of the days that got rows: recounted from the raw rows, so answers are exact
    let app = Arc::new(App::new({
        let mut c = cfg2;
        c.demo = false;
        c
    })?);
    let mut w = Writer::new(app.clone())?;
    w.rebuild_days(&spans)?;
    drop(w);
    Ok(json!({"project": {"id": pid, "slug": slug, "exported_as": old_slug}, "imported": report, "sources": meta["sources"].as_array().map(|a| a.len())}))
}

/// `featherstat project adopt`: rows of requests, logs, metrics and checks that have no
/// project get this one. Their source stays what it is (their service). The rollups of
/// the days concerned are recounted from the raw rows.
pub fn adopt(cfg: &Config, project: &str, services: &[String], dry_run: bool) -> Result<J> {
    let app = settle(cfg)?;
    let p = app.projects.project(project).ok_or_else(|| anyhow!("there is no project '{project}' (see: featherstat project list)"))?;
    let site = quote(&p.slug);
    let which = if services.is_empty() { "coalesce(service, '') <> 'featherstat'".to_string() } else { format!("service IN ({})", services.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", ")) };
    let mut tables: Vec<(usize, &str, String)> = [(crate::ingest::REQUESTS, "requests"), (crate::ingest::LOGS, "logs"), (crate::ingest::METRICS, "metrics"), (crate::ingest::SPANS, "spans")].into_iter().map(|(i, t)| (i, t, format!("coalesce(site, '') = '' AND {which}"))).collect();
    if services.is_empty() {
        tables.push((crate::ingest::CHECKS, "checks", "coalesce(site, '') = ''".to_string()));
    }
    let mut report = serde_json::Map::new();
    let mut spans = Vec::new();
    let mut found: Vec<(usize, String, String)> = Vec::new();
    for (i, t, wh) in &tables {
        let r = app.db.read(&format!("SELECT count(*), min(ts), max(ts) FROM {t} WHERE {wh}"))?;
        let n = r.rows[0][0].as_i64().unwrap_or(0);
        report.insert(t.to_string(), json!(n));
        if n > 0 {
            spans.push((*i, r.rows[0][1].as_i64().unwrap_or(0), r.rows[0][2].as_i64().unwrap_or(0)));
            found.push((*i, t.to_string(), wh.clone()));
        }
    }
    if dry_run || found.is_empty() {
        return Ok(json!({"project": p.slug, "rows": report, "changed": false}));
    }
    let conn = app.db.connect()?;
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<()> {
        for (_, t, wh) in &found {
            conn.execute(&format!("UPDATE {t} SET site = {site} WHERE {wh}"), [])?;
        }
        conn.execute_batch(&format!("DELETE FROM meta_kv WHERE k = '{k}'; INSERT INTO meta_kv VALUES ('{k}', '1');", k = crate::ingest::REBUILD_PENDING))?;
        Ok(())
    })();
    if let Err(e) = res {
        conn.execute_batch("ROLLBACK;").ok();
        return Err(anyhow!("{e:#}. Nothing was changed."));
    }
    conn.execute_batch("COMMIT;")?;
    // their sources (what the rows say their service is) go on record under the project
    for (i, t, _) in &found {
        if *i != crate::ingest::CHECKS {
            for r in &app.db.read(&format!("SELECT DISTINCT origin FROM {t} WHERE site = {site}"))?.rows {
                app.projects.observe(&p.slug, &r[0].key(), *i);
            }
        }
    }
    audit::write_now(&conn, Entry::new("cli", "cli", "project.adopt", &p.id, "", json!({"slug": p.slug, "services": services, "rows": report.clone()})))?;
    drop(conn);
    let mut w = Writer::new(app.clone())?;
    w.rebuild_days(&spans)?;
    Ok(json!({"project": p.slug, "rows": report, "changed": true}))
}

pub fn cli(cfg: Config, cmd: &ProjectCmd) -> Result<()> {
    match cmd {
        ProjectCmd::Adopt { project, services, dry_run } => {
            let r = adopt(&cfg, project, services, *dry_run)?;
            let rows = r["rows"].as_object().map(|m| m.iter().map(|(k, v)| format!("{v} {k}")).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            if *dry_run {
                println!("rows without a project that would be filed under '{}': {rows}", r["project"].as_str().unwrap_or(""));
            } else {
                println!("filed under '{}': {rows}", r["project"].as_str().unwrap_or(""));
            }
        }
        ProjectCmd::Export { project, out } => {
            let m = export(&cfg, project, out)?;
            println!("exported project {} ({}) to {out}", m["project"]["slug"].as_str().unwrap_or(""), m["project"]["id"].as_str().unwrap_or(""));
            for (name, d) in m["datasets"].as_object().into_iter().flatten() {
                println!("  {name:<12} {:>12} rows", d["rows"]);
            }
            println!("  {} source(s), {} ingest key(s) (their hashes: senders keep working when they are pointed at the new server), {} dashboard(s), {} alert rule(s), {} monitor(s)", m["sources"].as_array().map(|a| a.len()).unwrap_or(0), m["counts"]["keys"], m["counts"]["dashboards"], m["counts"]["alert_rules"], m["counts"]["monitors"]);
            println!("not in it: accounts, other projects, the visitor-hash salt (see docs/PROJECTS.md)");
        }
        ProjectCmd::Import { path, as_slug } => {
            let r = import(&cfg, path, as_slug.as_deref())?;
            println!("imported project {} as '{}'", r["project"]["id"].as_str().unwrap_or(""), r["project"]["slug"].as_str().unwrap_or(""));
            for (name, n) in r["imported"].as_object().into_iter().flatten() {
                println!("  {name:<12} {n:>12}");
            }
            println!("alert rules arrive switched off and without channels: choose channels and enable them here.");
        }
        _ => unreachable!(),
    }
    Ok(())
}
