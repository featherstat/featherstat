//! Notification channels (webhook, Slack, email), delivery with retries, and
//! the dead-man heartbeat (docs/API.md §11).

use crate::alerts::{db_delete, db_docs, db_put, history_add};
use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::schema::Ms;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::Json;
use parking_lot::Mutex;
use serde_json::{json, Value as J};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

pub const T_CHANNELS: &str = "meta_alert_channels";

// ------------------------------------------------------------------- settings

#[derive(Clone, Default, Debug)]
pub struct Settings {
    /// e.g. smtps://user:pass@smtp.example.com:465 or smtp://host:587?tls=required
    pub smtp_url: Option<String>,
    /// e.g. "Featherstat <alerts@example.com>"
    pub smtp_from: Option<String>,
    /// Pinged once a minute while the server is healthy.
    pub heartbeat_url: Option<String>,
    /// Where people reach the dashboard, for links in notifications.
    pub public_url: Option<String>,
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();

/// Called once from `main` with the parsed flags; without it the environment is read.
pub fn configure(smtp_url: Option<String>, smtp_from: Option<String>, heartbeat_url: Option<String>, public_url: Option<String>) {
    let clean = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let _ = SETTINGS.set(Settings { smtp_url: clean(smtp_url), smtp_from: clean(smtp_from), heartbeat_url: clean(heartbeat_url), public_url: clean(public_url).map(|u| u.trim_end_matches('/').to_string()) });
}

pub fn settings() -> &'static Settings {
    SETTINGS.get_or_init(|| {
        let env = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        Settings { smtp_url: env("FEATHERSTAT_SMTP_URL"), smtp_from: env("FEATHERSTAT_SMTP_FROM"), heartbeat_url: env("FEATHERSTAT_HEARTBEAT_URL"), public_url: env("FEATHERSTAT_PUBLIC_URL").map(|u| u.trim_end_matches('/').to_string()) }
    })
}

pub fn smtp_configured() -> bool {
    let s = settings();
    s.smtp_url.is_some() && s.smtp_from.is_some()
}

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    crate::outbound::client(concat!("featherstat-alerts/", env!("CARGO_PKG_VERSION")), 3)
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
});

// ------------------------------------------------------------------- notices

/// One thing to tell people: an alert started, is still going, or is over.
#[derive(Clone, Debug)]
pub struct Notice {
    /// firing | resolved | test
    pub event: &'static str,
    /// a repeat of an earlier "firing" notice
    pub reminder: bool,
    /// a "firing" notice for an alert that went from the warning level past the threshold
    pub escalated: bool,
    pub rule_id: String,
    pub rule_name: String,
    pub severity: String,
    /// "warning" when only the warning threshold is crossed, otherwise the rule's severity
    pub level: String,
    pub group: J,
    pub group_key: String,
    pub value: Option<f64>,
    pub threshold: f64,
    pub condition: String,
    pub window_s: i64,
    pub message: String,
    pub started_at: Ms,
    pub at: Ms,
}

pub fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "n/a".into();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let a = v.abs();
    let s = if a >= 100.0 { format!("{v:.1}") } else if a >= 1.0 { format!("{v:.2}") } else { format!("{v:.4}") };
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn fmt_duration(s: i64) -> String {
    if s % 86_400 == 0 && s >= 86_400 {
        format!("{} d", s / 86_400)
    } else if s % 3600 == 0 && s >= 3600 {
        format!("{} h", s / 3600)
    } else if s % 60 == 0 && s >= 60 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

pub fn condition_words(op: &str) -> &'static str {
    match op {
        "above" => "above",
        "above_or_equal" => "at or above",
        "below" => "below",
        "below_or_equal" => "at or below",
        "equals" => "equal to",
        "not_equals" => "not equal to",
        _ => "compared with",
    }
}

impl Notice {
    pub fn group_text(&self) -> String {
        match self.group.as_object() {
            Some(o) if !o.is_empty() => o.iter().map(|(k, v)| format!("{k}: {}", v.as_str().map(|s| if s.is_empty() { "(none)" } else { s }).unwrap_or(""))).collect::<Vec<_>>().join(", "),
            _ => String::new(),
        }
    }

    pub fn word(&self) -> &'static str {
        match (self.event, self.reminder) {
            ("resolved", _) => "Resolved",
            ("test", _) => "Test",
            (_, true) => "Still firing",
            _ if self.escalated => "Got worse",
            _ => "Firing",
        }
    }

    /// "Error rate above 5% (service: api)"
    pub fn subject(&self) -> String {
        let g = self.group_text();
        if g.is_empty() { self.rule_name.clone() } else { format!("{} ({g})", self.rule_name) }
    }

    pub fn url(&self) -> Option<String> {
        let base = settings().public_url.as_ref()?;
        Some(if self.rule_id.is_empty() { format!("{base}/alerts") } else { format!("{base}/alerts/{}", self.rule_id) })
    }

    /// The JSON body a generic webhook receives (docs/API.md §11).
    pub fn payload(&self) -> J {
        json!({
            "source": "featherstat",
            "version": 1,
            "event": self.event,
            "reminder": self.reminder,
            "escalated": self.escalated,
            "title": format!("{}: {}", self.word(), self.subject()),
            "message": self.message,
            "rule": {"id": self.rule_id, "name": self.rule_name, "severity": self.severity},
            "level": self.level,
            "group": self.group,
            "group_key": self.group_key,
            "value": crate::db::opt_num(self.value),
            "condition": self.condition,
            "threshold": crate::db::num(self.threshold),
            "window_s": self.window_s,
            "started_at": self.started_at,
            "at": self.at,
            "url": self.url(),
        })
    }

    fn slack(&self) -> J {
        let (color, dot) = match (self.event, self.level.as_str()) {
            ("resolved", _) => ("#2e9e5b", ":large_green_circle:"),
            ("test", _) | (_, "info") => ("#5b6ee1", ":large_blue_circle:"),
            (_, "warning") => ("#d9a514", ":large_yellow_circle:"),
            _ => ("#d92d20", ":red_circle:"),
        };
        let subject = slack_escape(&self.subject());
        let title = match self.url() {
            Some(u) => format!("<{u}|{subject}>"),
            None => subject.clone(),
        };
        let mut fields = vec![
            json!({"type": "mrkdwn", "text": format!("*Value*\n{}", self.value.map(fmt_num).unwrap_or_else(|| "no data".into()))}),
            json!({"type": "mrkdwn", "text": format!("*Condition*\n{} {} over {}", condition_words(&self.condition), fmt_num(self.threshold), fmt_duration(self.window_s))}),
            json!({"type": "mrkdwn", "text": format!("*Severity*\n{}", self.severity)}),
        ];
        if self.started_at > 0 {
            let secs = self.started_at / 1000;
            fields.push(json!({"type": "mrkdwn", "text": format!("*Started*\n<!date^{secs}^{{date_short_pretty}} {{time}}|{}>", iso(self.started_at))}));
        }
        let mut blocks = vec![json!({"type": "section", "text": {"type": "mrkdwn", "text": format!("{dot} *{}* · {title}\n{}", self.word(), slack_escape(&self.message))}})];
        if self.event != "test" {
            blocks.push(json!({"type": "section", "fields": fields}));
        }
        blocks.push(json!({"type": "context", "elements": [{"type": "mrkdwn", "text": "Sent by Featherstat"}]}));
        json!({
            "text": format!("{}: {}: {}", self.word(), self.subject(), self.message),
            "attachments": [{"color": color, "blocks": blocks}],
        })
    }

    fn email_text(&self) -> String {
        let mut out = format!("{}: {}\n\n{}\n", self.word(), self.subject(), self.message);
        if self.event != "test" {
            out += &format!(
                "\nValue:      {}\nCondition:  {} {} over the last {}\nSeverity:   {}\n",
                self.value.map(fmt_num).unwrap_or_else(|| "no data".into()),
                condition_words(&self.condition),
                fmt_num(self.threshold),
                fmt_duration(self.window_s),
                self.severity
            );
            if self.started_at > 0 {
                out += &format!("Started:    {}\n", iso(self.started_at));
            }
        }
        if let Some(u) = self.url() {
            out += &format!("\n{u}\n");
        }
        out += "\n-- \nSent by Featherstat\n";
        out
    }
}

fn slack_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// 2026-01-31 14:05:09 UTC, without a date library.
pub fn iso(ms: Ms) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", rem / 3600, rem % 3600 / 60, rem % 60)
}

// ------------------------------------------------------------------- channels

/// Keep the origin, hide the rest: the path or query of a webhook URL is its secret.
pub fn mask_url(u: &str) -> String {
    let (scheme, rest) = match u.split_once("://") {
        Some(x) => x,
        None => return "…".into(),
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map(|x| x.1).unwrap_or(host);
    let tail = &rest[rest.find(['/', '?', '#']).unwrap_or(rest.len())..];
    if tail.len() <= 1 {
        return format!("{scheme}://{host}{tail}");
    }
    let last: String = tail.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{scheme}://{host}/…{}", if tail.chars().count() > 12 { last } else { String::new() })
}

pub fn mask_secret(s: &str) -> String {
    let n = s.chars().count();
    if n > 12 {
        format!("…{}", s.chars().skip(n - 4).collect::<String>())
    } else {
        "…".into()
    }
}

/// The document as the API returns it: secrets masked.
fn masked(mut d: J) -> J {
    if let Some(u) = d.get("url").and_then(|v| v.as_str()).map(mask_url) {
        d["url"] = json!(u);
    }
    if let Some(h) = d.get_mut("headers").and_then(|h| h.as_object_mut()) {
        for (_, v) in h.iter_mut() {
            *v = json!(mask_secret(v.as_str().unwrap_or("")));
        }
    }
    d
}

fn valid_email(s: &str) -> bool {
    let Some((a, b)) = s.rsplit_once('@') else { return false };
    !a.is_empty() && b.contains('.') && !s.contains(char::is_whitespace) && !b.starts_with('.') && !b.ends_with('.')
}

/// Validate what the client sent. A secret that comes back in its masked form means
/// "unchanged": the stored value is kept.
fn normalise(body: &J, id: &str, old: Option<&J>) -> anyhow::Result<J> {
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let kind = body.get("type").and_then(|v| v.as_str()).or(old.and_then(|o| o["type"].as_str())).unwrap_or("").to_string();
    if name.is_empty() {
        anyhow::bail!("a channel needs a name");
    }
    let now = now_ms();
    let mut out = json!({
        "id": id, "name": name, "type": kind,
        "enabled": body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
        "created_at": old.and_then(|o| o["created_at"].as_i64()).unwrap_or(now),
        "updated_at": now,
    });
    match kind.as_str() {
        "webhook" | "slack" => {
            let mut url = body.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if let Some(prev) = old.and_then(|o| o["url"].as_str()) {
                if url.is_empty() || url == mask_url(prev) {
                    url = prev.to_string();
                }
            }
            if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains('…') {
                anyhow::bail!("a {kind} channel needs an http(s) URL");
            }
            out["url"] = json!(url);
            if kind == "webhook" {
                let mut headers = serde_json::Map::new();
                if let Some(h) = body.get("headers").and_then(|h| h.as_object()) {
                    for (k, v) in h {
                        let k = k.trim();
                        let mut v = v.as_str().unwrap_or("").trim().to_string();
                        if let Some(prev) = old.and_then(|o| o["headers"][k].as_str()) {
                            if v == mask_secret(prev) {
                                v = prev.to_string();
                            }
                        }
                        if k.is_empty() || v.is_empty() {
                            continue;
                        }
                        if reqwest::header::HeaderName::from_bytes(k.as_bytes()).is_err() || reqwest::header::HeaderValue::from_str(&v).is_err() || v.contains('…') {
                            anyhow::bail!("'{k}' is not a usable HTTP header");
                        }
                        headers.insert(k.to_string(), json!(v));
                    }
                }
                out["headers"] = J::Object(headers);
            }
        }
        "email" => {
            let to: Vec<String> = match body.get("to") {
                Some(J::Array(a)) => a.iter().filter_map(|v| v.as_str()).map(|s| s.trim().to_string()).collect(),
                Some(J::String(s)) => s.split([',', ';', ' ', '\n']).map(|s| s.trim().to_string()).collect(),
                _ => Vec::new(),
            };
            let to: Vec<String> = to.into_iter().filter(|s| !s.is_empty()).collect();
            if to.is_empty() {
                anyhow::bail!("an email channel needs at least one address");
            }
            if let Some(bad) = to.iter().find(|a| !valid_email(a)) {
                anyhow::bail!("'{bad}' is not an email address");
            }
            out["to"] = json!(to);
        }
        _ => anyhow::bail!("channel type must be webhook, slack or email"),
    }
    Ok(out)
}

pub fn load_all(app: &App) -> anyhow::Result<Vec<J>> {
    let mut v = db_docs(app, T_CHANNELS)?;
    v.sort_by(|a, b| a["name"].as_str().map(|s| s.to_lowercase()).cmp(&b["name"].as_str().map(|s| s.to_lowercase())));
    Ok(v)
}

/// The last delivery attempt per channel, from the history.
fn last_deliveries(app: &App) -> anyhow::Result<ahash::AHashMap<String, J>> {
    let t = app.db.read("SELECT channel_id, arg_max(doc, ts) FROM meta_alert_history WHERE kind = 'notification' GROUP BY 1")?;
    Ok(t.rows.iter().filter_map(|r| Some((r[0].key(), serde_json::from_str::<J>(&r[1].key()).ok()?))).collect())
}

fn with_status(app: &App, list: Vec<J>) -> anyhow::Result<Vec<J>> {
    let last = last_deliveries(app)?;
    Ok(list
        .into_iter()
        .map(|d| {
            let id = d["id"].as_str().unwrap_or("").to_string();
            let mut d = masked(d);
            d["last_delivery"] = match last.get(&id) {
                Some(h) => json!({"at": h["ts"], "ok": h["ok"], "error": h["error"], "event": h["event"], "rule_name": h["rule_name"]}),
                None => J::Null,
            };
            d
        })
        .collect())
}

pub async fn list(St(app): St) -> Res {
    let list = blocking(move || with_status(&app, load_all(&app)?)).await?;
    Ok(Json(json!({"channels": list, "smtp_configured": smtp_configured()})))
}

pub async fn create(St(app): St, Json(body): Json<J>) -> Res {
    let d = blocking(move || {
        let id = format!("c{:08x}", rand::random::<u32>());
        let d = normalise(&body, &id, None)?;
        db_put(&app, T_CHANNELS, &id, &d)?;
        Ok(with_status(&app, vec![d])?.remove(0))
    })
    .await?;
    Ok(Json(d))
}

pub async fn update(St(app): St, Path(id): Path<String>, Json(body): Json<J>) -> Res {
    let d = blocking(move || {
        let Some(old) = load_all(&app)?.into_iter().find(|c| c["id"] == id.as_str()) else { return Ok(None) };
        let mut merged = old.clone();
        if let (Some(m), Some(b)) = (merged.as_object_mut(), body.as_object()) {
            for (k, v) in b {
                m.insert(k.clone(), v.clone());
            }
        }
        // the type of a channel does not change
        merged["type"] = old["type"].clone();
        let d = normalise(&merged, &id, Some(&old))?;
        db_put(&app, T_CHANNELS, &id, &d)?;
        Ok(Some(with_status(&app, vec![d])?.remove(0)))
    })
    .await?;
    d.map(Json).ok_or(ApiError(StatusCode::NOT_FOUND, "no such channel".into()))
}

pub async fn remove(St(app): St, Path(id): Path<String>) -> Res {
    blocking(move || db_delete(&app, T_CHANNELS, &id)).await?;
    Ok(Json(json!({"ok": true})))
}

/// `POST /api/channels/{id}/test`: one attempt, the outcome in the answer.
pub async fn test(St(app): St, Path(id): Path<String>) -> Res {
    let a = app.clone();
    let cid = id.clone();
    let ch = blocking(move || Ok(load_all(&a)?.into_iter().find(|c| c["id"] == cid.as_str()))).await?;
    let Some(ch) = ch else { return Err(ApiError(StatusCode::NOT_FOUND, "no such channel".into())) };
    let now = now_ms();
    let notice = Notice {
        event: "test",
        reminder: false,
        escalated: false,
        rule_id: String::new(),
        rule_name: "Test notification".into(),
        severity: "info".into(),
        level: "info".into(),
        group: json!({}),
        group_key: String::new(),
        value: None,
        threshold: 0.0,
        condition: "above".into(),
        window_s: 300,
        message: format!("This is a test from Featherstat for the channel \"{}\". If you can read it, alerts sent here will arrive.", ch["name"].as_str().unwrap_or("")),
        started_at: 0,
        at: now,
    };
    let t0 = std::time::Instant::now();
    let res = send_once(&ch, &notice).await;
    let ms = crate::api::ms_since(t0);
    let (ok, error) = match &res {
        Ok(()) => (true, J::Null),
        Err(e) => (false, json!(e)),
    };
    let entry = history_entry(&notice, &ch, ok, res.as_ref().err().cloned(), 1);
    let _ = blocking(move || history_add(&app, vec![entry])).await;
    Ok(Json(json!({"ok": ok, "error": error, "ms": ms})))
}

// ------------------------------------------------------------------- delivery

/// One delivery attempt. The error is a sentence a person can act on.
pub async fn send_once(ch: &J, n: &Notice) -> Result<(), String> {
    let kind = ch["type"].as_str().unwrap_or("");
    match kind {
        "webhook" | "slack" => {
            let url = ch["url"].as_str().unwrap_or("");
            if let Err(e) = reqwest::Url::parse(url).map_err(|_| "not a valid address").and_then(|u| crate::outbound::check(&u)) {
                return Err(e.into());
            }
            let mut req = HTTP.post(url).json(&if kind == "slack" { n.slack() } else { n.payload() });
            if let Some(h) = ch["headers"].as_object() {
                for (k, v) in h {
                    req = req.header(k.as_str(), v.as_str().unwrap_or(""));
                }
            }
            match req.send().await {
                Ok(r) if r.status().is_success() => Ok(()),
                // only the status: the answer itself could be a page of the inner network
                Ok(r) => Err(format!("the server answered {}", r.status())),
                Err(e) if e.is_timeout() => Err("timed out after 10 s".into()),
                Err(e) if e.is_connect() => Err("could not connect".into()),
                // never echo the URL: it is the secret
                Err(e) => Err(e.without_url().to_string()),
            }
        }
        "email" => send_email(ch, n).await,
        other => Err(format!("unknown channel type '{other}'")),
    }
}

async fn send_email(ch: &J, n: &Notice) -> Result<(), String> {
    use lettre::message::header::ContentType;
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
    let s = settings();
    let (Some(url), Some(from)) = (&s.smtp_url, &s.smtp_from) else {
        return Err("email is not set up on this server: set FEATHERSTAT_SMTP_URL and FEATHERSTAT_SMTP_FROM".into());
    };
    let mut b = Message::builder().message_id(None).from(from.parse().map_err(|e| format!("FEATHERSTAT_SMTP_FROM is not a valid sender: {e}"))?).subject(format!("[{}] {}", n.word(), n.subject()));
    for to in ch["to"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
        b = b.to(to.parse().map_err(|e| format!("'{to}' is not a valid address: {e}"))?);
    }
    let msg = b.header(ContentType::TEXT_PLAIN).body(n.email_text()).map_err(|e| e.to_string())?;
    let mailer: AsyncSmtpTransport<Tokio1Executor> = AsyncSmtpTransport::<Tokio1Executor>::from_url(url).map_err(|e| format!("FEATHERSTAT_SMTP_URL is not usable: {e}"))?.timeout(Some(Duration::from_secs(15))).build();
    mailer.send(msg).await.map(|_| ()).map_err(|e| format!("the mail server refused: {e}"))
}

/// One plain-text mail (invitations). Only when SMTP is configured.
pub async fn send_plain_email(to: &str, subject: &str, body: &str) -> Result<(), String> {
    use lettre::message::header::ContentType;
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
    let s = settings();
    let (Some(url), Some(from)) = (&s.smtp_url, &s.smtp_from) else { return Err("email is not set up on this server".into()) };
    let msg = Message::builder()
        .message_id(None)
        .from(from.parse().map_err(|e| format!("FEATHERSTAT_SMTP_FROM is not a valid sender: {e}"))?)
        .to(to.parse().map_err(|e| format!("'{to}' is not a valid address: {e}"))?)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body.to_string())
        .map_err(|e| e.to_string())?;
    let mailer: AsyncSmtpTransport<Tokio1Executor> = AsyncSmtpTransport::<Tokio1Executor>::from_url(url).map_err(|e| format!("FEATHERSTAT_SMTP_URL is not usable: {e}"))?.timeout(Some(Duration::from_secs(15))).build();
    mailer.send(msg).await.map(|_| ()).map_err(|e| format!("the mail server refused: {e}"))
}

/// Waits before the 2nd, 3rd and 4th attempt.
pub const BACKOFF_S: [u64; 3] = [2, 10, 30];

pub fn history_entry(n: &Notice, ch: &J, ok: bool, error: Option<String>, attempts: u32) -> J {
    json!({
        "ts": now_ms(), "kind": "notification", "rule_id": n.rule_id, "rule_name": n.rule_name,
        "group": n.group, "group_key": n.group_key,
        "event": if n.reminder { "reminder" } else { n.event },
        "value": crate::db::opt_num(n.value),
        "channel_id": ch["id"], "channel_name": ch["name"], "channel_type": ch["type"],
        "ok": ok, "error": error, "attempts": attempts,
    })
}

/// Deliver in the background: up to four attempts, then the outcome goes into the history.
pub fn dispatch(app: Arc<App>, ch: J, n: Notice) {
    tokio::spawn(async move {
        let mut attempts = 0;
        let res = loop {
            attempts += 1;
            match send_once(&ch, &n).await {
                Ok(()) => break Ok(()),
                Err(e) => {
                    tracing::warn!("alert notification to '{}' failed (attempt {attempts}): {e}", ch["name"].as_str().unwrap_or(""));
                    match BACKOFF_S.get(attempts as usize - 1) {
                        Some(s) if !app.shutdown.load(Ordering::SeqCst) => tokio::time::sleep(Duration::from_secs(*s)).await,
                        _ => break Err(e),
                    }
                }
            }
        };
        let entry = history_entry(&n, &ch, res.is_ok(), res.err(), attempts);
        let _ = tokio::task::spawn_blocking(move || history_add(&app, vec![entry])).await;
    });
}

// ------------------------------------------------------------------ heartbeat

#[derive(Default, Clone)]
pub struct Heartbeat {
    pub last_ok: Ms,
    pub last_attempt: Ms,
    pub last_error: Option<String>,
    pub healthy: bool,
}

pub static HEARTBEAT: LazyLock<Mutex<Heartbeat>> = LazyLock::new(|| Mutex::new(Heartbeat::default()));

pub fn heartbeat_json() -> J {
    let h = HEARTBEAT.lock().clone();
    match &settings().heartbeat_url {
        Some(u) => json!({"configured": true, "url": mask_url(u), "healthy": h.healthy, "last_ok": if h.last_ok > 0 { json!(h.last_ok) } else { J::Null }, "last_error": h.last_error}),
        None => json!({"configured": false}),
    }
}

/// The dead-man switch: GET the configured URL once a minute for as long as this
/// server is doing its job. When it stops arriving, the service on the other end
/// (which must run somewhere else) raises the alarm.
///
/// "Doing its job" = the writer thread is running and has written within the last
/// 90 seconds (the server records its own metrics every 10 s, so there is always
/// something to write) and the database answers a read.
pub async fn heartbeat(app: Arc<App>) {
    let Some(url) = settings().heartbeat_url.clone() else { return };
    tracing::info!("heartbeat: pinging {} every minute while healthy", mask_url(&url));
    let written = |app: &App| app.versions.iter().map(|v| v.load(Ordering::SeqCst)).sum::<u64>();
    let mut last_seen = written(&app);
    let mut last_write = now_ms();
    let mut iv = tokio::time::interval(Duration::from_secs(5));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_ping: Ms = 0;
    loop {
        iv.tick().await;
        let now = now_ms();
        let w = written(&app);
        if w != last_seen {
            last_seen = w;
            last_write = now;
        }
        if now - last_ping < 60_000 {
            continue;
        }
        last_ping = now;
        let a = app.clone();
        let reads = matches!(tokio::time::timeout(Duration::from_secs(10), tokio::task::spawn_blocking(move || a.db.read("SELECT 1").is_ok())).await, Ok(Ok(true)));
        let rebuilding = app.rebuilding.load(Ordering::SeqCst);
        let problem = if app.stopped.load(Ordering::SeqCst) {
            Some("the writer has stopped")
        } else if !rebuilding && now - last_write > 90_000 {
            Some("nothing has been written for 90 seconds")
        } else if !reads {
            Some("the database did not answer")
        } else {
            None
        };
        if let Some(p) = problem {
            tracing::warn!("heartbeat withheld: {p}");
            let mut h = HEARTBEAT.lock();
            h.healthy = false;
            h.last_attempt = now;
            h.last_error = Some(format!("not sent: {p}"));
            continue;
        }
        let res = match HTTP.get(&url).send().await {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => Err(format!("the heartbeat URL answered {}", r.status())),
            Err(e) if e.is_timeout() => Err("the heartbeat URL timed out".to_string()),
            Err(e) if e.is_connect() => Err("could not connect to the heartbeat URL".to_string()),
            Err(e) => Err(e.without_url().to_string()),
        };
        let mut h = HEARTBEAT.lock();
        h.healthy = true;
        h.last_attempt = now;
        match res {
            Ok(()) => {
                h.last_ok = now;
                h.last_error = None;
            }
            Err(e) => {
                if h.last_error.is_none() {
                    tracing::warn!("heartbeat: {e}");
                }
                h.last_error = Some(e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked() {
        assert_eq!(mask_url("https://hooks.slack.com/services/T000/B000/abcdefghijklmnop"), "https://hooks.slack.com/…mnop");
        assert_eq!(mask_url("https://example.com/hook"), "https://example.com/…");
        assert_eq!(mask_url("https://user:pw@example.com/hook?token=abcdefghijkl"), "https://example.com/…ijkl");
        assert_eq!(mask_url("http://localhost:9000"), "http://localhost:9000");
        assert_eq!(mask_secret("Bearer abcdefghijkl"), "…ijkl");
        assert_eq!(mask_secret("short"), "…");
    }

    #[test]
    fn masked_values_keep_the_stored_secret() {
        let old = normalise(&json!({"name": "Ops", "type": "webhook", "url": "https://example.com/hook/secret-token-123", "headers": {"Authorization": "Bearer abcdefghijkl"}}), "c1", None).unwrap();
        let shown = masked(old.clone());
        assert_ne!(shown["url"], old["url"]);
        let again = normalise(&json!({"name": "Ops 2", "type": "webhook", "url": shown["url"], "headers": shown["headers"]}), "c1", Some(&old)).unwrap();
        assert_eq!(again["url"], old["url"]);
        assert_eq!(again["headers"]["Authorization"], "Bearer abcdefghijkl");
        assert_eq!(again["name"], "Ops 2");
        // a masked URL with nothing stored behind it is refused
        assert!(normalise(&json!({"name": "x", "type": "slack", "url": "https://hooks.slack.com/…abcd"}), "c2", None).is_err());
        assert!(normalise(&json!({"name": "x", "type": "email", "to": "a@example.com, nope"}), "c3", None).is_err());
        assert_eq!(normalise(&json!({"name": "x", "type": "email", "to": "a@example.com; b@example.org"}), "c3", None).unwrap()["to"], json!(["a@example.com", "b@example.org"]));
    }

    #[test]
    fn dates_and_numbers() {
        assert_eq!(iso(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(iso(1_782_302_709_000), "2026-06-24 12:05:09 UTC");
        assert_eq!(fmt_num(5.0), "5");
        assert_eq!(fmt_num(0.07251), "0.0725");
        assert_eq!(fmt_num(512.345), "512.3");
        assert_eq!(fmt_duration(300), "5 min");
        assert_eq!(fmt_duration(90), "90 s");
    }
}
