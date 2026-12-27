//! Data subject requests and retention: export everything stored about a user,
//! erase it, and expire raw rows per dataset.
//!
//! Export reads; it runs on a reader connection. Erasure changes raw rows, the
//! rollups built from them, the open sessions in memory and the journal, so it runs
//! on the writer thread between two flushes (`protect::Job::Erase`), the way a backup
//! does. What it does, in order:
//!
//!  1. forgets the user's open sessions and writes out everything accepted so far;
//!  2. deletes the user's rows from `events`, `sessions` and (by attribute) `logs`,
//!     and rebuilds the rollups of every closed day that lost rows, in one transaction;
//!  3. rebuilds the in-progress part (today) of the affected datasets' rollups from
//!     the raw rows that are left, through the normal flush path;
//!  4. closes the journal segment, checkpoints and releases the journal, so no copy
//!     of the erased rows is left there;
//!  5. writes a line to `meta_erasure_log` (who, when, a hash of the id, the counts).
//!
//! Step 3 is several transactions. A marker in `meta_kv` (`erase_pending`) is set
//! before step 2 and cleared after step 3; if the server dies in between, the next
//! start rebuilds all rollups from the raw rows (which are already correct).

use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::db::{quote, V};
use crate::ingest::{Flagger, Writer, ev, EVENTS, EVENT_PROPS, LOGS, NDS, SESSIONS, SPANS};
use crate::protect::Job;
use crate::rollup;
use crate::schema::*;
use crate::scrub::Scrubber;
use ahash::AHashSet;
use anyhow::{anyhow, bail, Result};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value as J};
use std::sync::atomic::Ordering;

/// At most this many rows of one dataset in an export.
const EXPORT_MAX_ROWS: usize = 500_000;

#[derive(Deserialize, Clone, Debug, Default)]
pub struct SubjectReq {
    /// The id the site sent as `uid` / `user_id`. An email address is also looked up
    /// under the `u-<hash>` it is stored as when `scrub.hash_user_id` is on.
    pub user_id: Option<String>,
    /// A visitor id (they are only stable within one day).
    pub visitor_id: Option<J>,
    /// `json` (default) or `ndjson`.
    pub format: Option<String>,
    /// erase: only count what would be deleted
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EraseReq {
    pub subject: Subject,
    pub dry_run: bool,
    pub actor: String,
}

/// Who a request is about, as SQL conditions.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Subject {
    pub user_ids: Vec<String>,
    pub visitor: Option<i64>,
    pub attr_keys: Vec<String>,
    pub id_hash: String,
}

impl Subject {
    pub fn new(app: &App, q: &SubjectReq) -> Result<Subject> {
        let mut user_ids = Vec::new();
        if let Some(u) = q.user_id.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
            if u.len() > 256 {
                bail!("user_id is longer than 256 characters");
            }
            user_ids.push(u.to_string());
            // as it is stored when the id itself is personal data (an email address) …
            let stored = app.protect.scrubber().user_id(u).into_owned();
            // … whether or not hashing is on now: it may have been when the rows arrived
            for alt in [stored, if u.contains('@') { Scrubber::pseudonym(u) } else { u.to_string() }] {
                if !user_ids.contains(&alt) {
                    user_ids.push(alt);
                }
            }
        }
        let visitor = match &q.visitor_id {
            Some(J::String(s)) if !s.trim().is_empty() => Some(s.trim().parse::<i64>().map_err(|_| anyhow!("visitor_id must be a number (as shown in the events table)"))?),
            Some(J::Number(n)) => Some(n.as_i64().ok_or_else(|| anyhow!("visitor_id must be a whole number"))?),
            _ => None,
        };
        if user_ids.is_empty() && visitor.is_none() {
            bail!("give a user_id (or a visitor_id)");
        }
        let basis = format!("{}|{}", user_ids.first().cloned().unwrap_or_default(), visitor.map(|v| v.to_string()).unwrap_or_default());
        Ok(Subject { user_ids, visitor, attr_keys: app.protect.settings().privacy.user_attr_keys.clone(), id_hash: format!("{:032x}", xxhash_rust::xxh3::xxh3_128(basis.as_bytes())) })
    }

    fn id_list(&self) -> String {
        self.user_ids.iter().map(|u| quote(u)).collect::<Vec<_>>().join(", ")
    }

    /// Rows that name the person directly.
    fn direct(&self) -> String {
        let mut parts = Vec::new();
        if !self.user_ids.is_empty() {
            parts.push(format!("user_id IN ({})", self.id_list()));
        }
        if let Some(v) = self.visitor {
            parts.push(format!("visitor_id = {v}"));
        }
        format!("({})", parts.join(" OR "))
    }

    /// The person's visits: sessions that name them, and sessions of events that do.
    fn sessions_sql(&self, extra: &AHashSet<i64>) -> String {
        let mut sql = format!("SELECT session_id FROM sessions WHERE {d} UNION SELECT session_id FROM events WHERE {d} AND session_id <> 0", d = self.direct());
        if !extra.is_empty() {
            sql += &format!(" UNION SELECT unnest([{}])", extra.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", "));
        }
        sql
    }

    fn events_where(&self, sess_table: &str) -> String {
        format!("({} OR session_id IN (SELECT session_id FROM {sess_table}))", self.direct())
    }
    fn sessions_where(&self, sess_table: &str) -> String {
        format!("({} OR session_id IN (SELECT session_id FROM {sess_table}))", self.direct())
    }

    /// Log lines and trace spans whose attributes carry the user id under one of the configured keys.
    fn logs_where(&self) -> Option<String> {
        if self.user_ids.is_empty() || self.attr_keys.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        for k in &self.attr_keys {
            // the key as written, and (for a dotted key) as nested objects
            let mut paths = vec![format!("$.\"{k}\"")];
            if k.contains('.') {
                paths.push(format!("$.{}", k.split('.').map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(".")));
            }
            for p in paths {
                parts.push(format!("json_extract_string(attrs, {}) IN ({})", quote(&p), self.id_list()));
            }
        }
        Some(format!("(attrs IS NOT NULL AND ({}))", parts.join(" OR ")))
    }
}

fn row_json(ds: &Dataset, r: &[V]) -> J {
    let mut m = serde_json::Map::with_capacity(r.len());
    m.insert("ts".into(), r[0].json());
    for (f, v) in ds.fields.iter().zip(&r[1..]) {
        m.insert(
            f.name.to_string(),
            match (f.ty, v) {
                (FType::Json, V::S(s)) => serde_json::from_str(s).unwrap_or(J::Null),
                (FType::Json, _) => J::Null,
                (_, v) => v.json(),
            },
        );
    }
    J::Object(m)
}

fn select(ds: &Dataset) -> String {
    let cols: Vec<String> = ds.fields.iter().map(|f| if f.ty == FType::Id && f.name != "end_ts" { format!("CAST({} AS VARCHAR)", f.name) } else { f.name.to_string() }).collect();
    format!("SELECT ts, {} FROM {}", cols.join(", "), ds.name)
}

/// How long backups keep rows that were erased from the live database.
fn backups_note(app: &App) -> J {
    let b = app.backup.json();
    let files: Vec<std::path::PathBuf> = std::fs::read_dir(&app.backup.dir)
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("featherstat-") && n.ends_with(".duckdb")).unwrap_or(false)).collect())
        .unwrap_or_default();
    let oldest = files.iter().filter_map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok()).filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as Ms).min();
    let rotation = match (b["every_s"].as_u64(), app.backup.keep) {
        (Some(e), k) if k > 0 => format!("a backup is taken every {e} s and the newest {k} are kept, so a backup made before this erasure is deleted about {} hours after it was taken", (e * k as u64).div_ceil(3600)),
        (Some(_), _) => "backups are scheduled and never deleted (FEATHERSTAT_BACKUP_KEEP=0): delete the old ones yourself".to_string(),
        (None, k) if k > 0 => format!("backups are only taken on request; the newest {k} are kept, so older ones go only when new ones are taken"),
        (None, _) => "backups are only taken on request and never deleted: delete the old ones yourself".to_string(),
    };
    json!({"dir": b["dir"], "files": files.len(), "oldest_at": oldest, "keep": app.backup.keep, "every_s": b["every_s"], "note": format!("Backups made before now still contain the erased rows: {rotation}. To be rid of them sooner, delete those files and take a new backup (POST /api/admin/backup).")})
}

// --------------------------------------------------------------------- export

fn export_blocking(app: &App, s: &Subject) -> Result<J> {
    let conn = app.db.connect()?;
    conn.execute_batch(&format!("CREATE OR REPLACE TEMP TABLE _subject_s AS {};", s.sessions_sql(&AHashSet::new())))?;
    let mut data = serde_json::Map::new();
    let mut counts = serde_json::Map::new();
    let mut truncated = Vec::new();
    let mut fetch = |ds_idx: usize, cond: String| -> Result<()> {
        let ds = &DATASETS[ds_idx];
        let t = crate::db::run(&conn, &format!("{} WHERE {cond} ORDER BY ts LIMIT {}", select(ds), EXPORT_MAX_ROWS + 1))?;
        if t.rows.len() > EXPORT_MAX_ROWS {
            truncated.push(ds.name);
        }
        let rows: Vec<J> = t.rows.iter().take(EXPORT_MAX_ROWS).map(|r| row_json(ds, r)).collect();
        counts.insert(ds.name.to_string(), json!(rows.len()));
        data.insert(ds.name.to_string(), J::Array(rows));
        Ok(())
    };
    fetch(EVENTS, s.events_where("_subject_s"))?;
    fetch(SESSIONS, s.sessions_where("_subject_s"))?;
    if let Some(w) = s.logs_where() {
        fetch(LOGS, w.clone())?;
        fetch(SPANS, w)?;
    }
    conn.execute_batch("DROP TABLE IF EXISTS _subject_s;").ok();
    Ok(json!({
        "subject": {"user_id": s.user_ids.first(), "matched_user_ids": s.user_ids, "visitor_id": s.visitor.map(|v| v.to_string()), "log_attribute_keys": s.attr_keys},
        "generated_at": now_ms(),
        "counts": counts,
        "truncated": truncated,
        "data": data,
        "not_included": [
            "Aggregates (rollups): counts and sums per time bucket and dimension, which do not identify a person.",
            "requests, metrics and checks rows: they have no user field.",
            "Log lines and trace spans that mention the person only in free text (a message, a name), or under an attribute key that is not in settings privacy.user_attr_keys.",
            "Events from before the person was identified in a visit other than the ones listed (a visitor id changes every day and is not linked to a user).",
        ],
    }))
}

/// `POST /api/admin/privacy/export` — everything stored about a user, as JSON or NDJSON.
pub async fn export(St(app): St, Json(q): Json<SubjectReq>) -> Result<Response, ApiError> {
    let subject = Subject::new(&app, &q).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    // rows accepted a moment ago are with the writer, and session rows are written every
    // two seconds: let it put them down first
    tokio::time::sleep(std::time::Duration::from_millis(2000 + app.cfg.flush_ms + 150)).await;
    let a = app.clone();
    let out = blocking(move || export_blocking(&a, &subject)).await?;
    if q.format.as_deref() == Some("ndjson") {
        let mut text = String::new();
        let mut head = out.clone();
        head.as_object_mut().unwrap().remove("data");
        text += &json!({"export": head}).to_string();
        text.push('\n');
        for (ds, rows) in out["data"].as_object().into_iter().flatten() {
            for r in rows.as_array().into_iter().flatten() {
                text += &json!({"dataset": ds, "row": r}).to_string();
                text.push('\n');
            }
        }
        return Ok(([(header::CONTENT_TYPE, "application/x-ndjson")], text).into_response());
    }
    Ok(Json(out).into_response())
}

// ---------------------------------------------------------------------- erase

/// Home-aligned day starts of the rows matching `cond`.
fn days_of(w: &Writer, table: &str, cond: &str) -> Result<Vec<Ms>> {
    let day = bucket_expr("ts", DAY, w.app.off);
    let t = crate::db::run(&w.conn, &format!("SELECT DISTINCT {day} FROM {table} WHERE {cond} ORDER BY 1"))?;
    Ok(t.rows.iter().filter_map(|r| r[0].as_i64()).collect())
}

/// Runs of consecutive days as [lo, hi) ranges.
fn runs(days: &[Ms]) -> Vec<(Ms, Ms)> {
    let mut out: Vec<(Ms, Ms)> = Vec::new();
    for &d in days {
        match out.last_mut() {
            Some(last) if last.1 == d => last.1 = d + DAY,
            _ => out.push((d, d + DAY)),
        }
    }
    out
}

/// Erase a data subject. Runs on the writer thread.
pub fn erase(w: &mut Writer, req: &EraseReq) -> Result<J> {
    let app = w.app.clone();
    let s = &req.subject;
    let t0 = std::time::Instant::now();
    let segments_before = app.journal.segments();
    // the person's open visits: not written again; ids kept so their events go too
    let mut mem: AHashSet<i64> = AHashSet::new();
    if !req.dry_run {
        let ids = std::cell::RefCell::new(&mut mem);
        app.sessions.lock().forget(|id, user, visitor| {
            let hit = (!user.is_empty() && s.user_ids.iter().any(|u| u == user)) || s.visitor == Some(visitor);
            if hit {
                ids.borrow_mut().insert(id);
            }
            hit
        });
    }
    // everything accepted so far goes into the database, and late rows into their buckets
    w.last_session_sync = 0;
    w.flush()?;
    w.advance(true)?;
    w.conn.execute_batch(&format!("CREATE OR REPLACE TEMP TABLE _erase_s AS {};", s.sessions_sql(&mem)))?;
    let wm_day = app.wm.read()[L_DAY];
    let (ev_where, se_where, lg_where) = (s.events_where("_erase_s"), s.sessions_where("_erase_s"), s.logs_where());
    let mut plan: Vec<(usize, &str, String, Vec<Ms>, i64)> = Vec::new();
    for (idx, cond) in [(EVENTS, Some(ev_where)), (SESSIONS, Some(se_where)), (LOGS, lg_where.clone()), (SPANS, lg_where)] {
        let Some(cond) = cond else { continue };
        let name = DATASETS[idx].name;
        let n = crate::db::scalar_i64(&w.conn, &format!("SELECT count(*) FROM {name} WHERE {cond}"))?;
        let days = if n > 0 { days_of(w, name, &cond)? } else { Vec::new() };
        plan.push((idx, name, cond, days, n));
    }
    let mut counts = serde_json::Map::new();
    for (_, name, _, _, n) in &plan {
        counts.insert(name.to_string(), json!(n));
    }
    let total: i64 = plan.iter().map(|p| p.4).sum();
    if req.dry_run || total == 0 {
        w.conn.execute_batch("DROP TABLE IF EXISTS _erase_s;").ok();
        if !req.dry_run {
            log(w, req, &counts)?;
        }
        return Ok(json!({"ok": true, "dry_run": req.dry_run, "subject": {"id_hash": s.id_hash, "matched_user_ids": s.user_ids.len()}, "deleted": if req.dry_run { J::Null } else { J::Object(counts.clone()) }, "would_delete": if req.dry_run { J::Object(counts) } else { J::Null }, "ms": t0.elapsed().as_millis() as u64}));
    }
    app.rebuilding.store(true, Ordering::SeqCst);
    let res = erase_rows(w, &plan, wm_day);
    app.rebuilding.store(false, Ordering::SeqCst);
    w.conn.execute_batch("DROP TABLE IF EXISTS _erase_s;").ok();
    let (closed_days, today) = res?;
    // nothing answered before now may be served again
    for (idx, name, _, days, _) in &plan {
        if let Some(first) = days.first() {
            app.cache.invalidate_from(name, *first);
            if *idx == EVENTS {
                app.cache.invalidate_from("event_props", *first);
            }
        }
    }
    app.bump_all();
    // the journal: close the segment, apply what it holds, checkpoint, let go of it
    let rotated = app.journal.rotate(std::time::Duration::from_secs(3));
    w.last_session_sync = 0;
    w.flush()?;
    w.checkpoint();
    let mut segments_after = app.journal.segments();
    for _ in 0..100 {
        if segments_after <= 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        segments_after = app.journal.segments();
    }
    log(w, req, &counts)?;
    tracing::info!("erasure by {}: {} rows deleted, {closed_days} closed days and {} rebuilt, {} ms", req.actor, total, if today { "today" } else { "no part of today" }, t0.elapsed().as_millis());
    Ok(json!({
        "ok": true,
        "dry_run": false,
        "subject": {"id_hash": s.id_hash, "matched_user_ids": s.user_ids.len()},
        "deleted": counts,
        "rollups": {"closed_days_rebuilt": closed_days, "today_rebuilt": today},
        "journal": {"rotated": rotated, "segments_before": segments_before, "segments_after": segments_after, "note": "Journal segments written before the erasure were applied to the database, checkpointed and deleted."},
        "remains": {
            "aggregates": "Rollups for days whose raw rows had already expired (retention) are unchanged: they are counts and sums per time bucket and dimension, not rows about a person. Rollups for days that still had raw rows were rebuilt without the erased rows.",
            "backups": backups_note(&app),
            "elsewhere": "Rows that mention the person only in free text (log messages, event property values) or under a key not in settings privacy.user_attr_keys were not matched. requests, metrics and checks have no user field. Deleted rows leave the database file when DuckDB reuses their blocks (see docs/PRIVACY.md, 'Disk space').",
            "new_data": "Rows that arrive for the same id after this moment are stored as usual: stop sending them at the source.",
        },
        "ms": t0.elapsed().as_millis() as u64,
    }))
}

/// Steps 2 and 3. Returns (closed days rebuilt, whether today's rollups were rebuilt).
fn erase_rows(w: &mut Writer, plan: &[(usize, &str, String, Vec<Ms>, i64)], wm_day: Ms) -> Result<(usize, bool)> {
    let app = w.app.clone();
    let off = app.off;
    app.db.kv_set("erase_pending", "1")?;
    // -- closed days: delete and rebuild in one transaction
    w.conn.execute_batch("BEGIN TRANSACTION;")?;
    let mut closed_days = 0;
    let res = (|| -> Result<()> {
        for (_, name, cond, _, n) in plan {
            if *n > 0 {
                w.conn.execute_batch(&format!("DELETE FROM {name} WHERE {cond};"))?;
            }
        }
        for (idx, _, _, days, _) in plan {
            let closed: Vec<Ms> = days.iter().copied().filter(|d| *d < wm_day).collect();
            closed_days += closed.len();
            for (lo, hi) in runs(&closed) {
                rollup::rebuild_range(&w.conn, &DATASETS[*idx], lo, hi, off)?;
                if *idx == EVENTS {
                    rollup::rebuild_range(&w.conn, &DATASETS[EVENT_PROPS], lo, hi, off)?;
                }
            }
        }
        Ok(())
    })();
    if let Err(e) = res {
        w.conn.execute_batch("ROLLBACK;").ok();
        app.db.kv_set("erase_pending", "0").ok();
        return Err(e);
    }
    w.conn.execute_batch("COMMIT;")?;
    // -- the in-progress part: rebuild it from the rows that are left
    let mut today = false;
    let mut redo = [false; NDS];
    for (idx, _, _, days, _) in plan {
        if days.iter().any(|d| *d >= wm_day) {
            redo[*idx] = true;
            if *idx == EVENTS {
                redo[EVENT_PROPS] = true;
            }
        }
    }
    if redo.iter().any(|x| *x) {
        today = true;
        w.conn.execute_batch("BEGIN TRANSACTION;")?;
        let res = (|| -> Result<()> {
            for (i, ds) in DATASETS.iter().enumerate() {
                if !redo[i] {
                    continue;
                }
                rollup::clear_from(&w.conn, ds, wm_day)?;
                if i != EVENTS && i != EVENT_PROPS {
                    for sql in rollup::flush_sql(ds, &format!("(SELECT * FROM {} WHERE ts >= {wm_day})", ds.name), off, false) {
                        w.conn.execute_batch(&sql)?;
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = res {
            w.conn.execute_batch("ROLLBACK;").ok();
            // the raw rows are gone and the rollups are not right yet: rebuild them all
            app.rebuild_requested.store(true, Ordering::SeqCst);
            return Err(e);
        }
        w.conn.execute_batch("COMMIT;")?;
        if redo[EVENTS] {
            // first-seen flags come from the seen-sets: start them over and run today's
            // events through them again, exactly as a rebuild does
            w.flagger = Flagger::new(off, EVENTS, ev::VISITOR);
            w.prop_flagger = Flagger::new(off, EVENT_PROPS, 4);
            if let Err(e) = w.replay(EVENTS, wm_day, true).and_then(|_| w.replay(EVENT_PROPS, wm_day, true)) {
                app.rebuild_requested.store(true, Ordering::SeqCst);
                return Err(e);
            }
        }
        // what was just written to the delta tables lies before the watermarks: fold it in
        for i in 0..NDS {
            if redo[i] {
                w.late[i] = true;
                w.late_from[i] = w.late_from[i].min(wm_day);
            }
        }
        if let Err(e) = w.advance(false) {
            app.rebuild_requested.store(true, Ordering::SeqCst);
            return Err(e);
        }
    }
    app.db.kv_set("erase_pending", "0")?;
    Ok((closed_days, today))
}

fn log(w: &Writer, req: &EraseReq, counts: &serde_json::Map<String, J>) -> Result<()> {
    let doc = json!({"deleted": counts, "matched_user_ids": req.subject.user_ids.len(), "visitor": req.subject.visitor.is_some()});
    w.conn.execute("INSERT INTO meta_erasure_log VALUES (?, ?, ?, ?, ?)", duckdb::params![now_ms(), req.actor, req.subject.id_hash, "erase", doc.to_string()])?;
    Ok(())
}

/// `POST /api/admin/privacy/erase`
pub async fn erase_handler(St(app): St, axum::Extension(who): axum::Extension<crate::auth::Who>, Json(q): Json<SubjectReq>) -> Res {
    let subject = Subject::new(&app, &q).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let actor = who.principal.as_ref().map(|p| p.actor()).unwrap_or_else(|| "unknown".into());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let req = EraseReq { subject, dry_run: q.dry_run, actor };
    app.protect.jobs.lock().push(Job::Erase(req.clone(), tx));
    match tokio::time::timeout(std::time::Duration::from_secs(1800), rx).await {
        Ok(Ok(Ok(j))) => {
            if let Some(c) = app.cluster.as_ref().filter(|_| !req.dry_run) {
                c.replicate_erase(&req).await.map_err(|e| ApiError(StatusCode::SERVICE_UNAVAILABLE, format!("erased on this server, but the others have not confirmed it ({e}): send the request again")))?;
            }
            Ok(Json(j))
        }
        Ok(Ok(Err(e))) => Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, e)),
        _ => Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, "the writer did not finish the erasure in time; it may still complete: check GET /api/admin/privacy/erasures".into())),
    }
}

/// `GET /api/admin/privacy/erasures` — the erasure log, newest first.
pub async fn erasures(St(app): St) -> Res {
    let a = app.clone();
    let rows = blocking(move || {
        let t = a.db.read("SELECT ts, actor, id_hash, kind, doc FROM meta_erasure_log ORDER BY ts DESC LIMIT 1000")?;
        Ok(t.rows.iter().map(|r| json!({"ts": r[0].json(), "actor": r[1].json(), "id_hash": r[2].json(), "kind": r[3].json(), "detail": serde_json::from_str::<J>(&r[4].key()).unwrap_or(J::Null)})).collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(json!({"erasures": rows})))
}

// ------------------------------------------------------------------ retention

/// `GET /api/admin/retention` — what is kept for how long, and what is there now.
pub async fn retention(St(app): St) -> Res {
    let a = app.clone();
    let datasets = blocking(move || {
        let mut out = Vec::new();
        for ds in DATASETS.iter().filter(|d| d.view_sql.is_none()) {
            let t = a.db.read(&format!("SELECT count(*), min(ts), max(ts) FROM {}", ds.name))?;
            let r = &t.rows[0];
            out.push(json!({"dataset": ds.name, "days": a.protect.retention_days(ds.name), "rows": r[0].json(), "oldest_ts": r[1].json(), "newest_ts": r[2].json()}));
        }
        Ok(out)
    })
    .await?;
    let db_bytes = std::fs::metadata(&app.db.path).map(|m| m.len()).unwrap_or(0);
    Ok(Json(json!({
        "datasets": datasets,
        "settings": app.protect.settings().retention,
        "last_run": app.protect.retention_status.lock().clone(),
        "db_bytes": db_bytes,
        "note": "Raw rows expire by whole days at the start of each day (home timezone); rollups are kept. Freed space is reused by new rows; the file itself shrinks only when the freed blocks are at its end (see docs/PRIVACY.md, 'Disk space').",
    })))
}

/// `POST /api/admin/retention/run` — expire now instead of at the next midnight.
pub async fn retention_run(St(app): St) -> Res {
    let before = std::fs::metadata(&app.db.path).map(|m| m.len()).unwrap_or(0);
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.protect.jobs.lock().push(Job::Retention(tx));
    match tokio::time::timeout(std::time::Duration::from_secs(600), rx).await {
        Ok(Ok(Ok(mut j))) => {
            j["db_bytes_before"] = json!(before);
            j["db_bytes_after"] = json!(std::fs::metadata(&app.db.path).map(|m| m.len()).unwrap_or(0));
            Ok(Json(j))
        }
        Ok(Ok(Err(e))) => Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, e)),
        _ => Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, "the writer did not get to it in time".into())),
    }
}

/// `featherstat compact`: copy the database into a new file and put that in its place.
/// DuckDB reuses the blocks of deleted rows for new data but does not give them back to
/// the filesystem; a fresh copy holds only what is live. The server must be stopped.
pub fn compact(db_path: &str) -> Result<()> {
    use anyhow::Context;
    let src = std::path::Path::new(db_path);
    if !src.is_file() {
        bail!("{db_path}: no such file");
    }
    let before = std::fs::metadata(src)?.len();
    let tmp = format!("{db_path}.compact-tmp");
    std::fs::remove_file(&tmp).ok();
    std::fs::remove_file(format!("{tmp}.wal")).ok();
    let counts = |conn: &duckdb::Connection, prefix: &str| -> Result<Vec<i64>> {
        DATASETS.iter().filter(|d| d.view_sql.is_none()).map(|d| crate::db::scalar_i64(conn, &format!("SELECT count(*) FROM {prefix}{}", d.name))).collect()
    };
    {
        let conn = duckdb::Connection::open(src).with_context(|| format!("{db_path} is in use (stop the server first) or does not open"))?;
        conn.execute_batch("CHECKPOINT;")?;
        let name = crate::db::run(&conn, "SELECT current_database()")?.rows[0][0].key();
        conn.execute_batch(&format!("ATTACH {} AS compacted; COPY FROM DATABASE \"{}\" TO compacted; CHECKPOINT compacted;", quote(&tmp), name.replace('"', "\"\"")))?;
        let (old, new) = (counts(&conn, "")?, counts(&conn, "compacted.")?);
        conn.execute_batch("DETACH compacted;")?;
        if old != new {
            std::fs::remove_file(&tmp).ok();
            bail!("the copy does not hold the same rows ({old:?} vs {new:?}); nothing was changed");
        }
    }
    std::fs::File::open(&tmp)?.sync_all()?;
    let aside = format!("{db_path}.before-compact-{}", now_ms() / 1000);
    std::fs::rename(src, &aside)?;
    std::fs::rename(&tmp, src)?;
    std::fs::remove_file(format!("{db_path}.wal")).ok();
    let after = std::fs::metadata(src)?.len();
    println!("compacted {db_path}: {:.1} MB -> {:.1} MB. The previous file is kept as {aside}; delete it once the server runs well on the new one (it still holds every deleted row).", before as f64 / 1e6, after as f64 / 1e6);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_runs() {
        assert_eq!(runs(&[]), vec![]);
        assert_eq!(runs(&[0, DAY, 2 * DAY, 5 * DAY, 9 * DAY, 10 * DAY]), vec![(0, 3 * DAY), (5 * DAY, 6 * DAY), (9 * DAY, 11 * DAY)]);
    }

    /// Erase a user and check, for the closed day and for today, that the rollups say
    /// exactly what the remaining raw rows say — events, unique visitors, sessions.
    #[test]
    fn erase_keeps_rollups_equal_to_the_raw_rows() {
        let app = crate::ingest::test_app();
        let mut w = Writer::new(app.clone()).unwrap();
        let now = now_ms();
        let day0 = floor_to(now, DAY, app.off);
        let today = (now - 20 * MIN).max(day0 + 1);
        let yesterday = day0 - 5 * HOUR;
        let mut n = 0;
        for (t0, day) in [(yesterday, "y"), (today, "t")] {
            for v in 0..6 {
                // visitors 0 and 1 are alice (she logs in on her second event), 2 and 3 bob, the rest anonymous
                let user = match v {
                    0 | 1 => "alice",
                    2 | 3 => "bob",
                    _ => "",
                };
                for i in 0..4 {
                    let o = json!({"ts": t0 + v * 1000 + i * 100, "site": "s", "name": if i % 2 == 0 { "pageview" } else { "click" }, "visitor": format!("{day}{v}"), "user_id": if i == 0 { "" } else { user }, "path": format!("/p{i}"), "country": if v % 2 == 0 { "IN" } else { "DE" }, "props": {"plan": if v < 3 { "pro" } else { "free" }}});
                    app.ingest(EVENTS, vec![app.event_from_server(&o, now).unwrap()]);
                    n += 1;
                }
            }
        }
        for who in ["alice", "bob"] {
            let mut span = crate::ingest::empty_row(SPANS, now);
            span.set_s(7, "0a");
            span.v[12] = crate::ingest::Val::J(Some(json!({"user": {"id": who}}).to_string()));
            app.ingest(SPANS, vec![span]);
        }
        app.ingest(LOGS, vec![App::log_row(&json!({"service": "api", "message": "m", "attrs": {"user_id": "alice"}}), now).unwrap(), App::log_row(&json!({"service": "api", "message": "m", "attrs": {"user": {"id": "alice"}}}), now).unwrap(), App::log_row(&json!({"service": "api", "message": "m", "attrs": {"user_id": "bob"}}), now).unwrap()]);
        w.last_session_sync = 0;
        w.flush().unwrap();
        w.advance(true).unwrap();
        let one = |w: &Writer, sql: &str| crate::db::scalar_i64(&w.conn, sql).unwrap();
        // (rollup, raw) pairs that must be equal: yesterday from the day tables, today from the minute tables + deltas
        let pairs = |w: &Writer| -> Vec<(String, i64, i64)> {
            let y = format!("ts >= {} AND ts < {day0}", day0 - DAY);
            let t = format!("ts >= {day0}");
            vec![
                ("events yesterday".into(), one(w, &format!("SELECT coalesce(sum(cnt), 0) FROM r_events_all_1d WHERE bucket = {}", day0 - DAY)), one(w, &format!("SELECT count(*) FROM events WHERE {y}"))),
                ("visitors yesterday".into(), one(w, &format!("SELECT coalesce(sum(u3), 0) FROM r_events_all_1d WHERE bucket = {}", day0 - DAY)), one(w, &format!("SELECT count(DISTINCT visitor_id) FROM events WHERE {y}"))),
                ("events by country yesterday".into(), one(w, &format!("SELECT coalesce(sum(cnt), 0) FROM r_events_country_1h WHERE bucket >= {} AND bucket < {day0} AND country = 'IN'", day0 - DAY)), one(w, &format!("SELECT count(*) FROM events WHERE {y} AND country = 'IN'"))),
                ("props yesterday".into(), one(w, &format!("SELECT coalesce(sum(cnt), 0) FROM r_event_props_kv_1d WHERE bucket = {} AND pval = 'pro'", day0 - DAY)), one(w, &format!("SELECT count(*) FROM event_props WHERE {y} AND pval = 'pro'"))),
                ("sessions yesterday".into(), one(w, &format!("SELECT coalesce(sum(cnt), 0) FROM r_sessions_all_1d WHERE bucket = {}", day0 - DAY)), one(w, &format!("SELECT count(*) FROM sessions WHERE {y}"))),
                ("events today".into(), one(w, &format!("SELECT (SELECT coalesce(sum(cnt), 0) FROM r_events_all_1m WHERE bucket >= {day0}) + (SELECT coalesce(sum(cnt), 0) FROM d_events_all)")), one(w, &format!("SELECT count(*) FROM events WHERE {t}"))),
                ("visitors today".into(), one(w, &format!("SELECT (SELECT coalesce(sum(u3), 0) FROM r_events_all_1m WHERE bucket >= {day0}) + (SELECT coalesce(sum(u3), 0) FROM d_events_all)")), one(w, &format!("SELECT count(DISTINCT visitor_id) FROM events WHERE {t}"))),
                ("props today".into(), one(w, &format!("SELECT (SELECT coalesce(sum(cnt), 0) FROM r_event_props_kv_15m WHERE bucket >= {day0}) + (SELECT coalesce(sum(cnt), 0) FROM d_event_props_kv)")), one(w, &format!("SELECT count(*) FROM event_props WHERE {t}"))),
                ("sessions today".into(), one(w, &format!("SELECT (SELECT coalesce(sum(cnt), 0) FROM r_sessions_all_1m WHERE bucket >= {day0}) + (SELECT coalesce(sum(cnt), 0) FROM d_sessions_all)")), one(w, &format!("SELECT count(*) FROM sessions WHERE {t}"))),
                ("logs today".into(), one(w, &format!("SELECT (SELECT coalesce(sum(cnt), 0) FROM r_logs_lvl_1m WHERE bucket >= {day0}) + (SELECT coalesce(sum(cnt), 0) FROM d_logs_lvl)")), one(w, &format!("SELECT count(*) FROM logs WHERE {t}"))),
            ]
        };
        assert_eq!(one(&w, "SELECT count(*) FROM events"), n);
        for (what, rollup, raw) in pairs(&w) {
            assert_eq!(rollup, raw, "before the erasure: {what}");
        }
        let subject = Subject::new(&app, &SubjectReq { user_id: Some("alice".into()), ..Default::default() }).unwrap();
        // a dry run changes nothing
        let dry = erase(&mut w, &EraseReq { subject: subject.clone(), dry_run: true, actor: "test".into() }).unwrap();
        assert_eq!(dry["would_delete"], json!({"events": 16, "sessions": 4, "logs": 2, "spans": 1}));
        assert_eq!(one(&w, "SELECT count(*) FROM events"), n);
        let out = erase(&mut w, &EraseReq { subject: subject.clone(), dry_run: false, actor: "test".into() }).unwrap();
        // alice's 2 visitors x 2 days x 4 events — including each visit's first pageview, from before she logged in
        assert_eq!(out["deleted"], json!({"events": 16, "sessions": 4, "logs": 2, "spans": 1}));
        assert_eq!(out["rollups"], json!({"closed_days_rebuilt": 2, "today_rebuilt": true}));
        assert_eq!(one(&w, "SELECT count(*) FROM events"), n - 16);
        assert_eq!(one(&w, "SELECT count(*) FROM events WHERE user_id = 'alice'") + one(&w, "SELECT count(*) FROM sessions WHERE user_id = 'alice'"), 0);
        assert_eq!(one(&w, "SELECT count(*) FROM events WHERE user_id = 'bob'"), 12);
        assert_eq!(one(&w, "SELECT count(*) FROM logs"), 1);
        for (what, rollup, raw) in pairs(&w) {
            assert_eq!(rollup, raw, "after the erasure: {what}");
        }
        // the first/last-seen table of the rebuilt day (partial-day unique counts read it)
        assert_eq!(one(&w, &format!("SELECT coalesce(sum(fd), 0) FROM l_events_all WHERE bucket >= {} AND bucket < {day0}", day0 - DAY)), 4);
        // her visitors come back: new sessions, counted once
        for v in 0..2 {
            app.ingest(EVENTS, vec![app.event_from_server(&json!({"site": "s", "name": "pageview", "visitor": format!("t{v}"), "path": "/again"}), now).unwrap()]);
        }
        w.last_session_sync = 0;
        w.flush().unwrap();
        w.advance(true).unwrap();
        for (what, rollup, raw) in pairs(&w) {
            assert_eq!(rollup, raw, "after she came back: {what}");
        }
        // the log names who did it and a hash, never the id; a second request finds nothing
        let log = crate::db::run(&w.conn, "SELECT actor, id_hash, doc FROM meta_erasure_log").unwrap();
        assert_eq!(log.rows.len(), 1);
        assert_eq!(log.rows[0][0].key(), "test");
        assert!(!log.rows[0][1].key().contains("alice") && !log.rows[0][2].key().contains("alice"));
        let again = erase(&mut w, &EraseReq { subject, dry_run: false, actor: "test".into() }).unwrap();
        assert_eq!(again["deleted"], json!({"events": 0, "sessions": 0, "logs": 0, "spans": 0}));
        assert_eq!(app.db.kv_get("erase_pending").as_deref(), Some("0"));
    }

    #[test]
    fn subject_conditions() {
        let s = Subject { user_ids: vec!["o'brien".into(), "u-1".into()], visitor: Some(-5), attr_keys: vec!["user_id".into(), "user.id".into()], id_hash: String::new() };
        assert_eq!(s.direct(), "(user_id IN ('o''brien', 'u-1') OR visitor_id = -5)");
        let l = s.logs_where().unwrap();
        assert!(l.contains(r#"json_extract_string(attrs, '$."user_id"') IN ('o''brien', 'u-1')"#), "{l}");
        assert!(l.contains(r#"json_extract_string(attrs, '$."user.id"')"#) && l.contains(r#"json_extract_string(attrs, '$."user"."id"')"#), "{l}");
        let only_visitor = Subject { user_ids: vec![], visitor: Some(7), attr_keys: vec!["user_id".into()], id_hash: String::new() };
        assert_eq!(only_visitor.direct(), "(visitor_id = 7)");
        assert!(only_visitor.logs_where().is_none());
    }
}
