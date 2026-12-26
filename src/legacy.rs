//! Databases from earlier versions (docs/PROJECTS.md, "Migration").
//!
//! * A database from before the short-lived organizations layer keeps its accounts in
//!   its own `meta_auth_*` tables: that is where they live again, nothing to do.
//! * A server that ran on the organizations build has a directory next to the database,
//!   `<db>.platform/`, whose `platform.duckdb` holds the logins, memberships, sessions,
//!   keys and invitations. `import_platform` copies them back into the database, once.
//!   The directory is never deleted or rewritten: it gets a marker file.
//!
//! Also here: the hidden `legacy-fixture` command the tests use to make such files.

use crate::app::{now_ms, Config};
use crate::audit::{self, Entry};
use crate::auth;
use crate::db::{run, Db, V};
use anyhow::{Context, Result};
use serde_json::{json, Value as J};
use std::path::PathBuf;

const MARKER: &str = "IMPORTED-INTO-MAIN-DATABASE.txt";

/// Where the organizations build kept its platform database: FEATHERSTAT_DATA_DIR if that
/// was set, else `<db>.platform`.
pub fn platform_dir(cfg: &Config) -> PathBuf {
    match std::env::var("FEATHERSTAT_DATA_DIR").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(format!("{}.platform", cfg.db_path)),
    }
}

fn role_rank(r: &str) -> u8 {
    match r {
        "admin" => 3,
        "editor" => 2,
        _ => 1,
    }
}

/// Take the accounts of the organizations build back into the one database. Runs once:
/// afterwards `meta_kv.platform_imported` is set and the directory has a marker file.
///
/// Who becomes what: super admins and admins of the default organization → admin; other
/// members of the default organization keep their role; logins that belonged only to
/// other organizations are not imported. Sessions of imported logins, the default
/// organization's API keys and its pending invitations come along. Other organizations'
/// databases (`orgs/<id>/data.duckdb`) are not touched and not imported.
pub fn import_platform(cfg: &Config, db: &Db) -> Result<()> {
    if cfg.db_path == ":memory:" {
        return Ok(());
    }
    let dir = platform_dir(cfg);
    let file = dir.join("platform.duckdb");
    if !file.is_file() || dir.join(MARKER).exists() || db.kv_get("platform_imported").is_some() {
        return Ok(());
    }
    let rows = {
        // a connection of its own, to that file only (nothing of it is attached to the main database)
        let p = duckdb::Connection::open(&file).with_context(|| format!("{}: the accounts of the previous version are in this file and it does not open (is the old server still running?)", file.display()))?;
        let q = |sql: &str| run(&p, sql).map(|t| t.rows).unwrap_or_default();
        let default_org = q("SELECT v FROM p_kv WHERE k = 'default_org'").first().map(|r| r[0].key()).unwrap_or_default();
        let orgs = q("SELECT id, slug, name, db_path, status FROM p_orgs ORDER BY created_at");
        (
            default_org.clone(),
            orgs,
            q("SELECT id, email, name, pw, is_super, disabled, created_at, updated_at FROM p_users ORDER BY created_at, email"),
            q(&format!("SELECT user_id, role FROM p_members WHERE org_id = {}", crate::db::quote(&default_org))),
            q("SELECT hash, user_id, created_at, last_seen, expires_at, ua, ip FROM p_sessions"),
            q(&format!("SELECT id, name, scope, site, hash, prefix, created_at, created_by, last_used, revoked_at FROM p_keys WHERE org_id = {}", crate::db::quote(&default_org))),
            q(&format!("SELECT id, hash, email, role, created_by, created_at, expires_at, accepted_at, accepted_by, revoked_at FROM p_invites WHERE org_id = {}", crate::db::quote(&default_org))),
        )
    };
    let (default_org, orgs, users, members, sessions, keys, invites) = rows;
    let conn = db.connect()?;
    auth::store::ensure(&conn)?;
    let mut kept: Vec<(String, &'static str)> = Vec::new();
    let mut skipped = 0;
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<()> {
        // the platform database was the only place accounts were read from and written to
        // since that build first started: what the main database still has is the stale
        // copy from before (kept, renamed, in case it is ever wanted)
        for t in ["users", "sessions", "keys"] {
            let n = run(&conn, &format!("SELECT count(*) FROM meta_auth_{t}"))?.rows[0][0].as_i64().unwrap_or(0);
            if n > 0 {
                conn.execute_batch(&format!("CREATE TABLE IF NOT EXISTS meta_auth_{t}_before_import AS SELECT * FROM meta_auth_{t}; DELETE FROM meta_auth_{t};"))?;
            }
        }
        for u in &users {
            let id = u[0].key();
            let member = members.iter().find(|m| m[0].key() == id).map(|m| m[1].key());
            let is_super = matches!(u[4], V::B(true));
            let role = match (&member, is_super) {
                (_, true) => "admin",
                (Some(r), _) if role_rank(r) == 3 => "admin",
                (Some(r), _) if role_rank(r) == 2 => "editor",
                (Some(_), _) => "viewer",
                (None, false) => {
                    skipped += 1;
                    continue;
                }
            };
            conn.execute(
                "INSERT INTO meta_auth_users (id, email, name, role, pw, created_at, updated_at, disabled) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                duckdb::params![id, u[1].key(), u[2].key(), role, u[3].key(), u[6].as_i64().unwrap_or(0), u[7].as_i64().unwrap_or(0), matches!(u[5], V::B(true))],
            )?;
            kept.push((id, role));
        }
        for s in sessions.iter().filter(|s| s[1].key() == "shared" || kept.iter().any(|(id, _)| *id == s[1].key())) {
            conn.execute("INSERT INTO meta_auth_sessions VALUES (?, ?, ?, ?, ?, ?, ?)", duckdb::params![s[0].key(), s[1].key(), s[2].as_i64().unwrap_or(0), s[3].as_i64().unwrap_or(0), s[4].as_i64().unwrap_or(0), s[5].key(), s[6].key()])?;
        }
        for k in &keys {
            conn.execute(
                "INSERT INTO meta_auth_keys (id, name, scope, site, hash, prefix, created_at, created_by, last_used, revoked_at, source) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '')",
                duckdb::params![k[0].key(), k[1].key(), k[2].key(), k[3].key(), k[4].key(), k[5].key(), k[6].as_i64().unwrap_or(0), k[7].key(), k[8].as_i64().unwrap_or(0), k[9].as_i64().unwrap_or(0)],
            )?;
        }
        for i in &invites {
            conn.execute(
                "INSERT INTO meta_auth_invites VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                duckdb::params![i[0].key(), i[1].key(), i[2].key(), i[3].key(), i[4].key(), i[5].as_i64().unwrap_or(0), i[6].as_i64().unwrap_or(0), i[7].as_i64().unwrap_or(0), i[8].key(), i[9].as_i64().unwrap_or(0)],
            )?;
        }
        conn.execute_batch("DELETE FROM meta_kv WHERE k = 'platform_imported';")?;
        conn.execute("INSERT INTO meta_kv VALUES ('platform_imported', ?)", [now_ms().to_string()])?;
        Ok(())
    })();
    if let Err(e) = res {
        conn.execute_batch("ROLLBACK;").ok();
        return Err(e.context(format!("importing the accounts from {} failed; nothing was changed", file.display())));
    }
    conn.execute_batch("COMMIT;")?;
    let admins = kept.iter().filter(|k| k.1 == "admin").count();
    let report = json!({"from": file.display().to_string(), "users": kept.len(), "admins": admins, "skipped_users": skipped, "sessions": sessions.len(), "keys": keys.len(), "invitations": invites.len()});
    tracing::info!(
        "migration: accounts of the organizations build were imported from {} into {}: {} login(s) ({} admin), {} API key(s), {} invitation(s){}. The directory is left as it is, with the note {MARKER}.",
        file.display(),
        cfg.db_path,
        kept.len(),
        admins,
        keys.len(),
        invites.len(),
        if skipped > 0 { format!("; {skipped} login(s) that belonged only to other organizations were not imported") } else { String::new() }
    );
    let others: Vec<String> = orgs.iter().filter(|o| o[0].key() != default_org && !o[3].key().is_empty()).map(|o| format!("{} ({})", o[1].key(), o[3].key())).collect();
    let orgs_dir = dir.join("orgs");
    let on_disk = std::fs::read_dir(&orgs_dir).map(|d| d.count()).unwrap_or(0);
    if !others.is_empty() || on_disk > 0 {
        tracing::warn!(
            "migration: {} holds the database(s) of {} other organization(s) [{}]. One server is one team now: their data was NOT imported and is not served. The files are untouched; to use one, run a Featherstat of its own on it (featherstat --db <that file> serve).",
            orgs_dir.display(),
            others.len().max(on_disk),
            others.join(", ")
        );
    }
    audit::write_now(&conn, Entry::new("server", "cli", "migration", "platform", "", report.clone()))?;
    let note = format!(
        "Featherstat imported the accounts in this directory into the main database on start.\n\nmain database: {}\nwhen (epoch ms): {}\nimported: {}\n\nThis directory is not read any more and can be archived. It was not changed otherwise.\nDatabases of other organizations under orgs/ were NOT imported.\n",
        cfg.db_path,
        now_ms(),
        report
    );
    if let Err(e) = std::fs::write(dir.join(MARKER), note) {
        tracing::warn!("migration: could not write {}/{MARKER} ({e}); the import is recorded in the database and will not run again", dir.display());
    }
    Ok(())
}

fn s<'a>(j: &'a J, k: &str) -> &'a str {
    j.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}{}", auth::hex(&rand::random::<[u8; 6]>()))
}

/// Test fixture (`featherstat legacy-fixture`, hidden). The spec is a JSON object:
///
/// * `users` `[{email,name,role,password,created_at}]`, `keys` `[{name,scope,site,token}]`,
///   `sessions` `[{email,token}]`: written into `--db` the way servers before the
///   organizations build stored them (`meta_auth_*`);
/// * `"downgrade": true`: make the file look like one an older version wrote — the
///   columns and records that came with projects and sources are dropped, and the rollup
///   signature is one this build does not know (so it rebuilds, as it would);
/// * `platform` `{users: [{email,name,password,is_super,disabled,role}], keys, sessions,
///   invites: [{email,role,token}], other_org: bool}`: write `<db>.platform/platform.duckdb`
///   the way the organizations build laid it out (`role` = the membership in the default
///   organization; none = a login of another organization only).
pub fn fixture(db_path: &str, spec: &str) -> Result<()> {
    let j: J = serde_json::from_str(spec).context("the fixture is a JSON object")?;
    let now = now_ms();
    let conn = duckdb::Connection::open(db_path)?;
    if j["users"].is_array() || j["keys"].is_array() {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta_auth_users (id VARCHAR, email VARCHAR, name VARCHAR, role VARCHAR, pw VARCHAR, created_at BIGINT, updated_at BIGINT);
             CREATE TABLE IF NOT EXISTS meta_auth_sessions (hash VARCHAR, user_id VARCHAR, created_at BIGINT, last_seen BIGINT, expires_at BIGINT, ua VARCHAR, ip VARCHAR);
             CREATE TABLE IF NOT EXISTS meta_auth_keys (id VARCHAR, name VARCHAR, scope VARCHAR, site VARCHAR, hash VARCHAR, prefix VARCHAR, created_at BIGINT, created_by VARCHAR, last_used BIGINT, revoked_at BIGINT);",
        )?;
        let mut ids = std::collections::HashMap::new();
        for u in j["users"].as_array().into_iter().flatten() {
            let id = new_id("u");
            let at = u["created_at"].as_i64().unwrap_or(now);
            ids.insert(s(u, "email").to_string(), id.clone());
            conn.execute("INSERT INTO meta_auth_users (id, email, name, role, pw, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)", duckdb::params![id, s(u, "email"), s(u, "name"), s(u, "role"), auth::hash_password(s(u, "password"))?, at, at])?;
        }
        for k in j["keys"].as_array().into_iter().flatten() {
            let token = s(k, "token");
            conn.execute("INSERT INTO meta_auth_keys (id, name, scope, site, hash, prefix, created_at, created_by, last_used, revoked_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'fixture', 0, 0)", duckdb::params![new_id("k"), s(k, "name"), s(k, "scope"), s(k, "site"), auth::hex(&auth::sha(token)), token.chars().take(12).collect::<String>(), now])?;
        }
        for x in j["sessions"].as_array().into_iter().flatten() {
            let uid = ids.get(s(x, "email")).cloned().unwrap_or_default();
            conn.execute("INSERT INTO meta_auth_sessions VALUES (?, ?, ?, ?, ?, 'fixture', '127.0.0.1')", duckdb::params![auth::hex(&auth::sha(s(x, "token"))), uid, now, now, now + 14 * 86_400_000])?;
        }
    }
    if j["downgrade"].as_bool().unwrap_or(false) {
        for (table, cols) in [("events", vec!["origin"]), ("sessions", vec!["origin"]), ("requests", vec!["site", "origin"]), ("logs", vec!["site", "origin"]), ("metrics", vec!["site", "origin"]), ("checks", vec!["site"])] {
            for c in cols {
                conn.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN IF EXISTS {c};"))?;
            }
        }
        conn.execute_batch("ALTER TABLE meta_auth_users DROP COLUMN IF EXISTS disabled;").ok();
        conn.execute_batch("ALTER TABLE meta_auth_keys DROP COLUMN IF EXISTS source;").ok();
        conn.execute_batch(
            "DROP TABLE IF EXISTS meta_projects; DROP TABLE IF EXISTS meta_sources; DROP TABLE IF EXISTS meta_auth_invites;
             DELETE FROM meta_kv WHERE k IN ('projects_v', 'platform_imported', 'schema_sig'); INSERT INTO meta_kv VALUES ('schema_sig', 'an-older-version'); CHECKPOINT;",
        )?;
    }
    drop(conn);
    let p = &j["platform"];
    if p.is_object() {
        let dir = PathBuf::from(format!("{db_path}.platform"));
        std::fs::create_dir_all(&dir)?;
        let c = duckdb::Connection::open(dir.join("platform.duckdb"))?;
        c.execute_batch(
            "CREATE TABLE p_users (id VARCHAR, email VARCHAR, name VARCHAR, pw VARCHAR, is_super BOOLEAN, disabled BOOLEAN, created_at BIGINT, updated_at BIGINT);
             CREATE TABLE p_members (user_id VARCHAR, org_id VARCHAR, role VARCHAR, created_at BIGINT);
             CREATE TABLE p_sessions (hash VARCHAR, user_id VARCHAR, created_at BIGINT, last_seen BIGINT, expires_at BIGINT, ua VARCHAR, ip VARCHAR, org_id VARCHAR);
             CREATE TABLE p_keys (id VARCHAR, org_id VARCHAR, name VARCHAR, scope VARCHAR, site VARCHAR, hash VARCHAR, prefix VARCHAR, created_at BIGINT, created_by VARCHAR, last_used BIGINT, revoked_at BIGINT);
             CREATE TABLE p_kv (k VARCHAR, v VARCHAR);
             CREATE TABLE p_orgs (id VARCHAR, slug VARCHAR, name VARCHAR, status VARCHAR, db_path VARCHAR, created_at BIGINT, updated_at BIGINT, limits VARCHAR, trash_path VARCHAR);
             CREATE TABLE p_invites (id VARCHAR, hash VARCHAR, org_id VARCHAR, email VARCHAR, role VARCHAR, created_by VARCHAR, created_at BIGINT, expires_at BIGINT, accepted_at BIGINT, accepted_by VARCHAR, revoked_at BIGINT);
             CREATE TABLE p_support (id VARCHAR, user_id VARCHAR, email VARCHAR, org_id VARCHAR, reason VARCHAR, started_at BIGINT, expires_at BIGINT, ended_at BIGINT, ended_how VARCHAR);",
        )?;
        let (home, other) = (new_id("o"), new_id("o"));
        c.execute("INSERT INTO p_orgs VALUES (?, 'default', 'Default', 'active', '', ?, ?, '{}', '')", duckdb::params![home, now, now])?;
        c.execute("INSERT INTO p_kv VALUES ('default_org', ?)", [&home])?;
        if p["other_org"].as_bool().unwrap_or(false) {
            let odir = dir.join("orgs").join(&other);
            std::fs::create_dir_all(&odir)?;
            let opath = odir.join("data.duckdb");
            duckdb::Connection::open(&opath)?.execute_batch("CREATE TABLE events (ts BIGINT, site VARCHAR); INSERT INTO events VALUES (1, 'not-ours');")?;
            c.execute("INSERT INTO p_orgs VALUES (?, 'other', 'Other', 'active', ?, ?, ?, '{}', '')", duckdb::params![other, opath.display().to_string(), now, now])?;
        }
        let mut ids = std::collections::HashMap::new();
        for (n, u) in p["users"].as_array().into_iter().flatten().enumerate() {
            let id = new_id("u");
            ids.insert(s(u, "email").to_string(), id.clone());
            c.execute("INSERT INTO p_users VALUES (?, ?, ?, ?, ?, ?, ?, ?)", duckdb::params![id, s(u, "email"), s(u, "name"), auth::hash_password(s(u, "password"))?, u["is_super"].as_bool().unwrap_or(false), u["disabled"].as_bool().unwrap_or(false), now + n as i64, now])?;
            match s(u, "role") {
                "" => c.execute("INSERT INTO p_members VALUES (?, ?, 'admin', ?)", duckdb::params![id, other, now])?,
                r => c.execute("INSERT INTO p_members VALUES (?, ?, ?, ?)", duckdb::params![id, home, r, now])?,
            };
        }
        for k in p["keys"].as_array().into_iter().flatten() {
            let token = s(k, "token");
            let org = if k["other_org"].as_bool().unwrap_or(false) { &other } else { &home };
            c.execute("INSERT INTO p_keys VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'fixture', 0, 0)", duckdb::params![new_id("k"), org, s(k, "name"), s(k, "scope"), s(k, "site"), auth::hex(&auth::sha(token)), token.chars().take(12).collect::<String>(), now])?;
        }
        for x in p["sessions"].as_array().into_iter().flatten() {
            let uid = ids.get(s(x, "email")).cloned().unwrap_or_default();
            c.execute("INSERT INTO p_sessions VALUES (?, ?, ?, ?, ?, 'fixture', '127.0.0.1', ?)", duckdb::params![auth::hex(&auth::sha(s(x, "token"))), uid, now, now, now + 14 * 86_400_000, home])?;
        }
        for x in p["invites"].as_array().into_iter().flatten() {
            c.execute("INSERT INTO p_invites VALUES (?, ?, ?, ?, ?, 'fixture', ?, ?, 0, '', 0)", duckdb::params![new_id("i"), auth::hex(&auth::sha(s(x, "token"))), home, s(x, "email"), s(x, "role"), now, now + 7 * 86_400_000])?;
        }
        c.execute_batch("CHECKPOINT;")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::auth::Role;

    fn scratch(name: &str) -> (PathBuf, Config) {
        let dir = std::env::temp_dir().join(format!("fs-legacy-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::ingest::test_cfg();
        cfg.db_path = dir.join("main.duckdb").display().to_string();
        (dir, cfg)
    }

    #[test]
    fn a_database_from_before_just_works() {
        let (dir, cfg) = scratch("before");
        drop(Db::open(&cfg.db_path, 1, 256).unwrap());
        let spec = json!({
            "downgrade": true,
            "users": [
                {"email": "first@old.example", "name": "First", "role": "admin", "password": "long enough password", "created_at": 1000},
                {"email": "ed@old.example", "name": "Ed", "role": "editor", "password": "long enough password", "created_at": 3000}],
            "keys": [{"name": "ingest", "scope": "ingest", "site": "shop", "token": "fs_ingest_old"}, {"name": "read", "scope": "read", "site": "", "token": "fs_read_old"}],
            "sessions": [{"email": "ed@old.example", "token": "old-session-token"}]});
        fixture(&cfg.db_path, &spec.to_string()).unwrap();
        let app = App::new(cfg.clone()).unwrap();
        assert!(app.ready(), "it had an admin: no setup needed");
        assert_eq!(app.auth.user_by_email("first@old.example").unwrap().role, Role::Admin);
        assert_eq!(app.auth.user_by_email("ed@old.example").unwrap().role, Role::Editor);
        assert!(auth::verify_password("long enough password", &app.auth.user_by_email("ed@old.example").unwrap().pw));
        assert_eq!(app.auth.session("old-session-token", now_ms()).unwrap().1.unwrap().email, "ed@old.example");
        let k = app.auth.ingest_key(Some("fs_ingest_old"), &app.projects).unwrap();
        assert_eq!((k.site.as_deref(), k.origin.as_deref()), (Some("shop"), None), "an old key still decides its site, now called project");
        assert!(app.auth.key("fs_read_old", now_ms()).is_some());
        assert!(app.db.needs_rebuild, "the rollups of an older version are rebuilt");
        assert!(!dir.join("main.duckdb.platform").exists());
        drop(app);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_accounts_of_the_organizations_build_come_back_once() {
        let (dir, cfg) = scratch("platform");
        drop(Db::open(&cfg.db_path, 1, 256).unwrap());
        // the main file still has what it had before that build (stale since), the platform directory what is current
        let spec = json!({
            "users": [{"email": "gone@old.example", "name": "Deleted since", "role": "admin", "password": "long enough password"}],
            "keys": [{"name": "revoked since", "scope": "admin", "site": "", "token": "fs_admin_stale"}],
            "platform": {
                "other_org": true,
                "users": [
                    {"email": "root@x.example", "name": "Root", "password": "long enough password", "is_super": true, "role": "viewer"},
                    {"email": "boss@x.example", "name": "Boss", "password": "long enough password", "role": "admin"},
                    {"email": "ed@x.example", "name": "Ed", "password": "long enough password", "role": "editor"},
                    {"email": "vi@x.example", "name": "Vi", "password": "long enough password", "role": "viewer", "disabled": true},
                    {"email": "stranger@other.example", "name": "Other org only", "password": "long enough password"}],
                "keys": [{"name": "site key", "scope": "ingest", "site": "shop", "token": "fs_ingest_p"}, {"name": "theirs", "scope": "admin", "site": "", "token": "fs_admin_other", "other_org": true}],
                "sessions": [{"email": "ed@x.example", "token": "p-session"}, {"email": "stranger@other.example", "token": "other-session"}],
                "invites": [{"email": "new@x.example", "role": "editor", "token": "fsi_pending"}]}});
        fixture(&cfg.db_path, &spec.to_string()).unwrap();
        let pdir = dir.join("main.duckdb.platform");
        let before = std::fs::metadata(pdir.join("orgs")).is_ok();
        let app = App::new(cfg.clone()).unwrap();
        let role = |e: &str| app.auth.user_by_email(e).map(|u| (u.role, u.disabled));
        assert_eq!(role("root@x.example"), Some((Role::Admin, false)), "a super admin is an admin");
        assert_eq!(role("boss@x.example"), Some((Role::Admin, false)));
        assert_eq!(role("ed@x.example"), Some((Role::Editor, false)));
        assert_eq!(role("vi@x.example"), Some((Role::Viewer, true)));
        assert_eq!(role("stranger@other.example"), None, "logins of other organizations are not imported");
        assert_eq!(role("gone@old.example"), None, "the stale copy in the main file does not bring deleted accounts back");
        assert!(app.auth.session("p-session", now_ms()).is_some() && app.auth.session("other-session", now_ms()).is_none());
        assert_eq!(app.auth.ingest_key(Some("fs_ingest_p"), &app.projects).unwrap().site.as_deref(), Some("shop"));
        assert!(app.auth.key("fs_admin_other", now_ms()).is_none() && app.auth.key("fs_admin_stale", now_ms()).is_none());
        assert_eq!(app.db.read("SELECT email, role FROM meta_auth_invites").unwrap().rows[0][0].key(), "new@x.example");
        assert_eq!(app.db.read("SELECT count(*) FROM meta_auth_users_before_import").unwrap().rows[0][0].as_i64(), Some(1), "what was replaced is kept aside");
        // the directory is still there, whole, and marked
        assert!(pdir.join("platform.duckdb").is_file() && pdir.join(MARKER).is_file() && before && std::fs::read_dir(pdir.join("orgs")).unwrap().count() == 1);
        // a second start imports nothing again: a change made since survives
        let ed = app.auth.user_by_email("ed@x.example").unwrap();
        app.auth.update_user(&ed.id, None, None, Some(Role::Viewer), None, None, None).unwrap();
        drop(app);
        let app = App::new(cfg.clone()).unwrap();
        assert_eq!(app.auth.user_by_email("ed@x.example").unwrap().role, Role::Viewer);
        assert_eq!(app.auth.users().len(), 4);
        drop(app);
        // … also when the marker file could not be written (the database remembers)
        std::fs::remove_file(pdir.join(MARKER)).unwrap();
        let app = App::new(cfg).unwrap();
        assert_eq!(app.auth.user_by_email("ed@x.example").unwrap().role, Role::Viewer);
        drop(app);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn demo_mode_is_explicit_and_local() {
        let (dir, mut cfg) = scratch("demo");
        cfg.demo = true;
        cfg.bind = "0.0.0.0".into();
        assert!(App::new(cfg.clone()).is_err(), "--demo does not listen on a public address");
        cfg.bind = "127.0.0.1".into();
        let app = App::new(cfg.clone()).unwrap();
        assert!(app.ready(), "demo: open");
        assert_eq!(auth::ingest_target(&app, None).unwrap().id, "open");
        drop(app);
        cfg.demo = false;
        let app = App::new(cfg).unwrap();
        assert!(!app.ready(), "without --demo and without an admin nothing is served …");
        assert_eq!(auth::ingest_target(&app, None).err().unwrap().0, axum::http::StatusCode::SERVICE_UNAVAILABLE, "… and no events are accepted");
        app.auth.create_user("a@example.com", "", Role::Admin, "long enough password").unwrap();
        assert_eq!(auth::ingest_target(&app, None).err().unwrap().0, axum::http::StatusCode::UNAUTHORIZED);
        drop(app);
        std::fs::remove_dir_all(&dir).ok();
    }
}
