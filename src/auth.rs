//! Who is asking, and what may they do.
//!
//! Everything about identity and permission goes through this module: the route
//! table (`POLICY`: route → who may call it), the middleware that enforces it
//! (`gate`), and the store of users, sessions and API keys. Handlers never decide
//! access themselves; they read the `Who` the gate attached to the request.
//!
//! One server is one team (docs/PROJECTS.md): a person has one role — viewer, editor or
//! admin — and sees every project. An ingest key belongs to one source of one project
//! and decides where what it sends is filed.
//!
//! The store is held in memory and written through to the `meta_auth_*` tables of the
//! server's database. A request is
//! authenticated with one SHA-256 and one hash-map lookup; the database is not
//! touched. "Last seen" times are kept in atomics and written out twice a minute.

use crate::app::{now_ms, App};
use crate::audit::{Audit, Entry};
use crate::db::{run, Db};
use crate::schema::Ms;
use anyhow::{anyhow, bail, Result};
use axum::body::Body;
use axum::extract::{ConnectInfo, MatchedPath, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use duckdb::Connection;
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value as J};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock};

pub const COOKIE: &str = "fs_session";
/// State-changing requests from a browser session must carry this header (any value).
/// A page on another site cannot add it without a CORS preflight, which is never granted.
pub const CSRF_HEADER: &str = "x-featherstat-csrf";
pub const MIN_PASSWORD: usize = 10;
const MAX_PASSWORD: usize = 256;
/// However active, a session ends this long after it was created.
const SESSION_MAX_MS: Ms = 90 * 86_400_000;
const DAY_MS: Ms = 86_400_000;

// ------------------------------------------------------------------- settings

/// Account settings of `featherstat serve`.
#[derive(clap::Args, Clone, Debug)]
pub struct AuthArgs {
    /// Deprecated. What the shared FEATHERSTAT_PASSWORD login may do: admin, editor or viewer
    #[arg(long, env = "FEATHERSTAT_PASSWORD_ROLE", default_value = "admin", value_parser = ["admin", "editor", "viewer"])]
    pub password_role: String,
    /// The one-time token asked for when the first admin is created from another machine
    /// (default: a random one, printed in the log while there are no accounts)
    #[arg(long, env = "FEATHERSTAT_SETUP_TOKEN", hide_env_values = true)]
    pub setup_token: Option<String>,
    /// Sign people out after this many days without activity
    #[arg(long, env = "FEATHERSTAT_SESSION_DAYS", default_value_t = 14)]
    pub session_days: u32,
    /// The lowest role that may run raw SQL: admin, editor or viewer
    #[arg(long, env = "FEATHERSTAT_SQL_ROLE", default_value = "editor", value_parser = ["admin", "editor", "viewer"])]
    pub sql_role: String,
    /// Keep audit log entries for this many days (0 = forever)
    #[arg(long, env = "FEATHERSTAT_AUDIT_DAYS", default_value_t = 365)]
    pub audit_days: u32,
}

impl Default for AuthArgs {
    fn default() -> Self {
        let env = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        AuthArgs {
            password_role: env("FEATHERSTAT_PASSWORD_ROLE").unwrap_or_else(|| "admin".into()),
            setup_token: env("FEATHERSTAT_SETUP_TOKEN"),
            session_days: env("FEATHERSTAT_SESSION_DAYS").and_then(|s| s.parse().ok()).unwrap_or(14),
            sql_role: env("FEATHERSTAT_SQL_ROLE").unwrap_or_else(|| "editor".into()),
            audit_days: env("FEATHERSTAT_AUDIT_DAYS").and_then(|s| s.parse().ok()).unwrap_or(365),
        }
    }
}

// ------------------------------------------------------------ roles and scopes

/// What a person may do. Each role includes the ones before it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Role {
    /// Read only: dashboards, the query builder, explorers.
    Viewer = 1,
    /// Create and change dashboards, alerts, channels, monitors; run SQL.
    Editor = 2,
    /// Everything: users, API keys, the audit log, backups, maintenance.
    Admin = 3,
}

impl Role {
    pub fn parse(s: &str) -> Option<Role> {
        match s.trim().to_ascii_lowercase().as_str() {
            "viewer" => Some(Role::Viewer),
            "editor" => Some(Role::Editor),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Editor => "editor",
            Role::Admin => "admin",
        }
    }
}

/// What an API key may do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// Send data: `/api/ingest/*` and the OTLP endpoints. Nothing else.
    Ingest,
    /// What a viewer may do, for scripts.
    Read,
    /// Everything an admin may do, and send data.
    Admin,
}

impl Scope {
    pub fn parse(s: &str) -> Option<Scope> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ingest" => Some(Scope::Ingest),
            "read" => Some(Scope::Read),
            "admin" => Some(Scope::Admin),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Scope::Ingest => "ingest",
            Scope::Read => "read",
            Scope::Admin => "admin",
        }
    }
    /// The role a key of this scope acts with on the dashboard API.
    pub fn role(self) -> Option<Role> {
        match self {
            Scope::Ingest => None,
            Scope::Read => Some(Role::Viewer),
            Scope::Admin => Some(Role::Admin),
        }
    }
    pub fn may_ingest(self) -> bool {
        matches!(self, Scope::Ingest | Scope::Admin)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A person with an account, signed in with a session cookie.
    User,
    /// Signed in with the shared FEATHERSTAT_PASSWORD (deprecated).
    Shared,
    /// Nobody has an account yet and the request came straight from this machine.
    Local,
    /// An API key.
    Key,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::User => "user",
            Kind::Shared => "shared",
            Kind::Local => "local",
            Kind::Key => "key",
        }
    }
}

/// The authenticated caller of one request.
#[derive(Clone, Debug)]
pub struct Principal {
    pub kind: Kind,
    /// User id, key id, `shared` or `local`.
    pub id: String,
    pub name: String,
    pub email: String,
    /// None: an ingest-only key, which has no place on the dashboard API.
    pub role: Option<Role>,
    pub scope: Option<Scope>,
    /// The public id of the session this request came with.
    pub session: Option<String>,
}

impl Principal {
    pub fn can(&self, min: Role) -> bool {
        self.role.map(|r| r >= min).unwrap_or(false)
    }
    /// How the audit log names this caller.
    pub fn actor(&self) -> String {
        match self.kind {
            Kind::User => self.email.clone(),
            Kind::Key => format!("key:{}", self.name),
            Kind::Shared => "shared password".into(),
            Kind::Local => "local".into(),
        }
    }
    pub fn json(&self) -> J {
        json!({"id": self.id, "kind": self.kind.name(), "name": self.name, "email": self.email, "role": self.role.map(|r| r.name()), "scope": self.scope.map(|s| s.name())})
    }
    /// `{id, name}` as stored on documents ("created by", "last edited by").
    pub fn stamp(&self) -> J {
        json!({"id": self.id, "name": self.name})
    }
}

/// The request extension handlers read: who is calling (None on the open routes), and from where.
#[derive(Clone, Debug, Default)]
pub struct Who {
    pub principal: Option<Principal>,
    pub ip: String,
}

// ------------------------------------------------------------- the route table

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    /// No credentials are looked at (the tracker, its beacon, ingest — whose handlers ask
    /// `ingest_key` themselves because each answers a refusal in its own format).
    Open,
    /// Anyone may call it; the caller is identified when possible (`/api/me`, sign-in).
    Anyone,
    /// At least this role.
    Min(Role),
    /// The role set by `FEATHERSTAT_SQL_ROLE` (default editor).
    Sql,
    /// A person signed in to their own account: not a key, not the shared password.
    Person,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Trail {
    No,
    /// A change: recorded in the audit log under this action when it succeeds.
    Write(&'static str),
    /// Like `Write`, for answers that can be large (an export): the answer is passed
    /// through untouched, so the entry has only what the request said.
    Note(&'static str),
    /// Recorded with the statement text, whether or not it succeeds.
    Sql,
}

#[derive(Debug)]
pub struct Rule {
    pub method: &'static str,
    pub path: &'static str,
    pub access: Access,
    /// Changes state: needs the CSRF header when the caller is a browser session.
    pub mutates: bool,
    pub trail: Trail,
}

const fn read(method: &'static str, path: &'static str, access: Access) -> Rule {
    Rule { method, path, access, mutates: false, trail: Trail::No }
}
const fn write(method: &'static str, path: &'static str, access: Access, action: &'static str) -> Rule {
    Rule { method, path, access, mutates: true, trail: Trail::Write(action) }
}
const fn note(method: &'static str, path: &'static str, access: Access, action: &'static str) -> Rule {
    Rule { method, path, access, mutates: true, trail: Trail::Note(action) }
}
/// State-changing, but it writes its own audit entries (sign-in, accounts, keys).
const fn own(method: &'static str, path: &'static str, access: Access) -> Rule {
    Rule { method, path, access, mutates: true, trail: Trail::No }
}

const VIEW: Access = Access::Min(Role::Viewer);
const EDIT: Access = Access::Min(Role::Editor);
const ADMIN: Access = Access::Min(Role::Admin);

/// Every route of the server and who may call it. A route that is not listed here is
/// admin-only and a unit test fails (`every_route_has_a_rule`): add the line.
/// docs/API.md §12 is this table in prose.
pub static POLICY: &[Rule] = &[
    // ---- open: the tracker and ingest
    read("POST", "/e", Access::Open),
    read("OPTIONS", "/e", Access::Open),
    read("GET", "/t.js", Access::Open),
    read("POST", "/api/ingest/{kind}", Access::Open),
    read("OPTIONS", "/api/ingest/{kind}", Access::Open),
    read("POST", "/v1/logs", Access::Open),
    read("POST", "/v1/metrics", Access::Open),
    read("POST", "/v1/traces", Access::Open),
    // ---- sign-in
    read("GET", "/api/health", Access::Anyone),
    read("GET", "/api/me", Access::Anyone),
    own("POST", "/api/login", Access::Anyone),
    own("POST", "/api/logout", Access::Anyone),
    read("GET", "/api/setup", Access::Anyone),
    own("POST", "/api/setup", Access::Anyone),
    // ---- invitations: made by admins, accepted by whoever holds the link
    read("GET", "/api/invitations", ADMIN),
    own("POST", "/api/invitations", ADMIN),
    own("DELETE", "/api/invitations/{id}", ADMIN),
    read("GET", "/api/invitations/accept", Access::Anyone),
    own("POST", "/api/invitations/accept", Access::Anyone),
    // ---- projects and their sources (src/projects.rs): everyone signed in sees them, admins manage them
    read("GET", "/api/projects", VIEW),
    own("POST", "/api/projects", ADMIN),
    read("GET", "/api/projects/{id}", VIEW),
    own("PUT", "/api/projects/{id}", ADMIN),
    own("DELETE", "/api/projects/{id}", ADMIN),
    own("POST", "/api/projects/{id}/restore", ADMIN),
    read("GET", "/api/projects/{id}/sources", VIEW),
    own("POST", "/api/projects/{id}/sources", ADMIN),
    read("GET", "/api/sources/{id}", VIEW),
    own("PUT", "/api/sources/{id}", ADMIN),
    own("DELETE", "/api/sources/{id}", ADMIN),
    own("POST", "/api/sources/{id}/restore", ADMIN),
    read("GET", "/api/sources/{id}/keys", ADMIN),
    own("POST", "/api/sources/{id}/keys", ADMIN),
    own("DELETE", "/api/sources/{id}/keys/{key}", ADMIN),
    own("POST", "/api/sources/{id}/rotate-key", ADMIN),
    // ---- reading
    read("GET", "/api/schema", VIEW),
    read("GET", "/api/values", VIEW),
    read("POST", "/api/query", VIEW),
    read("POST", "/api/rows", VIEW),
    read("POST", "/api/funnel", VIEW),
    read("POST", "/api/retention", VIEW),
    read("POST", "/api/flow", VIEW),
    read("GET", "/api/sessions", VIEW),
    read("GET", "/api/sessions/{id}/events", VIEW),
    read("GET", "/api/traces", VIEW),
    read("GET", "/api/traces/{id}", VIEW),
    read("GET", "/api/live", VIEW),
    read("GET", "/api/perf", VIEW),
    Rule { method: "POST", path: "/api/sql", access: Access::Sql, mutates: false, trail: Trail::Sql },
    // ---- dashboards
    read("GET", "/api/dashboards", VIEW),
    read("GET", "/api/dashboards/{id}", VIEW),
    write("POST", "/api/dashboards", EDIT, "dashboard.create"),
    write("PUT", "/api/dashboards/{id}", EDIT, "dashboard.update"),
    write("DELETE", "/api/dashboards/{id}", EDIT, "dashboard.delete"),
    // ---- uptime monitors
    read("GET", "/api/monitors", VIEW),
    write("POST", "/api/monitors", EDIT, "monitor.create"),
    write("PUT", "/api/monitors/{id}", EDIT, "monitor.update"),
    write("DELETE", "/api/monitors/{id}", EDIT, "monitor.delete"),
    // ---- alerts and channels
    read("GET", "/api/alerts", VIEW),
    read("GET", "/api/alerts/state", VIEW),
    read("GET", "/api/alerts/summary", VIEW),
    read("GET", "/api/alerts/history", VIEW),
    read("POST", "/api/alerts/preview", VIEW),
    read("GET", "/api/alerts/{id}", VIEW),
    write("POST", "/api/alerts", EDIT, "alert.create"),
    write("PUT", "/api/alerts/{id}", EDIT, "alert.update"),
    write("DELETE", "/api/alerts/{id}", EDIT, "alert.delete"),
    write("POST", "/api/alerts/{id}/mute", EDIT, "alert.mute"),
    write("POST", "/api/alerts/{id}/unmute", EDIT, "alert.unmute"),
    read("GET", "/api/channels", VIEW),
    write("POST", "/api/channels", EDIT, "channel.create"),
    write("PUT", "/api/channels/{id}", EDIT, "channel.update"),
    write("DELETE", "/api/channels/{id}", EDIT, "channel.delete"),
    write("POST", "/api/channels/{id}/test", EDIT, "channel.test"),
    // ---- maintenance
    write("DELETE", "/api/perf", ADMIN, "perf.reset"),
    write("POST", "/api/admin/rebuild", ADMIN, "admin.rebuild"),
    write("POST", "/api/admin/backup", ADMIN, "admin.backup"),
    write("POST", "/api/admin/clear-cache", ADMIN, "admin.clear_cache"),
    // ---- per-project ingest rules ("sites"), ingest protection, privacy (src/protect.rs, src/privacy.rs)
    read("GET", "/api/admin/sites", ADMIN),
    write("POST", "/api/admin/sites", ADMIN, "site.create"),
    read("GET", "/api/admin/sites/{id}", ADMIN),
    write("PUT", "/api/admin/sites/{id}", ADMIN, "site.update"),
    write("DELETE", "/api/admin/sites/{id}", ADMIN, "site.delete"),
    read("GET", "/api/admin/settings", ADMIN),
    write("PUT", "/api/admin/settings", ADMIN, "settings.update"),
    read("GET", "/api/admin/ingest-stats", ADMIN),
    read("POST", "/api/admin/scrub/test", ADMIN),
    note("POST", "/api/admin/privacy/export", ADMIN, "privacy.export"),
    write("POST", "/api/admin/privacy/erase", ADMIN, "privacy.erase"),
    read("GET", "/api/admin/privacy/erasures", ADMIN),
    read("GET", "/api/admin/retention", ADMIN),
    write("POST", "/api/admin/retention/run", ADMIN, "retention.run"),
    // ---- my account
    read("GET", "/api/account", Access::Person),
    own("PUT", "/api/account", Access::Person),
    own("POST", "/api/account/password", Access::Person),
    own("DELETE", "/api/account/sessions/{id}", Access::Person),
    own("POST", "/api/account/sign-out-everywhere", Access::Person),
    // ---- users, keys, audit log
    read("GET", "/api/users", ADMIN),
    own("POST", "/api/users", ADMIN),
    own("PUT", "/api/users/{id}", ADMIN),
    own("DELETE", "/api/users/{id}", ADMIN),
    own("DELETE", "/api/users/{id}/sessions", ADMIN),
    read("GET", "/api/auth/sessions", ADMIN),
    own("DELETE", "/api/auth/sessions/{id}", ADMIN),
    read("GET", "/api/keys", ADMIN),
    own("POST", "/api/keys", ADMIN),
    own("DELETE", "/api/keys/{id}", ADMIN),
    read("GET", "/api/audit", ADMIN),
    // ---- insights (src/insights.rs)
    read("POST", "/api/insights/explain", VIEW),
    read("POST", "/api/insights/impact", VIEW),
    read("GET", "/api/insights/examples", VIEW),
    read("GET", "/api/insights/findings", VIEW),
    read("GET", "/api/insights/findings/{id}", VIEW),
    read("GET", "/api/insights/findings/{id}/alert", VIEW),
    write("POST", "/api/insights/findings/{id}/dismiss", EDIT, "insight.dismiss"),
    read("GET", "/api/insights/settings", VIEW),
    write("PUT", "/api/insights/settings", EDIT, "insights.settings"),
    write("POST", "/api/insights/scan", EDIT, "insights.scan"),
];

/// What a route that is missing from `POLICY` gets: closed to everyone but admins.
static UNLISTED: Rule = Rule { method: "*", path: "*", access: ADMIN, mutates: true, trail: Trail::Write("unlisted") };

static RULES: LazyLock<HashMap<&'static str, Vec<&'static Rule>>> = LazyLock::new(|| {
    let mut m: HashMap<&'static str, Vec<&'static Rule>> = HashMap::new();
    for r in POLICY {
        m.entry(r.path).or_default().push(r);
    }
    m
});

/// The rule for a route, by method and the route's pattern (`/api/alerts/{id}`).
pub fn rule_for(method: &str, matched: &str) -> Option<&'static Rule> {
    let method = if method == "HEAD" { "GET" } else { method };
    RULES.get(matched)?.iter().find(|r| r.method == method).copied()
}

/// May this caller use a route with this access level? `Err` carries the role it needs.
pub fn allowed(access: Access, who: Option<&Principal>, sql_role: Role) -> Result<(), Deny> {
    let need = match access {
        Access::Open | Access::Anyone => return Ok(()),
        Access::Min(r) => r,
        Access::Sql => sql_role,
        Access::Person => {
            return match who {
                None => Err(Deny::SignIn),
                Some(p) if p.kind == Kind::User => Ok(()),
                Some(_) => Err(Deny::PersonOnly),
            };
        }
    };
    match who {
        None => Err(Deny::SignIn),
        Some(p) if p.can(need) => Ok(()),
        Some(p) => Err(Deny::Role { has: p.role, needs: need, key: p.kind == Kind::Key }),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Deny {
    SignIn,
    PersonOnly,
    Role { has: Option<Role>, needs: Role, key: bool },
}

impl Deny {
    pub fn response(&self) -> Response {
        match self {
            Deny::SignIn => (StatusCode::UNAUTHORIZED, Json(json!({"error": "Sign in first.", "code": "unauthenticated"}))).into_response(),
            Deny::PersonOnly => (StatusCode::FORBIDDEN, Json(json!({"error": "This is only for people signed in to their own account.", "code": "forbidden"}))).into_response(),
            Deny::Role { has, needs, key } => {
                let msg = match (key, has) {
                    (true, Some(_)) => format!("This API key can only read. This needs a key with the admin scope, or a person with the {} role.", needs.name()),
                    (true, None) => "This API key can only send data.".to_string(),
                    (false, Some(h)) => format!("Your role ({}) does not allow this. It needs the {} role: ask an admin.", h.name(), needs.name()),
                    (false, None) => "You are not allowed to do this.".to_string(),
                };
                (StatusCode::FORBIDDEN, Json(json!({"error": msg, "code": "forbidden", "needs": needs.name()}))).into_response()
            }
        }
    }
}

// ------------------------------------------------------------------- hashing

pub type Hash = [u8; 32];

pub fn sha(s: &str) -> Hash {
    let d = Sha256::digest(s.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    out
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

fn unhex(s: &str) -> Option<Hash> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Compare two digests without stopping at the first difference.
pub fn ct_eq(a: &Hash, b: &Hash) -> bool {
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Compare two secrets in constant time (by their digests, so lengths do not leak either).
pub fn secret_eq(a: &str, b: &str) -> bool {
    ct_eq(&sha(a), &sha(b))
}

/// 256 random bits as hex, with a prefix that says what it is.
pub fn new_token(prefix: &str) -> String {
    format!("{prefix}{}", hex(&rand::random::<[u8; 32]>()))
}

fn new_id() -> String {
    hex(&rand::random::<[u8; 6]>())
}

/// Argon2id with a random salt, as a PHC string (`$argon2id$v=19$m=…`).
pub fn hash_password(password: &str) -> Result<String> {
    use argon2::password_hash::PasswordHasher;
    Ok(argon2::Argon2::default().hash_password(password.as_bytes()).map_err(|e| anyhow!("could not hash the password: {e}"))?.to_string())
}

pub fn verify_password(password: &str, phc: &str) -> bool {
    use argon2::password_hash::{phc::PasswordHash, PasswordVerifier};
    match PasswordHash::new(phc) {
        Ok(h) => argon2::Argon2::default().verify_password(password.as_bytes(), &h).is_ok(),
        Err(_) => false,
    }
}

/// Verified against when the email is unknown, so that answer takes as long as a wrong password.
pub static DUMMY: LazyLock<String> = LazyLock::new(|| hash_password("featherstat-no-such-user").unwrap_or_default());

pub fn check_password_rules(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD {
        bail!("The password needs at least {MIN_PASSWORD} characters.");
    }
    if password.len() > MAX_PASSWORD {
        bail!("The password is too long (at most {MAX_PASSWORD} characters).");
    }
    Ok(())
}

pub fn clean_email(email: &str) -> Result<String> {
    let e = email.trim().to_lowercase();
    let ok = e.len() <= 254 && !e.contains(char::is_whitespace) && matches!(e.split_once('@'), Some((l, d)) if !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.'));
    if !ok {
        bail!("That does not look like an email address.");
    }
    Ok(e)
}

// --------------------------------------------------------------- rate limiting

const FORGET_MS: Ms = 3_600_000;
const BACKOFF_BASE_MS: Ms = 30_000;
const BACKOFF_MAX_MS: Ms = 15 * 60_000;
/// Failures allowed before the waits begin: for one account from one address, for one
/// account from anywhere, and for one address across all accounts.
pub const FREE_PAIR: u32 = 5;
pub const FREE_ACCOUNT: u32 = 20;
pub const FREE_IP: u32 = 30;

#[derive(Default, Clone, Copy)]
struct Slot {
    fails: u32,
    last: Ms,
    until: Ms,
}

/// Failed sign-ins, counted in memory. After the free attempts each further failure
/// locks the key for 30 s, 1 min, 2 min … up to 15 min; an hour without a failure forgets it.
#[derive(Default)]
pub struct Limiter {
    map: HashMap<String, Slot>,
}

pub fn backoff_ms(fails: u32, free: u32) -> Ms {
    if fails < free {
        return 0;
    }
    BACKOFF_BASE_MS.saturating_mul(1 << (fails - free).min(10)).min(BACKOFF_MAX_MS)
}

impl Limiter {
    /// The time until which any of these keys is locked, if one is.
    pub fn blocked(&mut self, keys: &[String], now: Ms) -> Option<Ms> {
        keys.iter().filter_map(|k| self.map.get(k)).filter(|s| now - s.last < FORGET_MS && s.until > now).map(|s| s.until).max()
    }
    pub fn fail(&mut self, key: &str, free: u32, now: Ms) {
        if self.map.len() > 20_000 {
            self.map.retain(|_, s| now - s.last < FORGET_MS);
        }
        let s = self.map.entry(key.to_string()).or_default();
        if now - s.last >= FORGET_MS {
            s.fails = 0;
        }
        s.fails += 1;
        s.last = now;
        s.until = now + backoff_ms(s.fails, free);
    }
    pub fn clear(&mut self, key: &str) {
        self.map.remove(key);
    }
}

pub fn limiter_keys(account: &str, ip: &str) -> [String; 3] {
    [format!("pair:{account}|{ip}"), format!("acct:{account}"), format!("ip:{ip}")]
}

// ---------------------------------------------------------------------- store

/// A person with a login. One server is one team: the role is the person's role, everywhere.
#[derive(Clone, Debug)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: Role,
    pub pw: String,
    /// Cannot sign in; existing sessions stop working.
    pub disabled: bool,
    pub created_at: Ms,
    pub updated_at: Ms,
}

impl User {
    pub fn json(&self) -> J {
        json!({"id": self.id, "email": self.email, "name": self.name, "role": self.role.name(), "disabled": self.disabled, "created_at": self.created_at, "updated_at": self.updated_at})
    }
}

pub struct Session {
    pub hash: Hash,
    /// A user id, or `shared` for the shared-password login.
    pub user_id: String,
    pub created: Ms,
    pub last_seen: AtomicI64,
    pub ua: String,
    pub ip: String,
    dirty: AtomicBool,
}

impl Session {
    /// What the API calls this session (the token itself is never stored or shown).
    pub fn id(&self) -> String {
        hex(&self.hash[..8])
    }
    /// Sliding: `idle` after the last request, and never later than 90 days after sign-in.
    pub fn expires(&self, idle: Ms) -> Ms {
        (self.last_seen.load(Ordering::Relaxed) + idle).min(self.created + SESSION_MAX_MS)
    }
    pub fn json(&self, idle: Ms, current: Option<&str>) -> J {
        let id = self.id();
        json!({"id": id, "user_id": self.user_id, "created_at": self.created, "last_seen": self.last_seen.load(Ordering::Relaxed), "expires_at": self.expires(idle),
               "user_agent": self.ua, "ip": self.ip, "current": current == Some(id.as_str())})
    }
}

pub struct ApiKey {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    /// Ingest keys: the project (its slug) this key writes to. A key of a source always
    /// has it; a key from before sources may have it (then it decides the project only).
    pub site: Option<String>,
    /// Ingest keys: the source (its UUID) this key belongs to. It decides project and source.
    pub source: Option<String>,
    pub hash: Hash,
    /// The first characters of the key, to tell keys apart in the list.
    pub prefix: String,
    pub created_at: Ms,
    pub created_by: String,
    pub last_used: AtomicI64,
    pub revoked_at: AtomicI64,
    dirty: AtomicBool,
}

impl ApiKey {
    pub fn active(&self) -> bool {
        self.revoked_at.load(Ordering::Relaxed) == 0
    }
    pub fn json(&self) -> J {
        let z = |v: i64| if v == 0 { J::Null } else { json!(v) };
        json!({"id": self.id, "name": self.name, "scope": self.scope.name(), "project": self.site, "site": self.site, "source": self.source, "prefix": self.prefix, "created_at": self.created_at, "created_by": self.created_by,
               "last_used": z(self.last_used.load(Ordering::Relaxed)), "revoked_at": z(self.revoked_at.load(Ordering::Relaxed)), "builtin": false})
    }
}

/// What an ingest handler learns about the key a request came with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInfo {
    /// The key's id; `open` in demo mode (no key needed), `env` for FEATHERSTAT_INGEST_TOKEN.
    pub id: String,
    pub name: String,
    pub scope: Scope,
    /// The project (slug) everything sent with this key is filed under. None: the sender
    /// names it (FEATHERSTAT_INGEST_TOKEN, a key without project, demo mode).
    pub site: Option<String>,
    /// The source (slug) everything sent with this key is filed under. None: the row's
    /// own `platform` / `service` is its source.
    pub origin: Option<String>,
    /// A website source's allowed page hosts (empty: any).
    pub domains: Vec<String>,
}

impl KeyInfo {
    /// A key with a project writes that project only: whatever `site` an event names
    /// is replaced by the key's (the sender cannot file data under another project).
    /// Returns how many named a different one.
    pub fn claim_site(&self, events: &mut [J]) -> usize {
        let Some(site) = &self.site else { return 0 };
        let mut overridden = 0;
        for e in events.iter_mut() {
            if let Some(o) = e.as_object_mut() {
                if matches!(o.get("site").and_then(|v| v.as_str()), Some(s) if !s.is_empty() && s != site) {
                    overridden += 1;
                }
                o.insert("site".into(), json!(site));
            }
        }
        overridden
    }
}

/// Why an ingest request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngestDenied(pub StatusCode, pub &'static str);

/// The account tables of the database. Created on demand (never in `schema::ddl`: that
/// would change the schema signature and rebuild every rollup). The columns after the
/// first seven / ten are later additions and are added to tables that lack them.
pub const DDL: &str = "CREATE TABLE IF NOT EXISTS meta_auth_users (id VARCHAR, email VARCHAR, name VARCHAR, role VARCHAR, pw VARCHAR, created_at BIGINT, updated_at BIGINT);
ALTER TABLE meta_auth_users ADD COLUMN IF NOT EXISTS disabled BOOLEAN;
CREATE TABLE IF NOT EXISTS meta_auth_sessions (hash VARCHAR, user_id VARCHAR, created_at BIGINT, last_seen BIGINT, expires_at BIGINT, ua VARCHAR, ip VARCHAR);
CREATE TABLE IF NOT EXISTS meta_auth_keys (id VARCHAR, name VARCHAR, scope VARCHAR, site VARCHAR, hash VARCHAR, prefix VARCHAR, created_at BIGINT, created_by VARCHAR, last_used BIGINT, revoked_at BIGINT);
ALTER TABLE meta_auth_keys ADD COLUMN IF NOT EXISTS source VARCHAR;
CREATE TABLE IF NOT EXISTS meta_auth_invites (id VARCHAR, hash VARCHAR, email VARCHAR, role VARCHAR, created_by VARCHAR, created_at BIGINT, expires_at BIGINT, accepted_at BIGINT, accepted_by VARCHAR, revoked_at BIGINT);";

/// The tables, on a plain connection.
pub mod store {
    use super::*;

    pub fn ensure(conn: &Connection) -> Result<()> {
        conn.execute_batch(DDL)?;
        conn.execute_batch(crate::audit::DDL)?;
        Ok(())
    }

    pub fn users(conn: &Connection) -> Result<Vec<User>> {
        let t = run(conn, "SELECT id, email, name, role, pw, disabled, created_at, updated_at FROM meta_auth_users ORDER BY created_at")?;
        Ok(t.rows
            .iter()
            .map(|r| User { id: r[0].key(), email: r[1].key(), name: r[2].key(), role: Role::parse(&r[3].key()).unwrap_or(Role::Viewer), pw: r[4].key(), disabled: matches!(r[5], crate::db::V::B(true)), created_at: r[6].as_i64().unwrap_or(0), updated_at: r[7].as_i64().unwrap_or(0) })
            .collect())
    }

    pub fn put_user(conn: &Connection, u: &User) -> Result<()> {
        conn.execute_batch("BEGIN TRANSACTION;")?;
        let res = (|| -> Result<()> {
            conn.execute("DELETE FROM meta_auth_users WHERE id = ?", [&u.id])?;
            conn.execute("INSERT INTO meta_auth_users (id, email, name, role, pw, created_at, updated_at, disabled) VALUES (?, ?, ?, ?, ?, ?, ?, ?)", duckdb::params![u.id, u.email, u.name, u.role.name(), u.pw, u.created_at, u.updated_at, u.disabled])?;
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

    /// Checks and creates a user: the one place the rules for a new account live.
    pub fn new_user(existing: &[User], email: &str, name: &str, role: Role, password: &str) -> Result<User> {
        let email = clean_email(email)?;
        if existing.iter().any(|u| u.email == email) {
            bail!("There is already an account for {email}.");
        }
        check_password_rules(password)?;
        let name = name.trim();
        let name = if name.is_empty() { email.split('@').next().unwrap_or("").to_string() } else { name.chars().take(80).collect() };
        let now = now_ms();
        Ok(User { id: format!("u{}", new_id()), email, name, role, pw: hash_password(password)?, disabled: false, created_at: now, updated_at: now })
    }
}

#[derive(Default)]
struct Inner {
    users: HashMap<String, User>,
    sessions: HashMap<Hash, Arc<Session>>,
    keys: HashMap<Hash, Arc<ApiKey>>,
}

pub struct Auth {
    /// The database the accounts live in: the server's one database.
    pub db: Arc<Db>,
    inner: RwLock<Inner>,
    /// One writer to the auth tables at a time.
    write: Mutex<()>,
    pub limiter: Mutex<Limiter>,
    /// The audit log's queue (shared with `App::audit`).
    pub audit: Arc<Audit>,
    /// Asked for when the first admin is created from another machine.
    pub setup_token: String,
    /// The operator chose the setup token (FEATHERSTAT_SETUP_TOKEN): it is not repeated in the log.
    setup_token_given: bool,
    /// FEATHERSTAT_PASSWORD (deprecated): its digest and the role it signs in with.
    shared: Option<(Hash, Role)>,
    /// FEATHERSTAT_INGEST_TOKEN: a built-in ingest key.
    env_ingest: Option<Hash>,
    /// `--demo`: open to this machine, no sign-in, no ingest key.
    pub demo: bool,
    /// The server listens on loopback only.
    #[allow(dead_code)]
    bind_loopback: bool,
    pub sql_role: Role,
    pub idle_ms: Ms,
    pub audit_days: u32,
    /// Password hashing is deliberately expensive: at most two at a time.
    pub hashing: tokio::sync::Semaphore,
}

pub struct Settings<'a> {
    pub password: Option<&'a str>,
    pub ingest_token: Option<&'a str>,
    pub bind: &'a str,
    pub demo: bool,
    pub args: &'a AuthArgs,
}

const LAST_ADMIN: &str = "This is the only admin who can sign in. Make someone else an admin first.";

impl Auth {
    /// Read users, live sessions and keys into memory.
    pub fn open(db: Arc<Db>, s: Settings) -> Result<Auth> {
        let conn = db.connect()?;
        store::ensure(&conn)?;
        let now = now_ms();
        let idle_ms = s.args.session_days.clamp(1, 90) as Ms * DAY_MS;
        let inner = Self::load(&conn, idle_ms, now)?;
        drop(conn);
        let bind_loopback = s.bind == "localhost" || s.bind.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false);
        Ok(Auth {
            db,
            inner: RwLock::new(inner),
            write: Mutex::new(()),
            limiter: Mutex::new(Limiter::default()),
            audit: Arc::new(Audit::default()),
            setup_token_given: s.args.setup_token.as_deref().map(|t| !t.trim().is_empty()).unwrap_or(false),
            setup_token: s.args.setup_token.clone().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| hex(&rand::random::<[u8; 12]>())),
            shared: s.password.map(|p| (sha(p), Role::parse(&s.args.password_role).unwrap_or(Role::Admin))),
            env_ingest: s.ingest_token.map(sha),
            demo: s.demo,
            bind_loopback,
            sql_role: Role::parse(&s.args.sql_role).unwrap_or(Role::Editor),
            idle_ms,
            audit_days: s.args.audit_days,
            hashing: tokio::sync::Semaphore::new(2),
        })
    }

    fn load(conn: &duckdb::Connection, idle_ms: Ms, now: Ms) -> Result<Inner> {
        let mut inner = Inner::default();
        for u in store::users(&conn)? {
            inner.users.insert(u.id.clone(), u);
        }
        let t = run(&conn, "SELECT hash, user_id, created_at, last_seen, ua, ip FROM meta_auth_sessions")?;
        for r in &t.rows {
            let Some(hash) = unhex(&r[0].key()) else { continue };
            let sess = Session { hash, user_id: r[1].key(), created: r[2].as_i64().unwrap_or(0), last_seen: AtomicI64::new(r[3].as_i64().unwrap_or(0)), ua: r[4].key(), ip: r[5].key(), dirty: AtomicBool::new(false) };
            if sess.expires(idle_ms) > now {
                inner.sessions.insert(hash, Arc::new(sess));
            }
        }
        let t = run(&conn, "SELECT id, name, scope, site, hash, prefix, created_at, created_by, last_used, revoked_at, source FROM meta_auth_keys")?;
        for r in &t.rows {
            let (Some(hash), Some(scope)) = (unhex(&r[4].key()), Scope::parse(&r[2].key())) else { continue };
            let site = Some(r[3].key()).filter(|s| !s.is_empty());
            let source = Some(r[10].key()).filter(|s| !s.is_empty());
            let key = ApiKey { id: r[0].key(), name: r[1].key(), scope, site, source, hash, prefix: r[5].key(), created_at: r[6].as_i64().unwrap_or(0), created_by: r[7].key(), last_used: AtomicI64::new(r[8].as_i64().unwrap_or(0)), revoked_at: AtomicI64::new(r[9].as_i64().unwrap_or(0)), dirty: AtomicBool::new(false) };
            inner.keys.insert(hash, Arc::new(key));
        }
        Ok(inner)
    }

    /// Another node of the cluster changed the tables. New audit entries go after its last one.
    pub fn reload(&self) -> Result<()> {
        let _w = self.write.lock();
        let conn = self.db.connect()?;
        *self.inner.write() = Self::load(&conn, self.idle_ms, now_ms())?;
        self.audit.reseed(&conn)
    }

    // ---- reading

    pub fn has_users(&self) -> bool {
        !self.inner.read().users.is_empty()
    }
    /// Setup is done: there is an admin who can sign in.
    pub fn has_admin(&self) -> bool {
        self.inner.read().users.values().any(|u| u.role == Role::Admin && !u.disabled)
    }
    pub fn shared_password(&self) -> Option<Role> {
        self.shared.map(|(_, r)| r)
    }
    pub fn shared_matches(&self, given: &str) -> bool {
        matches!(&self.shared, Some((h, _)) if ct_eq(h, &sha(given)))
    }
    #[allow(dead_code)]
    pub fn bind_loopback(&self) -> bool {
        self.bind_loopback
    }
    pub fn setup_token_shown(&self) -> String {
        if self.setup_token_given { "the one set in FEATHERSTAT_SETUP_TOKEN".to_string() } else { self.setup_token.clone() }
    }
    pub fn users(&self) -> Vec<User> {
        let mut v: Vec<User> = self.inner.read().users.values().cloned().collect();
        v.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.email.cmp(&b.email)));
        v
    }
    pub fn user(&self, id: &str) -> Option<User> {
        self.inner.read().users.get(id).cloned()
    }
    pub fn user_by_email(&self, email: &str) -> Option<User> {
        self.inner.read().users.values().find(|u| u.email == email).cloned()
    }
    pub fn sessions(&self) -> Vec<Arc<Session>> {
        let now = now_ms();
        let mut v: Vec<Arc<Session>> = self.inner.read().sessions.values().filter(|s| s.expires(self.idle_ms) > now).cloned().collect();
        v.sort_by_key(|s| -s.last_seen.load(Ordering::Relaxed));
        v
    }
    /// Every key, newest first.
    pub fn keys(&self) -> Vec<Arc<ApiKey>> {
        let mut v: Vec<Arc<ApiKey>> = self.inner.read().keys.values().cloned().collect();
        v.sort_by_key(|k| -k.created_at);
        v
    }
    pub fn has_env_ingest(&self) -> bool {
        self.env_ingest.is_some()
    }

    // ---- authentication (memory only: this runs on every request)

    /// The session a cookie token belongs to, if it is still valid, and its user
    /// (None: the shared-password login). Marks it as seen.
    pub fn session(&self, token: &str, now: Ms) -> Option<(Arc<Session>, Option<User>)> {
        let hash = sha(token);
        let inner = self.inner.read();
        let s = inner.sessions.get(&hash)?;
        if s.expires(self.idle_ms) <= now {
            return None;
        }
        let user = if s.user_id == "shared" {
            // a shared-password session dies with the setting
            self.shared?;
            None
        } else {
            Some(inner.users.get(&s.user_id).filter(|u| !u.disabled)?.clone())
        };
        // written to the database by `flush`, not here
        if now - s.last_seen.swap(now, Ordering::Relaxed) > 60_000 {
            s.dirty.store(true, Ordering::Relaxed);
        }
        Some((s.clone(), user))
    }

    /// The key a bearer token is, if it is one and has not been revoked. Marks it as used.
    pub fn key(&self, token: &str, now: Ms) -> Option<Arc<ApiKey>> {
        let hash = sha(token);
        let k = self.inner.read().keys.get(&hash).cloned()?;
        if !k.active() {
            return None;
        }
        if now - k.last_used.swap(now, Ordering::Relaxed) > 60_000 {
            k.dirty.store(true, Ordering::Relaxed);
        }
        Some(k)
    }

    fn is_env_ingest(&self, token: &str) -> bool {
        matches!(&self.env_ingest, Some(h) if ct_eq(h, &sha(token)))
    }

    /// Which key does this ingest request come with? The key decides project and source:
    /// the sender cannot choose another. Without `--demo` there is no ingest without a
    /// key. One hash and one map lookup (two for a source key: its project and source).
    pub fn ingest_key(&self, token: Option<&str>, projects: &crate::projects::Registry) -> Result<KeyInfo, IngestDenied> {
        if let Some(k) = token.and_then(|t| self.key(t, now_ms())) {
            if !k.scope.may_ingest() {
                return Err(IngestDenied(StatusCode::UNAUTHORIZED, "bad ingest token: this API key cannot send data (it needs the ingest scope)"));
            }
            let (site, origin, domains) = match &k.source {
                Some(src) => {
                    let (p, s, d) = projects.route(src).map_err(|why| IngestDenied(StatusCode::FORBIDDEN, why))?;
                    (Some(p), Some(s), d)
                }
                None => (k.site.clone(), None, Vec::new()),
            };
            return Ok(KeyInfo { id: k.id.clone(), name: k.name.clone(), scope: k.scope, site, origin, domains });
        }
        if token.map(|t| self.is_env_ingest(t)).unwrap_or(false) {
            return Ok(KeyInfo { id: "env".into(), name: "FEATHERSTAT_INGEST_TOKEN".into(), scope: Scope::Ingest, site: None, origin: None, domains: Vec::new() });
        }
        if self.demo {
            return Ok(KeyInfo { id: "open".into(), name: "open".into(), scope: Scope::Ingest, site: None, origin: None, domains: Vec::new() });
        }
        Err(IngestDenied(StatusCode::UNAUTHORIZED, if token.is_some() { "bad ingest token: unknown or revoked key" } else { "bad ingest token: send Authorization: Bearer <an ingest key> (the tracker: data-key on the script tag)" }))
    }

    // ---- changes (database first, then memory)

    fn tx(&self, f: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
        let conn = self.db.connect()?;
        let _g = self.db.gate.read();
        f(&conn)
    }

    pub fn create_user(&self, email: &str, name: &str, role: Role, password: &str) -> Result<User> {
        let _w = self.write.lock();
        let u = store::new_user(&self.users(), email, name, role, password)?;
        self.tx(|c| store::put_user(c, &u))?;
        self.inner.write().users.insert(u.id.clone(), u.clone());
        Ok(u)
    }

    /// Change a login: name, email, role, password, disabled. The server always keeps one
    /// admin who can sign in: the last one cannot be demoted or disabled. A new password
    /// or being disabled signs the login out everywhere (except `keep`, the session
    /// making the change); a new role applies at once to open sessions.
    pub fn update_user(&self, id: &str, name: Option<&str>, email: Option<&str>, role: Option<Role>, password: Option<&str>, disabled: Option<bool>, keep: Option<&str>) -> Result<User> {
        let _w = self.write.lock();
        let all = self.users();
        let mut u = all.iter().find(|u| u.id == id).cloned().ok_or_else(|| anyhow!("no such user"))?;
        let mut sign_out = false;
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            u.name = n.chars().take(80).collect();
        }
        if let Some(e) = email {
            let e = clean_email(e)?;
            if all.iter().any(|o| o.email == e && o.id != u.id) {
                bail!("There is already an account for {e}.");
            }
            u.email = e;
        }
        let (role, off) = (role.unwrap_or(u.role), disabled.unwrap_or(u.disabled));
        let other_admins = all.iter().filter(|o| o.id != u.id && o.role == Role::Admin && !o.disabled).count();
        if u.role == Role::Admin && !u.disabled && (role != Role::Admin || off) && other_admins == 0 {
            bail!("{LAST_ADMIN}");
        }
        if off && !u.disabled {
            sign_out = true;
        }
        u.role = role;
        u.disabled = off;
        if let Some(p) = password {
            check_password_rules(p)?;
            u.pw = hash_password(p)?;
            sign_out = true;
        }
        u.updated_at = now_ms();
        let dropped: Vec<Hash> = if sign_out { self.inner.read().sessions.values().filter(|s| s.user_id == u.id && Some(s.id().as_str()) != keep).map(|s| s.hash).collect() } else { Vec::new() };
        self.tx(|c| {
            store::put_user(c, &u)?;
            for h in &dropped {
                c.execute("DELETE FROM meta_auth_sessions WHERE hash = ?", [hex(h)])?;
            }
            Ok(())
        })?;
        let mut inner = self.inner.write();
        for h in &dropped {
            inner.sessions.remove(h);
        }
        inner.users.insert(u.id.clone(), u.clone());
        Ok(u)
    }

    /// Remove a login and its sessions. Never the last admin who can sign in.
    pub fn delete_user(&self, id: &str) -> Result<User> {
        let _w = self.write.lock();
        let all = self.users();
        let u = all.iter().find(|u| u.id == id).cloned().ok_or_else(|| anyhow!("no such user"))?;
        if u.role == Role::Admin && !u.disabled && all.iter().filter(|o| o.role == Role::Admin && !o.disabled).count() == 1 {
            bail!("{LAST_ADMIN}");
        }
        self.tx(|c| {
            c.execute("DELETE FROM meta_auth_users WHERE id = ?", [id])?;
            c.execute("DELETE FROM meta_auth_sessions WHERE user_id = ?", [id])?;
            Ok(())
        })?;
        let mut inner = self.inner.write();
        inner.users.remove(id);
        inner.sessions.retain(|_, s| s.user_id != id);
        Ok(u)
    }

    /// Start a session; returns the cookie token (stored only as its SHA-256).
    pub fn new_session(&self, user_id: &str, ua: &str, ip: &str) -> Result<String> {
        let token = new_token("");
        let now = now_ms();
        let s = Session { hash: sha(&token), user_id: user_id.to_string(), created: now, last_seen: AtomicI64::new(now), ua: ua.chars().take(300).collect(), ip: ip.to_string(), dirty: AtomicBool::new(false) };
        let _w = self.write.lock();
        self.tx(|c| {
            c.execute("INSERT INTO meta_auth_sessions VALUES (?, ?, ?, ?, ?, ?, ?)", duckdb::params![hex(&s.hash), s.user_id, now, now, s.expires(self.idle_ms), s.ua, s.ip])?;
            Ok(())
        })?;
        self.inner.write().sessions.insert(s.hash, Arc::new(s));
        Ok(token)
    }

    /// End every session the predicate picks; returns how many.
    pub fn revoke_sessions(&self, pick: impl Fn(&Session) -> bool) -> Result<usize> {
        let _w = self.write.lock();
        let dropped: Vec<Hash> = self.inner.read().sessions.values().filter(|s| pick(s)).map(|s| s.hash).collect();
        if dropped.is_empty() {
            return Ok(0);
        }
        self.tx(|c| {
            for h in &dropped {
                c.execute("DELETE FROM meta_auth_sessions WHERE hash = ?", [hex(h)])?;
            }
            Ok(())
        })?;
        let mut inner = self.inner.write();
        for h in &dropped {
            inner.sessions.remove(h);
        }
        Ok(dropped.len())
    }

    pub fn revoke_token(&self, token: &str) -> Result<usize> {
        let hash = sha(token);
        self.revoke_sessions(|s| s.hash == hash)
    }

    /// Make a key. The returned token is shown once; only its SHA-256 is kept. `source`
    /// (a source's UUID) makes it that source's ingest key; `site` alone limits an ingest
    /// key to one project.
    pub fn create_key(&self, name: &str, scope: Scope, site: Option<&str>, source: Option<&str>, by: &str) -> Result<(String, Arc<ApiKey>)> {
        let name: String = name.trim().chars().take(80).collect();
        if name.is_empty() {
            bail!("Give the key a name, so you can tell later what uses it.");
        }
        let site = site.map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(120).collect::<String>());
        let source = source.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        if (site.is_some() || source.is_some()) && scope != Scope::Ingest {
            bail!("Only ingest keys can be limited to one project or source.");
        }
        let token = new_token(&format!("fs_{}_", scope.name()));
        let key = ApiKey {
            id: format!("k{}", new_id()),
            name,
            scope,
            site,
            source,
            hash: sha(&token),
            prefix: token.chars().take(scope.name().len() + 4 + 6).collect(),
            created_at: now_ms(),
            created_by: by.to_string(),
            last_used: AtomicI64::new(0),
            revoked_at: AtomicI64::new(0),
            dirty: AtomicBool::new(false),
        };
        let _w = self.write.lock();
        self.tx(|c| {
            c.execute(
                "INSERT INTO meta_auth_keys (id, name, scope, site, hash, prefix, created_at, created_by, last_used, revoked_at, source) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, 0, ?)",
                duckdb::params![key.id, key.name, scope.name(), key.site.clone().unwrap_or_default(), hex(&key.hash), key.prefix, key.created_at, key.created_by, key.source.clone().unwrap_or_default()],
            )?;
            Ok(())
        })?;
        let key = Arc::new(key);
        self.inner.write().keys.insert(key.hash, key.clone());
        Ok((token, key))
    }

    pub fn revoke_key(&self, id: &str) -> Result<Arc<ApiKey>> {
        let _w = self.write.lock();
        let key = self.inner.read().keys.values().find(|k| k.id == id).cloned().ok_or_else(|| anyhow!("no such key"))?;
        if key.active() {
            let now = now_ms();
            self.tx(|c| {
                c.execute("UPDATE meta_auth_keys SET revoked_at = ? WHERE id = ?", duckdb::params![now, id])?;
                Ok(())
            })?;
            key.revoked_at.store(now, Ordering::Relaxed);
        }
        Ok(key)
    }

    /// Write "last seen" / "last used" times that moved, drop expired sessions, and write
    /// queued audit entries.
    pub fn flush(&self) -> Result<()> {
        let now = now_ms();
        let _w = self.write.lock();
        let (seen, used, expired): (Vec<(Hash, Ms, Ms)>, Vec<(String, Ms)>, Vec<Hash>) = {
            let inner = self.inner.read();
            (
                inner.sessions.values().filter(|s| s.dirty.swap(false, Ordering::Relaxed)).map(|s| (s.hash, s.last_seen.load(Ordering::Relaxed), s.expires(self.idle_ms))).collect(),
                inner.keys.values().filter(|k| k.dirty.swap(false, Ordering::Relaxed)).map(|k| (k.id.clone(), k.last_used.load(Ordering::Relaxed))).collect(),
                inner.sessions.values().filter(|s| s.expires(self.idle_ms) <= now).map(|s| s.hash).collect(),
            )
        };
        let conn = self.db.connect()?;
        let _g = self.db.gate.read();
        for (h, seen, exp) in &seen {
            conn.execute("UPDATE meta_auth_sessions SET last_seen = ?, expires_at = ? WHERE hash = ?", duckdb::params![seen, exp, hex(h)])?;
        }
        for (id, used) in &used {
            conn.execute("UPDATE meta_auth_keys SET last_used = ? WHERE id = ?", duckdb::params![used, id])?;
        }
        if !expired.is_empty() {
            conn.execute("DELETE FROM meta_auth_sessions WHERE expires_at <= ?", [now])?;
            let mut inner = self.inner.write();
            for h in &expired {
                inner.sessions.remove(h);
            }
        }
        self.audit.flush(&conn)?;
        Ok(())
    }
}

// ------------------------------------------------------------- request helpers

fn h<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let v = h(headers, "authorization");
    let t = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer "))?.trim();
    (!t.is_empty()).then_some(t)
}

pub fn cookie_token(headers: &HeaderMap) -> Option<&str> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|c| c.split(';')).filter_map(|p| p.trim().strip_prefix("fs_session=")).find(|t| !t.is_empty())
}

const FORWARD_HEADERS: [&str; 7] = ["x-forwarded-for", "forwarded", "x-real-ip", "x-forwarded-host", "x-forwarded-proto", "cf-connecting-ip", "fly-client-ip"];

fn host_is_loopback(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map(|(n, _)| n).unwrap_or(host),
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

/// The request came straight from this machine: a loopback peer, no proxy in between
/// (a reverse proxy on the same host also connects from loopback, but adds forwarding
/// headers), addressed as localhost (which a DNS-rebinding page cannot be).
pub fn direct_local(headers: &HeaderMap, peer: Option<IpAddr>) -> bool {
    peer.map(|p| p.to_canonical().is_loopback()).unwrap_or(false) && FORWARD_HEADERS.iter().all(|n| !headers.contains_key(*n)) && host_is_loopback(h(headers, "host"))
}

pub fn client_ip(trusted: &crate::trust::Trusted, headers: &HeaderMap, peer: Option<IpAddr>) -> String {
    match peer {
        Some(p) => trusted.client_ip(p, |name| h(headers, name)),
        None => String::new(),
    }
}

/// Did the browser reach us over HTTPS? The server itself speaks HTTP; a proxy says so
/// in `X-Forwarded-Proto`, believed only from a trusted proxy.
pub fn is_https(trusted: &crate::trust::Trusted, headers: &HeaderMap, peer: Option<IpAddr>) -> bool {
    let via_proxy = peer.map(|p| trusted.contains(p)).unwrap_or(false) && h(headers, "x-forwarded-proto").split(',').next().unwrap_or("").trim().eq_ignore_ascii_case("https");
    via_proxy || crate::notify::settings().public_url.as_deref().map(|u| u.starts_with("https://")).unwrap_or(false)
}

pub fn session_cookie(token: &str, secure: bool) -> String {
    format!("{COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{}", SESSION_MAX_MS / 1000, if secure { "; Secure" } else { "" })
}
pub fn clear_cookie(secure: bool) -> String {
    format!("{COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{}", if secure { "; Secure" } else { "" })
}

#[derive(Debug, PartialEq, Eq)]
pub enum BadCredentials {
    Key,
}

/// Who is calling: an API key (`Authorization: Bearer`), else a session cookie, else — in
/// demo mode — the machine itself. A bearer token that is not a valid key is an error,
/// not "nobody": a script must not silently fall back.
pub fn identify(auth: &Auth, headers: &HeaderMap, peer: Option<IpAddr>) -> Result<Option<Principal>, BadCredentials> {
    let now = now_ms();
    if let Some(t) = bearer(headers) {
        if let Some(k) = auth.key(t, now) {
            return Ok(Some(Principal { kind: Kind::Key, id: k.id.clone(), name: k.name.clone(), email: String::new(), role: k.scope.role(), scope: Some(k.scope), session: None }));
        }
        if auth.is_env_ingest(t) {
            return Ok(Some(Principal { kind: Kind::Key, id: "env".into(), name: "FEATHERSTAT_INGEST_TOKEN".into(), email: String::new(), role: None, scope: Some(Scope::Ingest), session: None }));
        }
        return Err(BadCredentials::Key);
    }
    if let Some((s, user)) = cookie_token(headers).and_then(|t| auth.session(t, now)) {
        return Ok(Some(match user {
            Some(u) => Principal { kind: Kind::User, id: u.id, name: u.name, email: u.email, role: Some(u.role), scope: None, session: Some(s.id()) },
            None => Principal { kind: Kind::Shared, id: "shared".into(), name: "Shared password".into(), email: String::new(), role: auth.shared_password(), scope: None, session: Some(s.id()) },
        }));
    }
    if auth.demo && direct_local(headers, peer) {
        return Ok(Some(Principal { kind: Kind::Local, id: "local".into(), name: "This computer".into(), email: String::new(), role: Some(Role::Admin), scope: None, session: None }));
    }
    Ok(None)
}

// ------------------------------------------------------------------- the gate

fn deny(status: StatusCode, code: &str, msg: &str) -> Response {
    (status, Json(json!({"error": msg, "code": code}))).into_response()
}

/// `/api/alerts/{id}/mute` + `/api/alerts/a1/mute` → `a1`
fn path_param(pattern: &str, path: &str) -> String {
    pattern.split('/').zip(path.split('/')).filter(|(p, _)| p.starts_with('{')).map(|(_, v)| v.to_string()).collect::<Vec<_>>().join("/")
}

/// The few request / response fields worth keeping in the audit log. Never secrets.
fn audit_detail(req: &J, resp: &J) -> J {
    let mut d = serde_json::Map::new();
    for k in ["name", "title", "email", "role", "scope", "site", "type", "enabled", "minutes", "file", "bytes", "dry_run", "format"] {
        if let Some(v) = req.get(k).or_else(|| resp.get(k)).filter(|v| v.is_string() || v.is_number() || v.is_boolean()) {
            d.insert(k.to_string(), v.clone());
        }
    }
    if d.is_empty() { J::Null } else { J::Object(d) }
}

const AUDIT_BODY_LIMIT: usize = 64 << 20;

/// The server's state, as the handlers get it (`api::St`).
#[derive(Clone)]
pub struct TheApp(pub Arc<App>);

const INGEST_ROUTES: [&str; 5] = ["/e", "/api/ingest/{kind}", "/v1/logs", "/v1/metrics", "/v1/traces"];

fn query_param<'a>(query: Option<&'a str>, names: &[&str]) -> Option<&'a str> {
    query?.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, v)| names.contains(k) && !v.is_empty()).map(|(_, v)| v)
}

/// Where an ingest request goes: the key decides project and source. `Err` is the refusal.
pub fn ingest_target(app: &App, token: Option<&str>) -> Result<KeyInfo, IngestDenied> {
    if !app.ready() {
        return Err(IngestDenied(StatusCode::SERVICE_UNAVAILABLE, "this server is not set up yet: it accepts no events until an admin exists"));
    }
    app.auth.ingest_key(token, &app.projects)
}

/// Ingest: the key picks project and source. A refusal is answered in the format of the
/// endpoint that was called.
async fn ingest_gate(app: &Arc<App>, matched: &str, mut req: Request, next: Next) -> Response {
    // a browser beacon cannot set headers: the tracker sends its (public, write-only) key as ?k=
    let token = bearer(req.headers()).map(str::to_string).or_else(|| query_param(req.uri().query(), &["k", "key"]).map(str::to_string));
    match ingest_target(app, token.as_deref()) {
        Ok(key) => {
            req.extensions_mut().insert(TheApp(app.clone()));
            req.extensions_mut().insert(key);
            next.run(req).await
        }
        Err(IngestDenied(status, why)) => {
            if matched.starts_with("/v1/") {
                crate::otlp::refuse(req.headers(), status, why)
            } else {
                crate::api::ingest_refused(status, why)
            }
        }
    }
}

/// The one middleware in front of every route: find the route's rule, identify the
/// caller, refuse or pass, and record changes in the audit log.
pub async fn gate(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let Some(matched) = req.extensions().get::<MatchedPath>().map(|m| m.as_str().to_string()) else {
        // no route: the dashboard's own files. An unknown API path is not the dashboard.
        let path = req.uri().path();
        if path.starts_with("/api/") || path.starts_with("/v1/") {
            return deny(StatusCode::NOT_FOUND, "not_found", "No such endpoint.");
        }
        return next.run(req).await;
    };
    let rule = rule_for(req.method().as_str(), &matched).unwrap_or(&UNLISTED);
    if rule.access == Access::Open {
        if req.method() == axum::http::Method::POST && INGEST_ROUTES.contains(&matched.as_str()) {
            return ingest_gate(&app, &matched, req, next).await;
        }
        return next.run(req).await;
    }
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let who = match identify(&app.auth, req.headers(), peer) {
        Ok(w) => w,
        Err(BadCredentials::Key) => return deny(StatusCode::UNAUTHORIZED, "bad_key", "Unknown or revoked API key."),
    };
    let ip = client_ip(&app.trusted, req.headers(), peer);
    let note = |e: Entry| app.audit.add(e);
    let (actor, kind) = who.as_ref().map(|w| (w.actor(), w.kind.name())).unwrap_or(("".into(), "anonymous"));
    let denied = |why: &str| {
        if rule.mutates || rule.trail != Trail::No {
            note(Entry::new(&actor, kind, "access.denied", &format!("{} {}", req.method(), req.uri().path()), &ip, json!({"reason": why})));
        }
    };
    // until setup is done nothing is served, whatever credentials exist from before
    if !app.ready() && rule.access != Access::Anyone {
        return match who {
            None => Deny::SignIn.response(),
            Some(_) => deny(StatusCode::FORBIDDEN, "setup_required", "This server is not set up yet: create the first admin."),
        };
    }
    if let Err(d) = allowed(rule.access, who.as_ref(), app.auth.sql_role) {
        if d != Deny::SignIn {
            denied("role");
        }
        return d.response();
    }
    let from_browser = !matches!(&who, Some(w) if w.kind == Kind::Key);
    let cross_site = h(req.headers(), "sec-fetch-site").eq_ignore_ascii_case("cross-site");
    if rule.mutates && from_browser && (cross_site || !req.headers().contains_key(CSRF_HEADER)) {
        denied("csrf");
        return deny(StatusCode::FORBIDDEN, "csrf", "This request did not come from the Featherstat dashboard. Reload the page and try again. (Scripts: send an API key, or the X-Featherstat-CSRF header.)");
    }
    if matched == "/api/live" && from_browser {
        // a WebSocket is not covered by the same-origin policy: another site's page may not open ours
        let origin = h(req.headers(), "origin");
        let origin_host = origin.split_once("://").map(|(_, r)| r).unwrap_or(origin);
        let local_only = matches!(&who, Some(w) if w.kind == Kind::Local);
        if cross_site || (local_only && !origin.is_empty() && !host_is_loopback(origin_host)) {
            return deny(StatusCode::FORBIDDEN, "csrf", "This connection did not come from the Featherstat dashboard.");
        }
    }

    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let mut req = req;
    req.extensions_mut().insert(TheApp(app.clone()));
    req.extensions_mut().insert(Who { principal: who, ip: ip.clone() });

    match rule.trail {
        Trail::No => next.run(req).await,
        Trail::Sql => {
            let (parts, body) = req.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, 4 << 20).await else {
                return deny(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "The statement is too long.");
            };
            let text = serde_json::from_slice::<J>(&bytes).ok().and_then(|j| j.get("sql").and_then(|s| s.as_str()).map(str::to_string)).unwrap_or_default();
            let shown: String = text.chars().take(4000).collect();
            // what a statement may do is decided where it runs (`sqlguard`)
            let resp = next.run(Request::from_parts(parts, Body::from(bytes))).await;
            let refused = resp.status() == StatusCode::FORBIDDEN;
            note(Entry::new(&actor, kind, if refused { "sql.refused" } else { "sql.run" }, "", &ip, json!({"sql": shown, "status": resp.status().as_u16()})));
            resp
        }
        Trail::Note(action) => {
            let (parts, body) = req.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, AUDIT_BODY_LIMIT).await else {
                return deny(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "The request is too large.");
            };
            let sent: J = serde_json::from_slice(&bytes).unwrap_or(J::Null);
            let resp = next.run(Request::from_parts(parts, Body::from(bytes))).await;
            if resp.status().is_success() {
                note(Entry::new(&actor, kind, action, &path_param(&matched, &path), &ip, audit_detail(&sent, &J::Null)));
            }
            resp
        }
        Trail::Write(action) => {
            let (parts, body) = req.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, AUDIT_BODY_LIMIT).await else {
                return deny(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "The request is too large.");
            };
            let sent: J = serde_json::from_slice(&bytes).unwrap_or(J::Null);
            let resp = next.run(Request::from_parts(parts, Body::from(bytes))).await;
            if !resp.status().is_success() {
                return resp;
            }
            let (rparts, rbody) = resp.into_parts();
            let rbytes = match axum::body::to_bytes(rbody, AUDIT_BODY_LIMIT).await {
                Ok(b) => b,
                Err(_) => return deny(StatusCode::INTERNAL_SERVER_ERROR, "internal", "The response could not be read."),
            };
            let got: J = serde_json::from_slice(&rbytes).unwrap_or(J::Null);
            let mut target = path_param(&matched, &path);
            if target.is_empty() {
                target = got.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            }
            let action = if action == "unlisted" { format!("{} {}", method, matched) } else { action.to_string() };
            note(Entry::new(&actor, kind, &action, &target, &ip, audit_detail(&sent, &got)));
            let mut rparts = rparts;
            // the body is re-sent as read: a length that was right stays right
            rparts.headers.remove(header::TRANSFER_ENCODING);
            Response::from_parts(rparts, Body::from(rbytes))
        }
    }
}

// ----------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn person(role: Role) -> Principal {
        Principal { kind: Kind::User, id: "u1".into(), name: "Ana".into(), email: "ana@example.com".into(), role: Some(role), scope: None, session: None }
    }
    fn key(scope: Scope) -> Principal {
        Principal { kind: Kind::Key, id: "k1".into(), name: "script".into(), email: String::new(), role: scope.role(), scope: Some(scope), session: None }
    }
    fn access(method: &str, path: &str) -> Access {
        rule_for(method, path).unwrap_or_else(|| panic!("no rule for {method} {path}")).access
    }
    fn may(method: &str, path: &str, who: Option<&Principal>) -> bool {
        allowed(access(method, path), who, Role::Editor).is_ok()
    }

    #[test]
    fn roles_are_ordered_and_enforced() {
        assert!(Role::Admin > Role::Editor && Role::Editor > Role::Viewer);
        let (v, e, a) = (person(Role::Viewer), person(Role::Editor), person(Role::Admin));
        // reading: everyone signed in, nobody else
        for (m, p) in [("GET", "/api/dashboards"), ("POST", "/api/query"), ("POST", "/api/rows"), ("GET", "/api/live"), ("GET", "/api/alerts"), ("GET", "/api/channels")] {
            assert!(may(m, p, Some(&v)) && may(m, p, Some(&e)) && may(m, p, Some(&a)), "{m} {p}");
            assert_eq!(allowed(access(m, p), None, Role::Editor), Err(Deny::SignIn), "{m} {p}");
        }
        // changing things: editors and admins
        for (m, p) in [("POST", "/api/dashboards"), ("DELETE", "/api/dashboards/{id}"), ("PUT", "/api/alerts/{id}"), ("POST", "/api/channels"), ("DELETE", "/api/monitors/{id}"), ("POST", "/api/alerts/{id}/mute")] {
            assert!(!may(m, p, Some(&v)), "viewer {m} {p}");
            assert!(may(m, p, Some(&e)) && may(m, p, Some(&a)), "{m} {p}");
        }
        // running the place: admins only
        for (m, p) in [("POST", "/api/admin/backup"), ("POST", "/api/admin/rebuild"), ("POST", "/api/admin/clear-cache"), ("DELETE", "/api/perf"), ("GET", "/api/users"), ("POST", "/api/keys"), ("GET", "/api/audit"), ("DELETE", "/api/users/{id}")] {
            assert!(!may(m, p, Some(&v)) && !may(m, p, Some(&e)), "{m} {p}");
            assert!(may(m, p, Some(&a)), "{m} {p}");
        }
        assert_eq!(allowed(ADMIN, Some(&e), Role::Editor), Err(Deny::Role { has: Some(Role::Editor), needs: Role::Admin, key: false }));
    }

    #[test]
    fn sql_follows_its_setting() {
        let (v, e) = (person(Role::Viewer), person(Role::Editor));
        assert!(allowed(Access::Sql, Some(&v), Role::Editor).is_err(), "viewers cannot run SQL by default");
        assert!(allowed(Access::Sql, Some(&e), Role::Editor).is_ok());
        assert!(allowed(Access::Sql, Some(&v), Role::Viewer).is_ok());
        assert!(allowed(Access::Sql, Some(&e), Role::Admin).is_err());
        assert!(allowed(Access::Sql, Some(&key(Scope::Read)), Role::Editor).is_err(), "a read key is a viewer");
    }

    #[test]
    fn key_scopes() {
        let (i, r, a) = (key(Scope::Ingest), key(Scope::Read), key(Scope::Admin));
        assert!(Scope::Ingest.may_ingest() && Scope::Admin.may_ingest() && !Scope::Read.may_ingest());
        // an ingest key has no place on the dashboard API
        assert!(!may("POST", "/api/query", Some(&i)) && !may("GET", "/api/dashboards", Some(&i)));
        assert!(may("POST", "/api/query", Some(&r)) && may("GET", "/api/dashboards", Some(&r)));
        assert!(!may("POST", "/api/dashboards", Some(&r)) && !may("GET", "/api/users", Some(&r)));
        assert!(may("POST", "/api/dashboards", Some(&a)) && may("GET", "/api/users", Some(&a)) && may("POST", "/api/admin/backup", Some(&a)));
        // projects: everyone signed in reads them, only admins change them or see keys
        let (v, e, ad) = (person(Role::Viewer), person(Role::Editor), person(Role::Admin));
        for (m, p) in [("GET", "/api/projects"), ("GET", "/api/projects/{id}/sources"), ("GET", "/api/sources/{id}")] {
            assert!(may(m, p, Some(&v)) && may(m, p, Some(&r)) && !may(m, p, Some(&i)) && !may(m, p, None), "{m} {p}");
        }
        for (m, p) in [("POST", "/api/projects"), ("DELETE", "/api/projects/{id}"), ("POST", "/api/projects/{id}/sources"), ("GET", "/api/sources/{id}/keys"), ("POST", "/api/sources/{id}/rotate-key"), ("POST", "/api/invitations")] {
            assert!(!may(m, p, Some(&v)) && !may(m, p, Some(&e)) && !may(m, p, Some(&r)) && may(m, p, Some(&ad)) && may(m, p, Some(&a)), "{m} {p}");
        }
        // "my account" is for people, whatever the key's scope
        assert_eq!(allowed(Access::Person, Some(&a), Role::Editor), Err(Deny::PersonOnly));
        assert!(allowed(Access::Person, Some(&person(Role::Viewer)), Role::Editor).is_ok());
    }

    fn routes_in(src: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for line in src.lines().filter(|l| !l.trim_start().starts_with("//")) {
            // one line can chain several `.route("…", get(a).post(b))`
            for piece in line.split(".route(\"").skip(1) {
                let Some(end) = piece.find('"') else { continue };
                let (path, handlers) = (&piece[..end], &piece[end..]);
                for m in ["get", "post", "put", "delete", "options", "patch", "head", "any"] {
                    let needle = format!("{m}(");
                    let mut from = 0;
                    while let Some(i) = handlers[from..].find(&needle) {
                        let p = from + i;
                        let before = handlers[..p].chars().last().unwrap_or(' ');
                        if !(before.is_ascii_alphanumeric() || before == '_') {
                            out.push((m.to_uppercase(), path.to_string()));
                            break;
                        }
                        from = p + needle.len();
                    }
                }
            }
        }
        out
    }

    /// Every `.route(…)` in the source has a line in `POLICY`, and the other way round.
    /// A route added without deciding who may call it fails here.
    #[test]
    fn every_route_has_a_rule() {
        let mut routes = routes_in(include_str!("api.rs"));
        routes.extend(routes_in(include_str!("otlp.rs")));
        routes.extend(routes_in(include_str!("accounts.rs")));
        routes.extend(routes_in(include_str!("projects.rs")));
        assert!(routes.len() > 60, "the route scan found only {} routes", routes.len());
        for (m, p) in &routes {
            assert!(m != "ANY" && rule_for(m, p).is_some(), "{m} {p} has no line in auth::POLICY: decide who may call it");
        }
        for r in POLICY {
            assert!(routes.iter().any(|(m, p)| m == r.method && p == r.path), "auth::POLICY lists {} {} but no such route exists", r.method, r.path);
        }
        // nothing that changes state is open or unaudited by accident
        for r in POLICY.iter().filter(|r| !matches!(r.method, "GET" | "OPTIONS")) {
            let read_only_post = ["/api/query", "/api/rows", "/api/sql", "/api/funnel", "/api/retention", "/api/flow", "/api/alerts/preview", "/api/insights/explain", "/api/insights/impact", "/api/admin/scrub/test", "/e", "/api/ingest/{kind}", "/v1/logs", "/v1/metrics", "/v1/traces"];
            assert!(r.mutates || read_only_post.contains(&r.path), "{} {} changes state: use write() or own()", r.method, r.path);
        }
    }

    #[test]
    fn lockout_backs_off_and_forgets() {
        assert_eq!(backoff_ms(4, 5), 0);
        assert_eq!(backoff_ms(5, 5), 30_000);
        assert_eq!(backoff_ms(6, 5), 60_000);
        assert_eq!(backoff_ms(40, 5), BACKOFF_MAX_MS);
        let mut l = Limiter::default();
        let keys = limiter_keys("ana@example.com", "10.0.0.9");
        let t0 = 1_000_000;
        for i in 0..4 {
            l.fail(&keys[0], FREE_PAIR, t0 + i);
            assert_eq!(l.blocked(&keys, t0 + i), None, "attempt {i} is free");
        }
        l.fail(&keys[0], FREE_PAIR, t0 + 4);
        assert_eq!(l.blocked(&keys, t0 + 5), Some(t0 + 4 + 30_000), "the fifth failure locks for 30 s");
        assert_eq!(l.blocked(&keys, t0 + 4 + 30_000), None, "then one more try");
        l.fail(&keys[0], FREE_PAIR, t0 + 40_000);
        assert_eq!(l.blocked(&keys, t0 + 40_001), Some(t0 + 40_000 + 60_000), "and the wait doubles");
        // someone else, same account, different address: not locked by the pair
        assert_eq!(l.blocked(&limiter_keys("ana@example.com", "10.0.0.10"), t0 + 40_001), None);
        // an address trying many accounts is stopped whatever the account
        for i in 0..FREE_IP {
            l.fail("ip:6.6.6.6", FREE_IP, t0 + i as i64);
        }
        assert!(l.blocked(&limiter_keys("someone@example.com", "6.6.6.6"), t0 + 100).is_some());
        // a success clears the pair; an hour of quiet forgets the rest
        l.clear(&keys[0]);
        assert_eq!(l.blocked(&keys, t0 + 40_001), None);
        l.fail("acct:x", 1, t0);
        assert!(l.blocked(&["acct:x".to_string()], t0 + 1).is_some());
        l.fail("acct:x", 3, t0 + FORGET_MS + 1);
        assert_eq!(l.blocked(&["acct:x".to_string()], t0 + FORGET_MS + 2), None, "the count started over");
    }

    fn mem() -> Auth {
        let db = Arc::new(Db::open_plain(":memory:", 128).unwrap());
        let args = AuthArgs { password_role: "editor".into(), setup_token: Some("tok".into()), session_days: 14, sql_role: "editor".into(), audit_days: 30 };
        Auth::open(db, Settings { password: Some("shared-secret"), ingest_token: None, bind: "127.0.0.1", demo: false, args: &args }).unwrap()
    }

    /// The same database opened again, as after a restart.
    fn reopen(auth: Auth, ingest_token: Option<&str>, demo: bool) -> Auth {
        auth.flush().unwrap();
        let Auth { db, .. } = auth;
        let args = AuthArgs { password_role: "admin".into(), setup_token: None, session_days: 14, sql_role: "editor".into(), audit_days: 30 };
        Auth::open(db, Settings { password: None, ingest_token, bind: "0.0.0.0", demo, args: &args }).unwrap()
    }

    #[test]
    fn sessions_expire_slide_and_survive_a_restart() {
        let auth = mem();
        let u = auth.create_user("Ana@Example.com", "Ana", Role::Editor, "correct horse battery").unwrap();
        assert_eq!(u.email, "ana@example.com");
        assert!(u.pw.starts_with("$argon2id$"));
        assert!(verify_password("correct horse battery", &u.pw) && !verify_password("correct horse batterx", &u.pw));
        let token = auth.new_session(&u.id, "test-agent", "10.0.0.1").unwrap();
        let now = now_ms();
        let (s, who) = auth.session(&token, now).expect("valid");
        assert_eq!(who.unwrap().email, "ana@example.com");
        assert!(auth.session("not-a-token", now).is_none());
        // idle for longer than the window: gone
        assert!(auth.session(&token, now + auth.idle_ms + 1).is_none());
        // used every few days it keeps sliding …
        let mut t = now;
        for _ in 0..8 {
            t += 10 * DAY_MS;
            assert!(auth.session(&token, t).is_some(), "still valid after {} days", (t - now) / DAY_MS);
        }
        // … until the absolute limit
        assert!(auth.session(&token, now + SESSION_MAX_MS + 1).is_none());
        assert_eq!(s.expires(auth.idle_ms), s.created + SESSION_MAX_MS);

        // a restart reads the same sessions back (the token itself was never stored)
        s.last_seen.store(now, Ordering::Relaxed);
        s.dirty.store(true, Ordering::Relaxed);
        auth.flush().unwrap();
        let stored = auth.db.read("SELECT hash FROM meta_auth_sessions").unwrap();
        assert_eq!(stored.rows.len(), 1);
        assert_ne!(stored.rows[0][0].key(), token);
        let uid = u.id.clone();
        let again = reopen(auth, None, false);
        assert!(again.session(&token, now_ms()).is_some());
        assert_eq!(again.user(&uid).unwrap().role, Role::Editor);
        assert_eq!(again.setup_token.len(), 24, "a random setup token when none is set");

        // a new role applies to the open session at once; nobody is signed out
        again.update_user(&uid, None, None, Some(Role::Viewer), None, None, None).unwrap();
        assert_eq!(again.session(&token, now_ms()).unwrap().1.unwrap().role, Role::Viewer);
        // a new password signs the login out everywhere; so does disabling it
        let t2 = again.new_session(&uid, "", "").unwrap();
        again.update_user(&uid, None, None, None, Some("another long password"), None, None).unwrap();
        assert!(again.session(&token, now_ms()).is_none() && again.session(&t2, now_ms()).is_none());
        assert_eq!(again.db.read("SELECT count(*) FROM meta_auth_sessions").unwrap().rows[0][0].as_i64(), Some(0));
        let t3 = again.new_session(&uid, "", "").unwrap();
        again.update_user(&uid, None, None, None, None, Some(true), None).unwrap();
        assert!(again.session(&t3, now_ms()).is_none());
        let back = reopen(again, None, false);
        assert!(back.user(&uid).unwrap().disabled, "disabled is stored");
    }

    #[test]
    fn users_and_the_last_admin() {
        let auth = mem();
        assert!(auth.create_user("not-an-email", "", Role::Admin, "long enough password").is_err());
        assert!(auth.create_user("a@example.com", "", Role::Admin, "short").is_err());
        assert!(!auth.has_users() && !auth.has_admin());
        let e = auth.create_user("e@example.com", "", Role::Editor, "long enough password").unwrap();
        assert!(auth.has_users() && !auth.has_admin(), "an editor does not make the server set up");
        let a = auth.create_user("a@example.com", "", Role::Admin, "long enough password").unwrap();
        assert_eq!(a.name, "a");
        assert!(auth.has_admin());
        assert!(auth.create_user("A@example.com", "", Role::Viewer, "long enough password").is_err(), "emails are unique, ignoring case");
        // the only admin cannot be demoted, disabled or removed — by anyone, through any path
        assert!(auth.update_user(&a.id, None, None, Some(Role::Editor), None, None, None).is_err());
        assert!(auth.update_user(&a.id, None, None, None, None, Some(true), None).is_err());
        assert!(auth.delete_user(&a.id).is_err());
        assert!(auth.update_user(&a.id, Some("Ana"), None, Some(Role::Admin), None, Some(false), None).is_ok(), "changes that keep the admin are fine");
        // with a second admin the first can go
        let b = auth.update_user(&e.id, None, None, Some(Role::Admin), None, None, None).unwrap();
        assert_eq!(b.role, Role::Admin);
        auth.update_user(&a.id, None, None, Some(Role::Viewer), None, None, None).unwrap();
        assert!(auth.delete_user(&b.id).is_err() && auth.update_user(&b.id, None, None, None, None, Some(true), None).is_err());
        // a disabled admin does not count as one
        auth.update_user(&a.id, None, None, Some(Role::Admin), None, Some(true), None).unwrap();
        assert!(auth.update_user(&b.id, None, None, Some(Role::Editor), None, None, None).is_err());
        auth.delete_user(&a.id).unwrap();
        assert_eq!(auth.users().len(), 1);
        assert!(auth.update_user(&b.id, None, Some("b@example.com"), None, None, None, None).is_ok());
        assert_eq!(reopen(auth, None, false).user_by_email("b@example.com").unwrap().role, Role::Admin);
    }

    #[test]
    fn shared_password_sessions() {
        let auth = mem();
        assert!(auth.shared_matches("shared-secret") && !auth.shared_matches("shared-secreT") && !auth.shared_matches(""));
        let token = auth.new_session("shared", "", "").unwrap();
        let (_, who) = auth.session(&token, now_ms()).unwrap();
        assert!(who.is_none(), "the shared login is nobody in particular");
        assert_eq!(auth.shared_password(), Some(Role::Editor), "FEATHERSTAT_PASSWORD_ROLE decides");
        assert_eq!(auth.revoke_token(&token).unwrap(), 1);
        assert!(auth.session(&token, now_ms()).is_none());
    }

    fn bearer_headers(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {token}").parse().unwrap());
        h
    }

    #[test]
    fn ingest_keys_decide_project_and_source() {
        let app = crate::ingest::test_app();
        let (auth, reg) = (&app.auth, &app.projects);
        // no key, no ingest (outside demo mode)
        assert!(auth.ingest_key(None, reg).is_err());
        assert!(auth.ingest_key(Some("whatever"), reg).is_err());
        // a read key cannot send
        let (read, _) = auth.create_key("grafana", Scope::Read, None, None, "ana").unwrap();
        assert!(auth.ingest_key(Some(&read), reg).is_err());
        assert!(auth.create_key("x", Scope::Read, Some("shop"), None, "ana").is_err(), "only ingest keys take a project");
        assert!(auth.create_key("  ", Scope::Ingest, None, None, "ana").is_err());
        // a source's key says which project and which source
        let p = reg.create_project("Shop", None).unwrap();
        let src = reg.create_source(&p.id, "web", None, "website", &["shop.example".into()]).unwrap();
        let (tok, key) = auth.create_key("shop/web", Scope::Ingest, Some("shop"), Some(&src.id), "ana").unwrap();
        assert!(tok.starts_with("fs_ingest_") && tok.len() == 10 + 64 && tok.starts_with(&key.prefix));
        assert!(auth.ingest_key(Some("fs_ingest_wrong"), reg).is_err());
        let info = auth.ingest_key(Some(&tok), reg).unwrap();
        assert_eq!((info.site.as_deref(), info.origin.as_deref(), info.domains.clone()), (Some("shop"), Some("web"), vec!["shop.example".to_string()]));
        assert!(key.last_used.load(Ordering::Relaxed) > 0, "use is noted in memory");
        // an older key with a project only: the project is decided, the source is the row's own
        let (old, _) = auth.create_key("backend", Scope::Ingest, Some("shop"), None, "ana").unwrap();
        let info = auth.ingest_key(Some(&old), reg).unwrap();
        assert_eq!((info.site.as_deref(), info.origin.as_deref()), (Some("shop"), None));
        let (admin, _) = auth.create_key("ops", Scope::Admin, None, None, "ana").unwrap();
        assert_eq!(auth.ingest_key(Some(&admin), reg).unwrap().site, None, "an admin key may send too");
        // a removed source (or project) refuses its keys; restoring brings them back
        reg.update_source(&src.id, None, None, None, Some(true)).unwrap();
        assert_eq!(auth.ingest_key(Some(&tok), reg).err().unwrap().0, StatusCode::FORBIDDEN);
        reg.update_source(&src.id, None, None, None, Some(false)).unwrap();
        reg.update_project(&p.id, None, Some(true)).unwrap();
        assert_eq!(auth.ingest_key(Some(&tok), reg).err().unwrap().0, StatusCode::FORBIDDEN);
        reg.update_project(&p.id, None, Some(false)).unwrap();
        assert!(auth.ingest_key(Some(&tok), reg).is_ok());
        auth.revoke_key(&key.id).unwrap();
        assert_eq!(auth.ingest_key(Some(&tok), reg).err().unwrap().0, StatusCode::UNAUTHORIZED);
        // only digests are stored, and a restart keeps all of it
        auth.flush().unwrap();
        let t = auth.db.read("SELECT hash, last_used, source FROM meta_auth_keys WHERE name = 'shop/web'").unwrap();
        assert_eq!(t.rows[0][0].key(), hex(&sha(&tok)));
        assert!(t.rows[0][1].as_i64().unwrap() > 0);
        assert_eq!(t.rows[0][2].key(), src.id);
        let args = AuthArgs { password_role: "admin".into(), setup_token: None, session_days: 14, sql_role: "editor".into(), audit_days: 30 };
        let again = Auth::open(app.db.clone(), Settings { password: None, ingest_token: Some("legacy-token"), bind: "0.0.0.0", demo: false, args: &args }).unwrap();
        assert!(again.ingest_key(Some(&tok), reg).is_err() && again.ingest_key(Some(&admin), reg).is_ok() && again.ingest_key(Some(&old), reg).is_ok());
        // FEATHERSTAT_INGEST_TOKEN is a built-in ingest key without a project
        let env = again.ingest_key(Some("legacy-token"), reg).unwrap();
        assert_eq!((env.id.as_str(), env.site.as_deref()), ("env", None));
        assert!(again.ingest_key(Some("legacy-tokem"), reg).is_err());
        // demo mode: no key needed, and an unknown one is not an error
        let demo = Auth::open(app.db.clone(), Settings { password: None, ingest_token: None, bind: "127.0.0.1", demo: true, args: &args }).unwrap();
        assert_eq!(demo.ingest_key(None, reg).unwrap().id, "open");
        assert_eq!(demo.ingest_key(Some("whatever"), reg).unwrap().id, "open");
        assert_eq!(demo.ingest_key(Some(&old), reg).unwrap().site.as_deref(), Some("shop"));
        assert_eq!(bearer(&bearer_headers("k1")), Some("k1"));
        // the key's project replaces whatever an event names
        let mut list = vec![json!({"name": "a"}), json!({"name": "b", "site": "other"}), json!({"name": "c", "site": "shop"})];
        assert_eq!(info.claim_site(&mut list), 1);
        assert!(list.iter().all(|e| e["site"] == "shop"));
    }

    #[test]
    fn local_requests_and_cookies() {
        let lo: Option<IpAddr> = Some("127.0.0.1".parse().unwrap());
        let mut h = HeaderMap::new();
        h.insert("host", "localhost:7700".parse().unwrap());
        assert!(direct_local(&h, lo));
        assert!(direct_local(&h, Some("::1".parse().unwrap())));
        assert!(!direct_local(&h, Some("192.168.1.5".parse().unwrap())));
        assert!(!direct_local(&h, None));
        // a reverse proxy on the same machine is not "this machine"
        let mut proxied = h.clone();
        proxied.insert("x-forwarded-for", "8.8.8.8".parse().unwrap());
        assert!(!direct_local(&proxied, lo));
        // nor is a page that points its own name at 127.0.0.1
        let mut rebound = HeaderMap::new();
        rebound.insert("host", "evil.example:7700".parse().unwrap());
        assert!(!direct_local(&rebound, lo));
        for (host, ok) in [("127.0.0.1:7700", true), ("[::1]:7700", true), ("localhost", true), ("localhost.evil.example", false), ("", false)] {
            assert_eq!(host_is_loopback(host), ok, "{host}");
        }

        let mut c = HeaderMap::new();
        c.insert("cookie", "theme=dark; fs_session=abc123; other=1".parse().unwrap());
        assert_eq!(cookie_token(&c), Some("abc123"));
        assert_eq!(cookie_token(&HeaderMap::new()), None);
        assert!(session_cookie("t", true).ends_with("; Secure") && session_cookie("t", true).contains("HttpOnly; SameSite=Lax"));
        assert!(!session_cookie("t", false).contains("Secure"));
    }

    #[test]
    fn small_things() {
        assert_eq!(path_param("/api/alerts/{id}/mute", "/api/alerts/a1/mute"), "a1");
        assert_eq!(path_param("/api/dashboards", "/api/dashboards"), "");
        assert!(secret_eq("abc", "abc") && !secret_eq("abc", "abd") && !secret_eq("abc", "abcd"));
        assert_eq!(clean_email("  Ana@Example.COM ").unwrap(), "ana@example.com");
        for bad in ["", "ana", "ana@", "@example.com", "ana@example", "a b@example.com"] {
            assert!(clean_email(bad).is_err(), "{bad}");
        }
        // secrets never reach the audit log
        let d = audit_detail(&json!({"name": "Ops", "url": "https://hooks.example/secret", "password": "x", "headers": {"Authorization": "Bearer y"}}), &json!({"id": "c1"}));
        assert_eq!(d, json!({"name": "Ops"}));
    }
}
