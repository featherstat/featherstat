//! Dashboards: JSON documents stored as-is (docs/API.md §6).

use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::auth::Who;
use crate::db::{quote, V};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde_json::{json, Value as J};

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { "dashboard".into() } else { out.chars().take(48).collect() }
}

pub fn load(app: &App, id: &str) -> anyhow::Result<Option<J>> {
    let t = app.db.read(&format!("SELECT doc FROM meta_dashboards WHERE id = {}", quote(id)))?;
    Ok(match t.rows.first().and_then(|r| r.first()) {
        Some(V::S(s)) => Some(serde_json::from_str(s)?),
        _ => None,
    })
}

pub fn store(app: &App, id: &str, mut doc: J) -> anyhow::Result<J> {
    if !doc.is_object() {
        anyhow::bail!("a dashboard is a JSON object");
    }
    let now = now_ms();
    doc["id"] = json!(id);
    doc["updated_at"] = json!(now);
    if doc.get("title").and_then(|t| t.as_str()).unwrap_or("").is_empty() {
        doc["title"] = json!("Untitled dashboard");
    }
    if !doc.get("widgets").map(|w| w.is_array()).unwrap_or(false) {
        doc["widgets"] = json!([]);
    }
    let conn = app.db.connect()?;
    let text = doc.to_string();
    conn.execute_batch("BEGIN TRANSACTION;")?;
    conn.execute("DELETE FROM meta_dashboards WHERE id = ?", [id])?;
    conn.execute("INSERT INTO meta_dashboards VALUES (?, ?, ?)", duckdb::params![id, text, now])?;
    conn.execute_batch("COMMIT;")?;
    Ok(doc)
}

/// A dashboard is pinned to a project (and optionally one source of it) with `project` /
/// `source`, or follows whatever scope its viewer has chosen (both null). Stored as UUIDs,
/// whatever the client named them by. The server stores the pin; the page that shows the
/// dashboard sends it as `?project=&source=` with its queries.
fn pin(app: &App, doc: &mut J) -> anyhow::Result<()> {
    if !doc.is_object() {
        return Ok(());
    }
    let named = |d: &J, k: &str| d.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let (project, source) = (named(doc, "project"), named(doc, "source"));
    let p = match &project {
        Some(x) => Some(app.projects.project(x).ok_or_else(|| anyhow::anyhow!("no such project: {x}"))?),
        None => None,
    };
    let s = match (&source, &p) {
        (Some(x), Some(p)) => Some(app.projects.source_in(&p.id, x).ok_or_else(|| anyhow::anyhow!("the project '{}' has no source '{x}'", p.slug))?),
        (Some(_), None) => anyhow::bail!("a dashboard pinned to a source needs its project"),
        _ => None,
    };
    doc["project"] = p.map(|p| json!(p.id)).unwrap_or(J::Null);
    doc["source"] = s.map(|s| json!(s.id)).unwrap_or(J::Null);
    Ok(())
}

/// `GET /api/dashboards[?project=]`: with a project, the dashboards pinned to it and the
/// ones that are not pinned at all.
pub async fn list_dashboards(St(app): St, scope: crate::projects::Scope) -> Res {
    let list = blocking(move || {
        let t = app.db.read("SELECT doc FROM meta_dashboards ORDER BY updated_at DESC")?;
        Ok(t.rows
            .iter()
            .filter_map(|r| match &r[0] {
                V::S(s) => serde_json::from_str::<J>(s).ok(),
                _ => None,
            })
            .filter(|d| match scope.project.as_deref().and_then(|slug| app.projects.project(slug)) {
                Some(p) => d.get("project").and_then(|v| v.as_str()).is_none_or(|x| x == p.id),
                None => true,
            })
            .map(|d| {
                json!({
                    "id": d["id"], "title": d["title"], "description": d.get("description").cloned().unwrap_or(json!("")),
                    "tags": d.get("tags").cloned().unwrap_or(json!([])), "updated_at": d["updated_at"],
                    "owner": d.get("owner").cloned().unwrap_or(J::Null), "updated_by": d.get("updated_by").cloned().unwrap_or(J::Null),
                    "widget_count": d["widgets"].as_array().map(|w| w.len()).unwrap_or(0),
                    "project": d.get("project").cloned().unwrap_or(J::Null), "source": d.get("source").cloned().unwrap_or(J::Null),
                })
            })
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(json!({"dashboards": list})))
}

pub async fn get_dashboard(St(app): St, Path(id): Path<String>) -> Res {
    match blocking(move || load(&app, &id)).await? {
        Some(d) => Ok(Json(d)),
        None => Err(ApiError(StatusCode::NOT_FOUND, "no such dashboard".into())),
    }
}

/// Who made a dashboard and who touched it last. `owner`, `created_by` and `created_at` are
/// set once, by the server, and survive every later save; `updated_by` is whoever saves.
fn stamp(doc: &mut J, who: &Who, old: Option<&J>) {
    let me = who.principal.as_ref().map(|p| p.stamp()).unwrap_or(J::Null);
    if !doc.is_object() {
        return;
    }
    for k in ["owner", "created_by", "created_at"] {
        doc[k] = match old {
            Some(o) => o.get(k).cloned().unwrap_or(J::Null),
            None if k == "created_at" => json!(now_ms()),
            None => me.clone(),
        };
    }
    doc["updated_by"] = me;
}

pub async fn create_dashboard(St(app): St, Extension(who): Extension<Who>, Json(mut doc): Json<J>) -> Res {
    stamp(&mut doc, &who, None);
    Ok(Json(
        blocking(move || {
            pin(&app, &mut doc)?;
            let wanted = doc.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(slug).unwrap_or_else(|| slug(doc.get("title").and_then(|t| t.as_str()).unwrap_or("dashboard")));
            let mut id = wanted.clone();
            let mut n = 2;
            while load(&app, &id)?.is_some() {
                id = format!("{wanted}-{n}");
                n += 1;
            }
            store(&app, &id, doc)
        })
        .await?,
    ))
}

pub async fn put_dashboard(St(app): St, Extension(who): Extension<Who>, Path(id): Path<String>, Json(mut doc): Json<J>) -> Res {
    // an edited built-in is the user's from now on: upgrades leave it alone
    if let Some(o) = doc.as_object_mut() {
        o.remove("builtin");
    }
    Ok(Json(
        blocking(move || {
            let old = load(&app, &id)?;
            pin(&app, &mut doc)?;
            stamp(&mut doc, &who, old.as_ref());
            store(&app, &id, doc)
        })
        .await?,
    ))
}

pub async fn delete_dashboard(St(app): St, Path(id): Path<String>) -> Res {
    blocking(move || Ok(app.db.write("DELETE FROM meta_dashboards WHERE id = ?", &[&id])?)).await?;
    Ok(Json(json!({"ok": true})))
}
