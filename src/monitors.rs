//! Uptime monitors: URLs probed on an interval. Every probe is a row in the
//! `checks` dataset (docs/API.md §7).

use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::db::{quote, V};
use crate::ingest::CHECKS;
use crate::schema::*;
use ahash::AHashMap;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::Json;
use parking_lot::Mutex;
use serde_json::{json, Value as J};
use std::sync::Arc;

#[derive(Clone, Default)]
struct Last {
    at: Ms,
    ok: bool,
    latency: f64,
    error: String,
    started: Ms,
}

static STATE: crate::app::PerApp<Mutex<AHashMap<String, Last>>> = crate::app::PerApp::new();

fn docs(app: &App) -> anyhow::Result<Vec<J>> {
    let t = app.db.read("SELECT doc FROM meta_monitors")?;
    let mut v: Vec<J> = t
        .rows
        .iter()
        .filter_map(|r| match &r[0] {
            V::S(s) => serde_json::from_str::<J>(s).ok(),
            _ => None,
        })
        .collect();
    v.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(v)
}

fn normalise(mut d: J, id: &str) -> anyhow::Result<J> {
    let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let url = d.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if name.is_empty() {
        anyhow::bail!("a monitor needs a name");
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        anyhow::bail!("a monitor needs an http(s) url");
    }
    let num = |d: &J, k: &str, def: f64, lo: f64, hi: f64| d.get(k).and_then(|v| v.as_f64()).unwrap_or(def).clamp(lo, hi);
    let out = json!({
        "id": id, "name": name, "url": url,
        "interval_s": num(&d, "interval_s", 30.0, 5.0, 3600.0) as i64,
        "timeout_ms": num(&d, "timeout_ms", 5000.0, 200.0, 60000.0) as i64,
        "expect_status": num(&d, "expect_status", 200.0, 100.0, 599.0) as i64,
        "enabled": d.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
        // the project (its UUID) this monitor belongs to: its checks are stored under it. null = none
        "project": d.get("project").and_then(|v| v.as_str()).map(str::trim).filter(|p| !p.is_empty()),
        // who to tell when it goes down (null = nobody); see alerts::monitor_rule
        "notify": crate::alerts::monitor_notify(&d),
    });
    d = out;
    Ok(d)
}

/// A monitor's project, stored as its UUID whatever the client named it by.
fn pin_project(app: &App, d: &mut J) -> anyhow::Result<()> {
    if let Some(p) = d["project"].as_str().map(str::to_string) {
        d["project"] = json!(app.projects.project(&p).ok_or_else(|| anyhow::anyhow!("no such project: {p}"))?.id);
    }
    Ok(())
}

fn save(app: &App, d: &J) -> anyhow::Result<()> {
    let id = d["id"].as_str().unwrap_or("");
    let conn = app.db.connect()?;
    conn.execute_batch("BEGIN TRANSACTION;")?;
    conn.execute("DELETE FROM meta_monitors WHERE id = ?", [id])?;
    conn.execute("INSERT INTO meta_monitors VALUES (?, ?)", [id, &d.to_string()])?;
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

fn with_status(app: &App, list: Vec<J>) -> anyhow::Result<Vec<J>> {
    if list.is_empty() {
        return Ok(list);
    }
    let now = now_ms();
    let slot = 30 * MIN;
    let start = floor_to(now, slot, 0) - 47 * slot;
    let agg = app.db.read(&format!(
        "SELECT monitor, avg(ok) FILTER (WHERE ts >= {d1}), avg(ok) FILTER (WHERE ts >= {d7}), avg(ok), avg(latency_ms) FILTER (WHERE ts >= {d1} AND ok = 1) FROM checks WHERE ts >= {d30} GROUP BY 1",
        d1 = now - DAY,
        d7 = now - 7 * DAY,
        d30 = now - 30 * DAY
    ))?;
    let bars = app.db.read(&format!("SELECT monitor, (ts - {start}) // {slot} AS slot, avg(ok) FROM checks WHERE ts >= {start} GROUP BY 1, 2"))?;
    let state = STATE.of(&app).lock().clone();
    Ok(list
        .into_iter()
        .map(|mut m| {
            let name = m["name"].as_str().unwrap_or("").to_string();
            let a = agg.rows.iter().find(|r| r[0].key() == name);
            let get = |i: usize| a.and_then(|r| r[i].as_f64()).map(crate::db::num).unwrap_or(J::Null);
            let mut b: Vec<J> = vec![J::Null; 48];
            for r in bars.rows.iter().filter(|r| r[0].key() == name) {
                if let (Some(s), Some(v)) = (r[1].as_i64(), r[2].as_f64()) {
                    if (0..48).contains(&s) {
                        b[s as usize] = crate::db::num((v * 1000.0).round() / 1000.0);
                    }
                }
            }
            let last = state.get(m["id"].as_str().unwrap_or(""));
            m["status"] = json!(match last {
                Some(l) if l.at > 0 => if l.ok { "up" } else { "down" },
                _ => "unknown",
            });
            m["last_checked"] = last.filter(|l| l.at > 0).map(|l| json!(l.at)).unwrap_or(J::Null);
            m["last_latency_ms"] = last.filter(|l| l.at > 0).map(|l| crate::db::num(l.latency)).unwrap_or(J::Null);
            m["last_error"] = last.filter(|l| !l.error.is_empty()).map(|l| json!(l.error)).unwrap_or(J::Null);
            m["uptime_24h"] = get(1);
            m["uptime_7d"] = get(2);
            m["uptime_30d"] = get(3);
            m["avg_latency_24h"] = get(4);
            m["bars"] = J::Array(b);
            m
        })
        .collect())
}

/// `GET /api/monitors[?project=]`: with a project, that project's monitors only.
pub async fn list(St(app): St, scope: crate::projects::Scope) -> Res {
    let list = blocking(move || {
        let mut all = docs(&app)?;
        if let Some(p) = scope.project.as_deref().and_then(|slug| app.projects.project(slug)) {
            all.retain(|m| m["project"].as_str() == Some(p.id.as_str()));
        }
        with_status(&app, all)
    })
    .await?;
    Ok(Json(json!({"monitors": list})))
}

pub async fn create(St(app): St, Json(body): Json<J>) -> Res {
    let m = blocking(move || {
        let id: String = format!("m{:08x}", rand::random::<u32>());
        let mut d = normalise(body, &id)?;
        pin_project(&app, &mut d)?;
        save(&app, &d)?;
        crate::alerts::sync_monitor(&app, &d)?;
        Ok(with_status(&app, vec![d])?.remove(0))
    })
    .await?;
    Ok(Json(m))
}

pub async fn update(St(app): St, Path(id): Path<String>, Json(body): Json<J>) -> Res {
    let m = blocking(move || {
        let existing = app.db.read(&format!("SELECT doc FROM meta_monitors WHERE id = {}", quote(&id)))?;
        let Some(V::S(old)) = existing.rows.first().and_then(|r| r.first()).cloned() else { return Ok(None) };
        let mut merged: J = serde_json::from_str(&old)?;
        if let (Some(m), Some(b)) = (merged.as_object_mut(), body.as_object()) {
            for (k, v) in b {
                m.insert(k.clone(), v.clone());
            }
        }
        let mut d = normalise(merged, &id)?;
        pin_project(&app, &mut d)?;
        save(&app, &d)?;
        crate::alerts::sync_monitor(&app, &d)?;
        Ok(Some(with_status(&app, vec![d])?.remove(0)))
    })
    .await?;
    m.map(Json).ok_or(ApiError(StatusCode::NOT_FOUND, "no such monitor".into()))
}

pub async fn remove(St(app): St, Path(id): Path<String>) -> Res {
    blocking(move || {
        STATE.of(&app).lock().remove(&id);
        crate::alerts::remove_monitor(&app, &id)?;
        Ok(app.db.write("DELETE FROM meta_monitors WHERE id = ?", &[&id])?)
    })
    .await?;
    Ok(Json(json!({"ok": true})))
}

/// The prober: wakes every second and fires the monitors that are due.
pub async fn prober(app: Arc<App>) {
    let client = match crate::outbound::client(concat!("featherstat-uptime/", env!("CARGO_PKG_VERSION")), 5).build() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("uptime prober disabled: {e}");
            return;
        }
    };
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(1));
    let mut cached: Vec<J> = Vec::new();
    let mut loaded = 0;
    loop {
        iv.tick().await;
        let now = now_ms();
        if now - loaded > 5000 {
            let a = app.clone();
            if let Ok(Ok(v)) = tokio::task::spawn_blocking(move || docs(&a)).await {
                cached = v;
            }
            loaded = now;
        }
        for m in cached.iter().filter(|m| m["enabled"].as_bool().unwrap_or(true)) {
            let id = m["id"].as_str().unwrap_or("").to_string();
            let interval = m["interval_s"].as_i64().unwrap_or(30) * 1000;
            {
                let mut st = STATE.of(&app).lock();
                let e = st.entry(id.clone()).or_default();
                if now - e.started < interval {
                    continue;
                }
                e.started = now;
            }
            let (app, client) = (app.clone(), client.clone());
            let (name, url) = (m["name"].as_str().unwrap_or("").to_string(), m["url"].as_str().unwrap_or("").to_string());
            let site = m["project"].as_str().and_then(|p| app.projects.project(p)).map(|p| p.slug).unwrap_or_default();
            let timeout = m["timeout_ms"].as_u64().unwrap_or(5000);
            let expect = m["expect_status"].as_i64().unwrap_or(200);
            tokio::spawn(async move {
                let t0 = std::time::Instant::now();
                let refused = reqwest::Url::parse(&url).ok().and_then(|u| crate::outbound::check(&u).err());
                let res = match refused {
                    Some(why) => Err(why.to_string()),
                    None => client.get(&url).timeout(std::time::Duration::from_millis(timeout)).send().await.map_err(|e| if e.is_timeout() { format!("timed out after {timeout} ms") } else if e.is_connect() { "connection failed".to_string() } else { e.to_string() }),
                };
                let latency = t0.elapsed().as_secs_f64() * 1000.0;
                let (ok, status, error) = match res {
                    Ok(r) => {
                        let s = r.status().as_u16() as i64;
                        (s == expect, s, if s == expect { String::new() } else { format!("status {s}, expected {expect}") })
                    }
                    Err(e) => (false, 0, e),
                };
                let at = now_ms();
                let mut row = App::check_row(&name, &url, ok, status, latency, &error, at);
                crate::projects::stamp(CHECKS, &mut row, Some(&site), None);
                app.ingest(CHECKS, vec![row]);
                let mut st = STATE.of(&app).lock();
                let e = st.entry(id).or_default();
                e.at = at;
                e.ok = ok;
                e.latency = latency;
                e.error = error;
            });
        }
    }
}
