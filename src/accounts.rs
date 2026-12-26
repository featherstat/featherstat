//! Sign-in, first-run setup, "my account", members, invitations, API keys and the audit
//! log over HTTP (docs/PROJECTS.md), and `featherstat user …` for recovery from the
//! shell. Who may call what is decided in `auth::POLICY`, not here.

use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::audit::{self, Entry};
use crate::auth::{self, Kind, Principal, Role, Scope, Who, FREE_ACCOUNT, FREE_IP, FREE_PAIR};
use crate::db::quote;
use crate::schema::Ms;
use anyhow::{anyhow, bail, Result};
use axum::extract::{ConnectInfo, Path, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde_json::{json, Value as J};
use std::net::SocketAddr;
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/me", get(me))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/setup", get(setup_status).post(setup))
        .route("/api/account", get(account).put(account_update))
        .route("/api/account/password", post(account_password))
        .route("/api/account/sessions/{id}", delete(account_session_revoke))
        .route("/api/account/sign-out-everywhere", post(account_sign_out_everywhere))
        .route("/api/users", get(users).post(user_create))
        .route("/api/users/{id}", put(user_update).delete(user_delete))
        .route("/api/users/{id}/sessions", delete(user_sessions_revoke))
        .route("/api/auth/sessions", get(all_sessions))
        .route("/api/auth/sessions/{id}", delete(session_revoke))
        .route("/api/invitations", get(invites_list).post(invite_create))
        .route("/api/invitations/{id}", delete(invite_revoke))
        .route("/api/invitations/accept", get(invite_peek).post(invite_accept))
        .route("/api/keys", get(keys).post(key_create))
        .route("/api/keys/{id}", delete(key_revoke))
        .route("/api/audit", get(audit_log))
}

fn err(status: StatusCode, msg: impl Into<String>) -> ApiError {
    ApiError(status, msg.into())
}

fn s<'a>(body: &'a J, k: &str) -> &'a str {
    body.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

fn ua(headers: &HeaderMap) -> String {
    headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

fn log(app: &App, who: &Who, action: &str, target: &str, detail: J) {
    let (actor, kind) = who.principal.as_ref().map(|p| (p.actor(), p.kind.name())).unwrap_or(("".into(), "anonymous"));
    app.audit.add(Entry::new(&actor, kind, action, target, &who.ip, detail));
}

/// The signed-in person (the gate has already checked the route's rule).
fn caller(who: &Who) -> Result<&Principal, ApiError> {
    who.principal.as_ref().ok_or_else(|| err(StatusCode::UNAUTHORIZED, "Sign in first."))
}

// --------------------------------------------------------------------- sign-in

fn setup_json(app: &App, local: bool) -> J {
    let available = !app.auth.has_admin();
    json!({
        "available": available,
        // from this machine the setup page works directly; from elsewhere it asks for the token in the server log
        "needs_token": available && !local,
        // a database that already holds data: setup offers these instead of asking for a first project
        "existing_projects": app.projects.projects(false).iter().map(|p| json!({"id": p.id, "slug": p.slug, "name": p.name})).collect::<Vec<_>>(),
        "source_types": crate::projects::KINDS,
        "min_password": auth::MIN_PASSWORD,
    })
}

/// `GET /api/me`: who am I — and what the sign-in screen needs to show.
async fn me(St(app): St, Extension(who): Extension<Who>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Json<J> {
    let a = &app.auth;
    let local = auth::direct_local(&headers, Some(addr.ip()));
    let mode = if a.demo {
        "demo"
    } else if !a.has_admin() {
        "setup"
    } else {
        "accounts"
    };
    Json(json!({
        "authenticated": who.principal.is_some(),
        "auth_required": mode != "demo",
        "mode": mode,
        "demo": a.demo,
        "user": who.principal.as_ref().map(|x| x.json()),
        "setup": setup_json(&app, local),
        "shared_password": a.shared_password().is_some(),
        "sql_role": a.sql_role.name(),
        "min_password": auth::MIN_PASSWORD,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

pub fn too_many(until: i64) -> Response {
    let wait = ((until - now_ms()) / 1000).max(1);
    let words = if wait >= 120 { format!("{} minutes", (wait + 59) / 60) } else { format!("{wait} seconds") };
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, wait.to_string())],
        Json(json!({"error": format!("Too many failed attempts. Try again in {words}."), "code": "locked", "retry_after_s": wait})),
    )
        .into_response()
}

/// Check a password without telling a wrong one from an unknown account, off the async
/// threads and at most two at a time.
async fn password_ok(app: &Arc<App>, password: String, phc: Option<String>) -> bool {
    let Ok(_permit) = app.auth.hashing.acquire().await else { return false };
    tokio::task::spawn_blocking(move || match phc {
        Some(h) => auth::verify_password(&password, &h),
        None => {
            auth::verify_password(&password, &auth::DUMMY);
            false
        }
    })
    .await
    .unwrap_or(false)
}

fn signed_in(app: &App, headers: &HeaderMap, addr: SocketAddr, token: &str, body: J) -> Response {
    let secure = auth::is_https(&app.trusted, headers, Some(addr.ip()));
    ([(header::SET_COOKIE, auth::session_cookie(token, secure))], Json(body)).into_response()
}

/// `POST /api/login` `{"email","password"}` — or only `password` for the shared login.
async fn login(St(app): St, Extension(who): Extension<Who>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(body): Json<J>) -> Response {
    let a = &app.auth;
    let password = s(&body, "password").to_string();
    let email = s(&body, "email").trim().to_lowercase();
    let shared = email.is_empty();
    if shared && a.shared_password().is_none() {
        return err(StatusCode::BAD_REQUEST, if a.has_users() { "Enter your email and password." } else { "There are no accounts yet." }).into_response();
    }
    let account = if shared { "(shared password)".to_string() } else { email.chars().take(254).collect() };
    let keys = auth::limiter_keys(&account, &who.ip);
    let now = now_ms();
    if let Some(until) = a.limiter.lock().blocked(&keys, now) {
        a.audit.add(Entry::new(&account, "anonymous", "login.blocked", "", &who.ip, J::Null));
        return too_many(until);
    }
    let (ok, user) = if shared {
        // (the shared password opens nothing until an admin exists)
        (a.shared_matches(&password) && app.ready(), None)
    } else {
        let user = a.user_by_email(&email);
        let ok = password_ok(&app, password, user.as_ref().map(|u| u.pw.clone())).await;
        // a disabled login fails like a wrong password
        (ok && !user.as_ref().map(|u| u.disabled).unwrap_or(false), user)
    };
    if !ok {
        {
            let mut l = a.limiter.lock();
            let now = now_ms();
            l.fail(&keys[0], FREE_PAIR, now);
            l.fail(&keys[1], FREE_ACCOUNT, now);
            l.fail(&keys[2], FREE_IP, now);
        }
        a.audit.add(Entry::new(&account, "anonymous", "login.failed", "", &who.ip, J::Null));
        return err(StatusCode::UNAUTHORIZED, if shared { "Wrong password." } else { "Wrong email or password." }).into_response();
    }
    a.limiter.lock().clear(&keys[0]);
    let user_id = user.as_ref().map(|u| u.id.clone()).unwrap_or_else(|| "shared".into());
    let (a2, agent, ip) = (app.clone(), ua(&headers), who.ip.clone());
    let token = match blocking(move || a2.auth.new_session(&user_id, &agent, &ip)).await {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    a.audit.add(Entry::new(&account, if shared { "shared" } else { "user" }, "login", "", &who.ip, J::Null));
    let role = user.as_ref().map(|u| u.role).or(a.shared_password());
    signed_in(&app, &headers, addr, &token, json!({"ok": true, "user": user.map(|u| u.json()), "role": role.map(|r| r.name())}))
}

/// `POST /api/logout`: end this session.
async fn logout(St(app): St, Extension(who): Extension<Who>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Some(t) = auth::cookie_token(&headers).map(str::to_string) {
        let a = app.clone();
        if matches!(blocking(move || a.auth.revoke_token(&t)).await, Ok(n) if n > 0) {
            log(&app, &who, "logout", "", J::Null);
        }
    }
    let secure = auth::is_https(&app.trusted, &headers, Some(addr.ip()));
    ([(header::SET_COOKIE, auth::clear_cookie(secure))], Json(json!({"ok": true}))).into_response()
}

/// `GET /api/setup`: can setup still be done, and does it need the token.
async fn setup_status(St(app): St, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Json<J> {
    Json(setup_json(&app, auth::direct_local(&headers, Some(addr.ip()))))
}

/// `POST /api/setup` `{"email","name","password","token","project":{"name","slug"},"source":{"name","slug","type","domains"}}`:
/// create the first admin, the first project and its first source. Only while there is
/// no admin. Needs the setup token from the server log unless the request comes straight
/// from the server's own machine.
async fn setup(St(app): St, Extension(who): Extension<Who>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(body): Json<J>) -> Response {
    let a = &app.auth;
    if a.has_admin() {
        return err(StatusCode::CONFLICT, "This server is set up already. Sign in instead.").into_response();
    }
    if !auth::direct_local(&headers, Some(addr.ip())) {
        let key = format!("setup:{}", who.ip);
        if let Some(until) = a.limiter.lock().blocked(std::slice::from_ref(&key), now_ms()) {
            return too_many(until);
        }
        if !auth::secret_eq(s(&body, "token").trim(), &a.setup_token) {
            a.limiter.lock().fail(&key, FREE_PAIR, now_ms());
            a.audit.add(Entry::new("", "anonymous", "setup.failed", "", &who.ip, J::Null));
            return err(StatusCode::FORBIDDEN, "That setup token is not right. It is printed in the server's log when it starts.").into_response();
        }
    }
    let (a2, email, name, password) = (app.clone(), s(&body, "email").to_string(), s(&body, "name").to_string(), s(&body, "password").to_string());
    let (project, source) = (body.get("project").filter(|x| x.is_object()).cloned(), body.get("source").filter(|x| x.is_object()).cloned());
    let (agent, ip) = (ua(&headers), who.ip.clone());
    let res = blocking(move || {
        // complain about everything before anything is created
        let email = auth::clean_email(&email)?;
        auth::check_password_rules(&password)?;
        if a2.auth.has_admin() {
            bail!("This server is set up already. Sign in instead.");
        }
        let pname = project.as_ref().map(|p| s(p, "name").trim().to_string()).unwrap_or_default();
        let pslug = project.as_ref().and_then(|p| p["slug"].as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty());
        if source.is_some() && project.is_none() {
            bail!("A first source needs a first project.");
        }
        let wanted = pslug.clone().unwrap_or_else(|| crate::projects::slugify(&pname));
        // (a database that already holds this project — data from before, a second try — keeps it)
        let existing = if wanted.is_empty() { None } else { a2.projects.project(&wanted).filter(|p| p.removed_at == 0) };
        if project.is_some() && existing.is_none() && !crate::projects::valid_slug(&wanted) {
            bail!("Give the first project a name.");
        }
        if let Some(sj) = &source {
            let slug = sj["slug"].as_str().map(str::to_string).unwrap_or_else(|| crate::projects::slugify(s(sj, "name")));
            if !crate::projects::valid_slug(&slug) {
                bail!("Give the first source a name (for example: web).");
            }
            let kind = s(sj, "type");
            if !kind.is_empty() && !crate::projects::KINDS.contains(&kind) {
                bail!("The source's type is one of: {}.", crate::projects::KINDS.join(", "));
            }
        }
        let u = match a2.auth.user_by_email(&email) {
            // (a database that had accounts but no admin who can sign in)
            Some(u) => a2.auth.update_user(&u.id, Some(&name), None, Some(Role::Admin), Some(&password), Some(false), None)?,
            None => a2.auth.create_user(&email, &name, Role::Admin, &password)?,
        };
        let p = match (&project, existing) {
            (None, _) => None,
            (Some(_), Some(p)) => Some(if !pname.is_empty() && pname != p.name { a2.projects.update_project(&p.id, Some(&pname), None)? } else { p }),
            (Some(_), None) => Some(a2.projects.create_project(&pname, pslug.as_deref())?),
        };
        let first = match (&p, &source) {
            (Some(p), Some(sj)) => {
                let domains: Vec<String> = sj["domains"].as_array().map(|d| d.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                let kind = if s(sj, "type").is_empty() { "website" } else { s(sj, "type") };
                Some(crate::projects::new_source(&a2, &p.id, s(sj, "name"), sj["slug"].as_str(), kind, &domains, &u.email)?)
            }
            _ => None,
        };
        let token = a2.auth.new_session(&u.id, &agent, &ip)?;
        Ok((u, p, first, token))
    })
    .await;
    match res {
        Ok((u, p, first, token)) => {
            a.audit.add(Entry::new(&u.email, "user", "setup", &u.id, &who.ip, json!({"email": u.email, "role": "admin", "project": p.as_ref().map(|p| p.slug.clone())})));
            tracing::info!("setup: {} is the first admin{}", u.email, p.as_ref().map(|p| format!("; project '{}'", p.slug)).unwrap_or_default());
            let mut out = json!({"ok": true, "user": u.json(), "project": p.as_ref().map(|p| p.json())});
            if let Some(f) = first {
                out["source"] = f["source"].clone();
                out["key"] = f["key"].clone();
                out["snippet"] = f["snippet"].clone();
            }
            signed_in(&app, &headers, addr, &token, out)
        }
        Err(e) => e.into_response(),
    }
}

// ------------------------------------------------------------------ my account

fn sessions_json(app: &App, user_id: &str, current: Option<&str>) -> Vec<J> {
    app.auth.sessions().iter().filter(|x| x.user_id == user_id).map(|x| x.json(app.auth.idle_ms, current)).collect()
}

/// `GET /api/account`
async fn account(St(app): St, Extension(who): Extension<Who>) -> Res {
    let me = caller(&who)?;
    let u = app.auth.user(&me.id).ok_or_else(|| err(StatusCode::NOT_FOUND, "no such user"))?;
    Ok(Json(json!({"user": u.json(), "sessions": sessions_json(&app, &u.id, me.session.as_deref()), "session_days": app.auth.idle_ms / 86_400_000})))
}

/// `PUT /api/account` `{"name"}`
async fn account_update(St(app): St, Extension(who): Extension<Who>, Json(body): Json<J>) -> Res {
    let me = caller(&who)?.clone();
    let name = s(&body, "name").trim().to_string();
    if name.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Enter a name."));
    }
    let a = app.clone();
    let u = blocking(move || a.auth.update_user(&me.id, Some(&name), None, None, None, None, None)).await?;
    log(&app, &who, "account.update", &u.id, json!({"name": u.name}));
    Ok(Json(json!({"user": u.json()})))
}

/// `POST /api/account/password` `{"current","new"}`: signs out every other session.
async fn account_password(St(app): St, Extension(who): Extension<Who>, Json(body): Json<J>) -> Response {
    let me = match caller(&who) {
        Ok(x) => x.clone(),
        Err(e) => return e.into_response(),
    };
    let Some(u) = app.auth.user(&me.id) else { return err(StatusCode::NOT_FOUND, "no such user").into_response() };
    let keys = auth::limiter_keys(&u.email, &who.ip);
    if let Some(until) = app.auth.limiter.lock().blocked(&keys, now_ms()) {
        return too_many(until);
    }
    if !password_ok(&app, s(&body, "current").to_string(), Some(u.pw.clone())).await {
        app.auth.limiter.lock().fail(&keys[0], FREE_PAIR, now_ms());
        log(&app, &who, "password.change_failed", &u.id, J::Null);
        return err(StatusCode::FORBIDDEN, "The current password is not right.").into_response();
    }
    let new = s(&body, "new").to_string();
    let (a, id, keep) = (app.clone(), u.id.clone(), me.session.clone());
    match blocking(move || a.auth.update_user(&id, None, None, None, Some(&new), None, keep.as_deref())).await {
        Ok(_) => {
            log(&app, &who, "password.change", &u.id, J::Null);
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// `DELETE /api/account/sessions/{id}`: sign one of my sessions out.
async fn account_session_revoke(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    let me = caller(&who)?.clone();
    let (a, sid) = (app.clone(), id.clone());
    let n = blocking(move || a.auth.revoke_sessions(|x| x.user_id == me.id && x.id() == sid)).await?;
    if n == 0 {
        return Err(err(StatusCode::NOT_FOUND, "No such session."));
    }
    log(&app, &who, "session.revoke", &id, J::Null);
    Ok(Json(json!({"ok": true})))
}

/// `POST /api/account/sign-out-everywhere`: every session of mine, this one included.
async fn account_sign_out_everywhere(St(app): St, Extension(who): Extension<Who>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    let me = match caller(&who) {
        Ok(x) => x.clone(),
        Err(e) => return e.into_response(),
    };
    let a = app.clone();
    match blocking(move || a.auth.revoke_sessions(|x| x.user_id == me.id)).await {
        Ok(n) => {
            log(&app, &who, "session.revoke_all", "", json!({"sessions": n}));
            let secure = auth::is_https(&app.trusted, &headers, Some(addr.ip()));
            ([(header::SET_COOKIE, auth::clear_cookie(secure))], Json(json!({"ok": true, "signed_out": n}))).into_response()
        }
        Err(e) => e.into_response(),
    }
}

// --------------------------------------------------------------------- members

fn role_of(body: &J) -> Result<Option<Role>, ApiError> {
    match body.get("role").and_then(|v| v.as_str()) {
        None => Ok(None),
        Some(r) => Role::parse(r).map(Some).ok_or_else(|| err(StatusCode::BAD_REQUEST, "The role is admin, editor or viewer.")),
    }
}

/// A refusal that is about the state of things (the last admin), not about the request: 409.
fn conflict(e: ApiError) -> ApiError {
    if e.1.contains("only admin") { ApiError(StatusCode::CONFLICT, e.1) } else { e }
}

/// `GET /api/users`: everyone with a login.
async fn users(St(app): St) -> Res {
    let sessions = app.auth.sessions();
    let list: Vec<J> = app
        .auth
        .users()
        .iter()
        .map(|u| {
            let mine: Vec<_> = sessions.iter().filter(|x| x.user_id == u.id).collect();
            let mut j = u.json();
            j["sessions"] = json!(mine.len());
            j["last_seen"] = mine.iter().map(|x| x.last_seen.load(std::sync::atomic::Ordering::Relaxed)).max().map(|v| json!(v)).unwrap_or(J::Null);
            j
        })
        .collect();
    Ok(Json(json!({"users": list, "shared_password": app.auth.shared_password().map(|r| r.name()), "min_password": auth::MIN_PASSWORD, "roles": ["viewer", "editor", "admin"]})))
}

/// `POST /api/users` `{"email","name","role","password"}`: add a person directly (an
/// invitation does the same by link, and lets them choose their own password).
async fn user_create(St(app): St, Extension(who): Extension<Who>, Json(body): Json<J>) -> Res {
    let role = role_of(&body)?.unwrap_or(Role::Viewer);
    let (a, email, name, password) = (app.clone(), s(&body, "email").to_string(), s(&body, "name").to_string(), s(&body, "password").to_string());
    let u = blocking(move || a.auth.create_user(&email, &name, role, &password)).await?;
    log(&app, &who, "user.create", &u.id, json!({"email": u.email, "role": u.role.name()}));
    Ok(Json(u.json()))
}

/// `PUT /api/users/{id}` — any of `name`, `email`, `role`, `password`, `disabled`.
async fn user_update(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>, Json(body): Json<J>) -> Res {
    let me = caller(&who)?.clone();
    let role = role_of(&body)?;
    let before = app.auth.user(&id).ok_or_else(|| err(StatusCode::NOT_FOUND, "No such user."))?;
    let opt = |k: &str| body.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let (name, email, password, disabled) = (opt("name"), opt("email"), opt("password").filter(|x| !x.is_empty()), body.get("disabled").and_then(|v| v.as_bool()));
    if me.id == id && disabled == Some(true) {
        return Err(err(StatusCode::CONFLICT, "You cannot disable your own login."));
    }
    let new_password = password.is_some();
    // changing my own password here keeps the session I am using
    let keep = if me.id == id { me.session.clone() } else { None };
    let (a, uid) = (app.clone(), id.clone());
    let u = blocking(move || a.auth.update_user(&uid, name.as_deref(), email.as_deref(), role, password.as_deref(), disabled, keep.as_deref())).await.map_err(conflict)?;
    let mut d = serde_json::Map::new();
    d.insert("email".into(), json!(u.email));
    if before.role != u.role {
        d.insert("role".into(), json!(format!("{} → {}", before.role.name(), u.role.name())));
    }
    if new_password {
        d.insert("password".into(), json!("changed"));
    }
    if before.email != u.email {
        d.insert("was".into(), json!(before.email));
    }
    let action = if before.role != u.role {
        "user.role"
    } else if before.disabled != u.disabled {
        if u.disabled { "user.disable" } else { "user.enable" }
    } else if new_password {
        "user.password"
    } else {
        "user.update"
    };
    log(&app, &who, action, &u.id, J::Object(d));
    Ok(Json(u.json()))
}

/// `DELETE /api/users/{id}`
async fn user_delete(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    if app.auth.user(&id).is_none() {
        return Err(err(StatusCode::NOT_FOUND, "No such user."));
    }
    let a = app.clone();
    let u = blocking(move || a.auth.delete_user(&id)).await.map_err(conflict)?;
    log(&app, &who, "user.delete", &u.id, json!({"email": u.email, "role": u.role.name()}));
    Ok(Json(json!({"ok": true})))
}

/// `DELETE /api/users/{id}/sessions`: sign a person out everywhere.
async fn user_sessions_revoke(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    let u = app.auth.user(&id).ok_or_else(|| err(StatusCode::NOT_FOUND, "No such user."))?;
    let a = app.clone();
    let n = blocking(move || a.auth.revoke_sessions(|x| x.user_id == id)).await?;
    log(&app, &who, "session.revoke_all", &u.id, json!({"email": u.email, "sessions": n}));
    Ok(Json(json!({"ok": true, "signed_out": n})))
}

/// `GET /api/auth/sessions`: every open session.
async fn all_sessions(St(app): St, Extension(who): Extension<Who>) -> Res {
    let current = who.principal.as_ref().and_then(|p| p.session.clone());
    let list: Vec<J> = app
        .auth
        .sessions()
        .iter()
        .map(|x| {
            let mut j = x.json(app.auth.idle_ms, current.as_deref());
            let u = app.auth.user(&x.user_id);
            j["email"] = json!(u.as_ref().map(|u| u.email.clone()).unwrap_or_default());
            j["name"] = json!(u.map(|u| u.name).unwrap_or_else(|| "Shared password".into()));
            j
        })
        .collect();
    Ok(Json(json!({"sessions": list})))
}

/// `DELETE /api/auth/sessions/{id}`
async fn session_revoke(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    let (a, sid) = (app.clone(), id.clone());
    let n = blocking(move || a.auth.revoke_sessions(move |x| x.id() == sid)).await?;
    if n == 0 {
        return Err(err(StatusCode::NOT_FOUND, "No such session."));
    }
    log(&app, &who, "session.revoke", &id, J::Null);
    Ok(Json(json!({"ok": true})))
}

// ----------------------------------------------------------------- invitations

/// An invitation link: single use, expiring, with a role. Only the token's hash is stored.
pub fn invite(app: &App, email: Option<&str>, role: Role, by: &str, days: Option<u32>) -> Result<J> {
    let email = match email.map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) => auth::clean_email(e)?,
        None => String::new(),
    };
    if !email.is_empty() && app.auth.user_by_email(&email).is_some() {
        bail!("{email} already has an account here.");
    }
    let token = auth::new_token("fsi_");
    let now = now_ms();
    let days = days.unwrap_or(app.cfg.invite_days).clamp(1, 90);
    let (id, expires) = (format!("i{}", auth::hex(&rand::random::<[u8; 6]>())), now + days as Ms * 86_400_000);
    app.db.write("INSERT INTO meta_auth_invites VALUES (?, ?, ?, ?, ?, ?, ?, 0, '', 0)", &[&id, &auth::hex(&auth::sha(&token)), &email, &role.name(), &by, &now, &expires])?;
    let base = crate::notify::settings().public_url.clone().unwrap_or_default();
    Ok(json!({"id": id, "email": if email.is_empty() { J::Null } else { json!(email) }, "role": role.name(), "created_by": by, "created_at": now, "expires_at": expires,
              "accepted_at": null, "accepted_by": null, "revoked_at": null, "status": "pending", "token": token, "path": format!("/invite/{token}"), "url": format!("{base}/invite/{token}")}))
}

fn invites(app: &App) -> Result<Vec<J>> {
    let now = now_ms();
    let t = app.db.read("SELECT id, email, role, created_by, created_at, expires_at, accepted_at, accepted_by, revoked_at FROM meta_auth_invites ORDER BY created_at DESC")?;
    let z = |v: &crate::db::V| match v.as_i64() {
        Some(0) | None => J::Null,
        Some(n) => json!(n),
    };
    Ok(t.rows
        .iter()
        .map(|r| {
            let (exp, acc, rev) = (r[5].as_i64().unwrap_or(0), r[6].as_i64().unwrap_or(0), r[8].as_i64().unwrap_or(0));
            let status = if acc > 0 { "accepted" } else if rev > 0 { "revoked" } else if exp <= now { "expired" } else { "pending" };
            json!({"id": r[0].key(), "email": if r[1].key().is_empty() { J::Null } else { json!(r[1].key()) }, "role": r[2].key(), "created_by": r[3].key(), "created_at": r[4].json(),
                   "expires_at": exp, "accepted_at": z(&r[6]), "accepted_by": if r[7].key().is_empty() { J::Null } else { json!(r[7].key()) }, "revoked_at": z(&r[8]), "status": status})
        })
        .collect())
}

async fn send_invite(app: &App, inv: &J) -> bool {
    let Some(email) = inv["email"].as_str() else { return false };
    if !crate::notify::smtp_configured() || crate::notify::settings().public_url.is_none() {
        return false;
    }
    let body = format!("You have been invited to Featherstat as {}.\n\nOpen this link to accept (it works once, until it expires):\n{}\n", inv["role"].as_str().unwrap_or(""), inv["url"].as_str().unwrap_or(""));
    match crate::notify::send_plain_email(email, "Invitation to Featherstat", &body).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("invitation email to {email} failed: {e}");
            app.audit.add(Entry::new("server", "cli", "invitation.email_failed", inv["id"].as_str().unwrap_or(""), "", json!({"error": e})));
            false
        }
    }
}

/// `GET /api/invitations`
async fn invites_list(St(app): St) -> Res {
    let a = app.clone();
    let list = blocking(move || invites(&a)).await?;
    Ok(Json(json!({"invitations": list, "smtp": crate::notify::smtp_configured(), "default_days": app.cfg.invite_days})))
}

/// `POST /api/invitations` `{"email","role","expires_days"}` → the invitation with its
/// link (`url`, `token`), this one time.
async fn invite_create(St(app): St, Extension(who): Extension<Who>, Json(body): Json<J>) -> Res {
    let role = Role::parse(if s(&body, "role").is_empty() { "viewer" } else { s(&body, "role") }).ok_or_else(|| err(StatusCode::BAD_REQUEST, "The role is admin, editor or viewer."))?;
    let days = body.get("expires_days").and_then(|v| v.as_u64()).map(|d| d as u32);
    let me = caller(&who)?;
    let (a, email, by) = (app.clone(), s(&body, "email").to_string(), if me.kind == Kind::User { me.email.clone() } else { me.actor() });
    let mut inv = blocking(move || invite(&a, Some(&email), role, &by, days)).await?;
    log(&app, &who, "invitation.create", inv["id"].as_str().unwrap_or(""), json!({"email": inv["email"], "role": role.name()}));
    inv["emailed"] = json!(send_invite(&app, &inv).await);
    Ok(Json(inv))
}

/// `DELETE /api/invitations/{id}`: the link stops working.
async fn invite_revoke(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    let (a, id2) = (app.clone(), id.clone());
    let n = blocking(move || a.db.write("UPDATE meta_auth_invites SET revoked_at = ? WHERE id = ? AND accepted_at = 0 AND revoked_at = 0", &[&now_ms(), &id2])).await?;
    if n == 0 {
        return Err(err(StatusCode::NOT_FOUND, "No such pending invitation."));
    }
    log(&app, &who, "invitation.revoke", &id, J::Null);
    Ok(Json(json!({"ok": true})))
}

struct Invite {
    id: String,
    email: String,
    role: Role,
}

fn invite_by_token(app: &App, token: &str) -> Result<Invite, ApiError> {
    let gone = || err(StatusCode::NOT_FOUND, "This invitation link is not valid any more: it was used, revoked, or has expired. Ask for a new one.");
    if token.is_empty() {
        return Err(gone());
    }
    let t = app.db.read(&format!("SELECT id, email, role FROM meta_auth_invites WHERE hash = {} AND accepted_at = 0 AND revoked_at = 0 AND expires_at > {}", quote(&auth::hex(&auth::sha(token))), now_ms())).map_err(|_| gone())?;
    let r = t.rows.first().ok_or_else(gone)?;
    Ok(Invite { id: r[0].key(), email: r[1].key(), role: Role::parse(&r[2].key()).unwrap_or(Role::Viewer) })
}

#[derive(serde::Deserialize)]
struct TokenQ {
    token: Option<String>,
}

/// `GET /api/invitations/accept?token=`: what the link is for (shown before accepting).
async fn invite_peek(St(app): St, Extension(who): Extension<Who>, Query(q): Query<TokenQ>) -> Res {
    let inv = invite_by_token(&app, q.token.as_deref().unwrap_or("").trim())?;
    let me = who.principal.as_ref().filter(|x| x.kind == Kind::User);
    Ok(Json(json!({
        "valid": true, "role": inv.role.name(),
        "email": if inv.email.is_empty() { J::Null } else { json!(inv.email) },
        // an account for that address exists already: the invitation has nothing to add
        "account_exists": !inv.email.is_empty() && app.auth.user_by_email(&inv.email).is_some(),
        "signed_in_as": me.map(|x| x.email.clone()),
        "min_password": auth::MIN_PASSWORD,
    })))
}

/// `POST /api/invitations/accept` `{"token","name","password"[,"email"]}`: create the
/// account the invitation is for, with its role, and sign in.
async fn invite_accept(St(app): St, Extension(who): Extension<Who>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(body): Json<J>) -> Response {
    let key = format!("invite:{}", who.ip);
    if let Some(until) = app.auth.limiter.lock().blocked(std::slice::from_ref(&key), now_ms()) {
        return too_many(until);
    }
    let inv = match invite_by_token(&app, s(&body, "token").trim()) {
        Ok(i) => i,
        Err(e) => {
            app.auth.limiter.lock().fail(&key, FREE_IP, now_ms());
            return e.into_response();
        }
    };
    if who.principal.as_ref().map(|x| x.kind == Kind::User).unwrap_or(false) {
        return err(StatusCode::CONFLICT, "You are signed in already. An invitation creates a new account: sign out first, or pass the link on.").into_response();
    }
    let (a, name, password, email_in, agent, ip) = (app.clone(), s(&body, "name").to_string(), s(&body, "password").to_string(), s(&body, "email").to_string(), ua(&headers), who.ip.clone());
    let (inv_id, inv_email, role) = (inv.id.clone(), inv.email.clone(), inv.role);
    let res = blocking(move || {
        let email = if inv_email.is_empty() { auth::clean_email(&email_in)? } else { inv_email.clone() };
        if a.auth.user_by_email(&email).is_some() {
            bail!("There is already an account for {email}. Sign in instead.");
        }
        auth::check_password_rules(&password)?;
        // single use: claimed before the account is made
        if a.db.write("UPDATE meta_auth_invites SET accepted_at = ?, accepted_by = ? WHERE id = ? AND accepted_at = 0 AND revoked_at = 0", &[&now_ms(), &email, &inv_id])? == 0 {
            bail!("This invitation was just used.");
        }
        let u = match a.auth.create_user(&email, &name, role, &password) {
            Ok(u) => u,
            Err(e) => {
                // (the link is good for another try)
                a.db.write("UPDATE meta_auth_invites SET accepted_at = 0, accepted_by = '' WHERE id = ?", &[&inv_id]).ok();
                return Err(e);
            }
        };
        let t = a.auth.new_session(&u.id, &agent, &ip)?;
        Ok((u, t))
    })
    .await;
    match res {
        Ok((user, token)) => {
            app.audit.add(Entry::new(&user.email, "user", "invitation.accept", &inv.id, &who.ip, json!({"email": user.email, "role": inv.role.name()})));
            signed_in(&app, &headers, addr, &token, json!({"ok": true, "user": user.json()}))
        }
        Err(e) => ApiError(StatusCode::CONFLICT, e.1).into_response(),
    }
}

// ------------------------------------------------------------------------ keys

fn by_of(p: &Principal) -> String {
    if p.kind == Kind::User { p.email.clone() } else { p.actor() }
}

/// `GET /api/keys`: every API key (never a token).
async fn keys(St(app): St) -> Res {
    let mut list: Vec<J> = app.auth.keys().iter().map(|k| k.json()).collect();
    if app.auth.has_env_ingest() {
        list.push(json!({"id": "env", "name": "FEATHERSTAT_INGEST_TOKEN", "scope": "ingest", "project": null, "site": null, "source": null, "prefix": "", "created_at": null, "created_by": "server settings", "last_used": null, "revoked_at": null, "builtin": true}));
    }
    // (ingest is open without a key only in demo mode)
    Ok(Json(json!({"keys": list, "ingest_open": app.auth.demo})))
}

/// `POST /api/keys` `{"name","scope","project"}` → the key, with its `token` this one
/// time. For data from one part of a project, make a source instead: its key decides
/// project and source. A key made here with `project` decides the project only.
async fn key_create(St(app): St, Extension(who): Extension<Who>, Json(body): Json<J>) -> Res {
    let p = caller(&who)?.clone();
    let scope = Scope::parse(s(&body, "scope")).ok_or_else(|| err(StatusCode::BAD_REQUEST, "The scope is ingest, read or admin."))?;
    let project = match s(&body, "project").trim() {
        "" => s(&body, "site").trim().to_string(),
        x => app.projects.project(x).map(|p| p.slug).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("no such project: {x}")))?,
    };
    let (a, name) = (app.clone(), s(&body, "name").to_string());
    let by = by_of(&p);
    let (token, key) = blocking(move || a.auth.create_key(&name, scope, Some(&project), None, &by)).await?;
    log(&app, &who, "key.create", &key.id, json!({"name": key.name, "scope": key.scope.name(), "project": key.site}));
    let mut j = key.json();
    j["token"] = json!(token);
    Ok(Json(j))
}

/// `DELETE /api/keys/{id}`: revoke. The key stops working at once and stays in the list.
async fn key_revoke(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>) -> Res {
    if id == "env" {
        return Err(err(StatusCode::BAD_REQUEST, "This key comes from the FEATHERSTAT_INGEST_TOKEN setting. Remove the setting and restart the server to retire it."));
    }
    if !app.auth.keys().iter().any(|k| k.id == id) {
        return Err(err(StatusCode::NOT_FOUND, "No such key."));
    }
    let a = app.clone();
    let key = blocking(move || a.auth.revoke_key(&id)).await?;
    log(&app, &who, "key.revoke", &key.id, json!({"name": key.name, "scope": key.scope.name(), "project": key.site, "source": key.source}));
    Ok(Json(key.json()))
}

// ------------------------------------------------------------------- audit log

#[derive(serde::Deserialize)]
pub struct AuditQ {
    pub action: Option<String>,
    pub actor: Option<String>,
    pub q: Option<String>,
    pub before: Option<String>,
    pub limit: Option<usize>,
}

/// `GET /api/audit?action=&actor=&q=&limit=100&before=`
async fn audit_log(St(app): St, Query(q): Query<AuditQ>) -> Res {
    let a = app.clone();
    let (entries, next) = blocking(move || {
        // what happened a second ago should be in the answer
        let conn = a.db.connect()?;
        {
            let _g = a.db.gate.read();
            a.audit.flush(&conn).ok();
        }
        audit::query(&conn, &audit::Filter { action: q.action, actor: q.actor, q: q.q, before: q.before.and_then(|b| b.parse().ok()), limit: q.limit.unwrap_or(100) })
    })
    .await?;
    Ok(Json(json!({"entries": entries, "next": next, "retention_days": app.auth.audit_days})))
}

// ------------------------------------------------------------------------- CLI

#[derive(clap::Subcommand)]
pub enum UserCmd {
    /// Create a login
    Add {
        #[arg(long)]
        email: String,
        /// Display name (default: the part of the email before the @)
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, default_value = "admin", value_parser = ["admin", "editor", "viewer"])]
        role: String,
        /// The password. Leave out to be asked for it (or to pipe it on standard input)
        #[arg(long, env = "FEATHERSTAT_USER_PASSWORD", hide_env_values = true)]
        password: Option<String>,
    },
    /// List logins
    List,
    /// Set a new password, and sign the login out everywhere
    Passwd {
        #[arg(long)]
        email: String,
        #[arg(long, env = "FEATHERSTAT_USER_PASSWORD", hide_env_values = true)]
        password: Option<String>,
    },
    /// Change a login's role
    Role {
        #[arg(long)]
        email: String,
        #[arg(long, value_parser = ["admin", "editor", "viewer"])]
        role: String,
    },
    /// Delete a login
    Remove {
        #[arg(long)]
        email: String,
    },
    /// Stop a login from signing in
    Disable {
        #[arg(long)]
        email: String,
    },
    /// Let a disabled login sign in again
    Enable {
        #[arg(long)]
        email: String,
    },
}

/// One line from the terminal without echo, or from standard input when it is piped.
fn read_password(prompt: &str) -> Result<String> {
    use std::io::{BufRead, Write};
    let tty = unsafe { libc::isatty(0) } == 1;
    let mut saved: Option<libc::termios> = None;
    if tty {
        eprint!("{prompt}");
        std::io::stderr().flush().ok();
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) == 0 {
                saved = Some(t);
                t.c_lflag &= !libc::ECHO;
                libc::tcsetattr(0, libc::TCSANOW, &t);
            }
        }
    }
    let mut line = String::new();
    let res = std::io::stdin().lock().read_line(&mut line);
    if let Some(t) = saved {
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) };
        eprintln!();
    }
    res?;
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

pub fn password_arg(given: &Option<String>) -> Result<String> {
    match given {
        Some(p) => Ok(p.clone()),
        None => {
            let p = read_password(&format!("Password (at least {} characters): ", auth::MIN_PASSWORD))?;
            if unsafe { libc::isatty(0) } == 1 && read_password("Again: ")? != p {
                bail!("the two passwords are not the same");
            }
            Ok(p)
        }
    }
}

/// `featherstat user add|list|passwd|role|remove|disable|enable`: works on the database
/// file itself, for getting back in when locked out and for scripts. The server must be
/// stopped: it holds the file.
pub fn cli(app: &App, cmd: &UserCmd) -> Result<()> {
    let a = &app.auth;
    let find = |email: &str| -> Result<auth::User> {
        let e = email.trim().to_lowercase();
        a.user_by_email(&e).ok_or_else(|| anyhow!("there is no account for {e} (see: featherstat user list)"))
    };
    let note = |action: &str, u: &auth::User, detail: J| audit::write_now(&a.db.connect()?, Entry::new("cli", "cli", action, &u.id, "", detail));
    match cmd {
        UserCmd::List => {
            if a.users().is_empty() {
                println!("no accounts yet");
            }
            for u in a.users() {
                println!("{:<36} {:<8} {}{}", u.email, u.role.name(), u.name, if u.disabled { "  [disabled]" } else { "" });
            }
        }
        UserCmd::Add { email, name, role, password } => {
            let role = Role::parse(role).ok_or_else(|| anyhow!("the role is admin, editor or viewer"))?;
            // complain about the email before asking for a password
            let email = auth::clean_email(email)?;
            if a.user_by_email(&email).is_some() {
                bail!("there is already an account for {email}");
            }
            let u = a.create_user(&email, name, role, &password_arg(password)?)?;
            note("user.create", &u, json!({"email": u.email, "role": role.name()}))?;
            println!("created {} ({})", u.email, role.name());
        }
        UserCmd::Passwd { email, password } => {
            let u = find(email)?;
            let pw = password_arg(password)?;
            let before = a.sessions().iter().filter(|x| x.user_id == u.id).count();
            a.update_user(&u.id, None, None, None, Some(&pw), None, None)?;
            note("user.password", &u, json!({"email": u.email}))?;
            println!("password changed for {}; signed out of {before} session(s)", u.email);
        }
        UserCmd::Role { email, role } => {
            let u = find(email)?;
            let role = Role::parse(role).ok_or_else(|| anyhow!("the role is admin, editor or viewer"))?;
            let now = a.update_user(&u.id, None, None, Some(role), None, None, None).map_err(|e| anyhow!("{}: {e}", u.email))?;
            note("user.role", &u, json!({"email": u.email, "role": format!("{} → {}", u.role.name(), now.role.name())}))?;
            println!("{} is now {}", u.email, role.name());
        }
        UserCmd::Remove { email } => {
            let u = find(email)?;
            a.delete_user(&u.id).map_err(|e| anyhow!("{}: {e}", u.email))?;
            note("user.delete", &u, json!({"email": u.email}))?;
            println!("removed {}", u.email);
        }
        UserCmd::Disable { email } | UserCmd::Enable { email } => {
            let off = matches!(cmd, UserCmd::Disable { .. });
            let u = find(email)?;
            let u = a.update_user(&u.id, None, None, None, None, Some(off), None).map_err(|e| anyhow!("{}: {e}", u.email))?;
            note(if off { "user.disable" } else { "user.enable" }, &u, json!({"email": u.email}))?;
            println!("{} is {}", u.email, if off { "disabled" } else { "enabled" });
        }
    }
    a.flush().ok();
    Ok(())
}
