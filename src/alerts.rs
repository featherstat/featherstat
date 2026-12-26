//! Alert rules: a query, a threshold, and who to tell (docs/API.md §11).
//!
//! A rule is evaluated on its own interval, in process, through the same
//! executor `/api/query` uses. Each rule keeps one small state machine per
//! group of its query (`ok → pending → firing → ok`); states and the history
//! of transitions are stored, so a restart neither forgets a firing alert nor
//! announces it a second time.

use crate::api::{blocking, ApiError, Res, St};
use crate::app::{now_ms, App};
use crate::db::{num, opt_num, quote, V};
use crate::notify::{self, Notice};
use crate::schema::Ms;
use ahash::AHashMap;
use anyhow::{anyhow, bail, Result};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::Json;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as J};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

const T_RULES: &str = "meta_alert_rules";
const T_STATE: &str = "meta_alert_state";
const MAX_GROUPS: usize = 500;
/// A group that stopped reporting is forgotten after this long (unless it is firing).
const FORGET_AFTER: Ms = 24 * 3600 * 1000;
const HISTORY_DAYS: i64 = 90;
const FOREVER: Ms = 4_102_444_800_000; // 2100-01-01: "muted until I say otherwise"

// -------------------------------------------------------------------- storage

static WRITE: Mutex<()> = Mutex::new(());
static READY: crate::app::PerApp<Mutex<bool>> = crate::app::PerApp::new();
static SEQ: crate::app::PerApp<AtomicI64> = crate::app::PerApp::new();

/// The alert tables are created here rather than in `schema::ddl()`: they are not part
/// of the rollup layout, and adding them there would force a rebuild of every database.
pub fn ensure(app: &App) -> Result<()> {
    let mut ready = READY.of(app).lock();
    if *ready {
        return Ok(());
    }
    let conn = app.db.connect()?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta_alert_rules (id VARCHAR, doc VARCHAR);
         CREATE TABLE IF NOT EXISTS meta_alert_channels (id VARCHAR, doc VARCHAR);
         CREATE TABLE IF NOT EXISTS meta_alert_state (id VARCHAR, doc VARCHAR);
         CREATE TABLE IF NOT EXISTS meta_alert_history (seq BIGINT, ts BIGINT, rule_id VARCHAR, kind VARCHAR, channel_id VARCHAR, doc VARCHAR);",
    )?;
    SEQ.of(app).store(now_ms() * 1000, Ordering::SeqCst);
    *ready = true;
    Ok(())
}

/// Number new history entries after what is in the table (another node may have written it).
pub fn reseed(app: &App) -> Result<()> {
    ensure(app)?;
    let last = crate::db::scalar_i64(&app.db.connect()?, "SELECT coalesce(max(seq), 0) FROM meta_alert_history")?;
    SEQ.of(app).fetch_max((now_ms() * 1000).max(last + 1), Ordering::SeqCst);
    Ok(())
}

pub fn db_docs(app: &App, table: &str) -> Result<Vec<J>> {
    ensure(app)?;
    let t = app.db.read(&format!("SELECT doc FROM {table}"))?;
    Ok(t.rows
        .iter()
        .filter_map(|r| match &r[0] {
            V::S(s) => serde_json::from_str::<J>(s).ok(),
            _ => None,
        })
        .collect())
}

pub fn db_put(app: &App, table: &str, id: &str, doc: &J) -> Result<()> {
    ensure(app)?;
    let _g = WRITE.lock();
    let conn = app.db.connect()?;
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let res = (|| -> Result<()> {
        conn.execute(&format!("DELETE FROM {table} WHERE id = ?"), [id])?;
        conn.execute(&format!("INSERT INTO {table} VALUES (?, ?)"), [id, &doc.to_string()])?;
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

pub fn db_delete(app: &App, table: &str, id: &str) -> Result<()> {
    ensure(app)?;
    let _g = WRITE.lock();
    app.db.write(&format!("DELETE FROM {table} WHERE id = ?"), &[&id])?;
    Ok(())
}

/// Append history entries (transitions and notifications).
pub fn history_add(app: &App, entries: Vec<J>) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    ensure(app)?;
    let _g = WRITE.lock();
    let conn = app.db.connect()?;
    for e in entries {
        let seq = SEQ.of(app).fetch_add(1, Ordering::SeqCst);
        conn.execute(
            "INSERT INTO meta_alert_history VALUES (?, ?, ?, ?, ?, ?)",
            duckdb::params![seq, e["ts"].as_i64().unwrap_or_else(now_ms), e["rule_id"].as_str().unwrap_or(""), e["kind"].as_str().unwrap_or(""), e["channel_id"].as_str().unwrap_or(""), e.to_string()],
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------- rules

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Condition {
    /// above | above_or_equal | below | below_or_equal | equals | not_equals
    pub op: String,
    pub threshold: f64,
    /// An earlier line: crossing it (but not `threshold`) fires at the "warning" level.
    #[serde(default)]
    pub warning: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub name: String,
    /// series, formulas, filter, group_by (and limit) of a `/api/query` query
    pub query: J,
    pub condition: Condition,
    /// The value is computed over the last `window_s` seconds …
    pub window_s: i64,
    /// … every `interval_s` seconds …
    pub interval_s: i64,
    /// … and must breach for `for_s` seconds in a row before the alert fires.
    pub for_s: i64,
    /// ok | alert | keep
    pub no_data: String,
    /// critical | warning | info
    pub severity: String,
    pub channels: Vec<String>,
    pub enabled: bool,
    pub muted_until: Option<Ms>,
    /// Repeat the notification this often while firing (0 = once).
    pub renotify_min: i64,
    /// Optional text for the notification; `{{value}}`, `{{group}}`, `{{name}}`, `{{threshold}}`, `{{window}}`.
    pub message: String,
    /// Set on rules that belong to an uptime monitor (they are edited there).
    #[serde(default)]
    pub monitor_id: Option<String>,
    /// The project (its UUID) the rule watches: its query is limited to that project's
    /// rows. None = all projects.
    #[serde(default)]
    pub project: Option<String>,
    /// … and optionally one source of it (its UUID).
    #[serde(default)]
    pub source: Option<String>,
    pub created_at: Ms,
    pub updated_at: Ms,
}

pub fn compare(op: &str, v: f64, t: f64) -> bool {
    match op {
        "above" => v > t,
        "above_or_equal" => v >= t,
        "below" => v < t,
        "below_or_equal" => v <= t,
        "equals" => v == t,
        "not_equals" => v != t,
        _ => false,
    }
}

impl Rule {
    /// 0 = fine, 1 = past the warning line, 2 = past the threshold.
    pub fn level_of(&self, v: f64) -> u8 {
        let c = &self.condition;
        if compare(&c.op, v, c.threshold) {
            2
        } else if c.warning.is_some_and(|w| compare(&c.op, v, w)) {
            1
        } else {
            0
        }
    }
    fn groups(&self) -> Vec<String> {
        self.query["group_by"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
    }
    fn muted(&self, now: Ms) -> bool {
        self.muted_until.is_some_and(|m| m > now)
    }
    fn params(&self, now: Ms) -> Params {
        Params { for_ms: self.for_s * 1000, renotify_ms: self.renotify_min * 60_000, no_data: NoData::parse(&self.no_data), muted: self.muted(now) }
    }
    fn level_name(&self, level: u8) -> String {
        if level == 1 { "warning".into() } else { self.severity.clone() }
    }
    fn threshold_for(&self, level: u8) -> f64 {
        if level == 1 { self.condition.warning.unwrap_or(self.condition.threshold) } else { self.condition.threshold }
    }
}

fn int(d: &J, k: &str, def: i64, lo: i64, hi: i64) -> i64 {
    d.get(k).and_then(|v| v.as_f64()).map(|x| x as i64).unwrap_or(def).clamp(lo, hi)
}

/// Validate and tidy what the client sent. Out-of-range numbers are clamped; a rule
/// that cannot work (no name, no series, an unknown comparison) is refused.
pub fn normalise(d: &J, id: &str, old: Option<&Rule>, need_name: bool) -> Result<Rule> {
    let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if name.is_empty() && need_name {
        bail!("an alert needs a name");
    }
    let q = d.get("query").filter(|q| q.is_object()).ok_or_else(|| anyhow!("an alert needs a query"))?;
    let series = q.get("series").and_then(|s| s.as_array()).filter(|s| !s.is_empty() && s.len() <= 8).ok_or_else(|| anyhow!("the query needs 1 to 8 series"))?;
    let mut query = json!({"series": series});
    if let Some(f) = q.get("formulas").and_then(|f| f.as_array()).filter(|f| !f.is_empty()) {
        // one number is compared, so one formula is kept
        query["formulas"] = json!([f[0]]);
    }
    if let Some(f) = q.get("filter").and_then(|f| f.as_str()).map(str::trim).filter(|f| !f.is_empty()) {
        query["filter"] = json!(f);
    }
    if let Some(g) = q.get("group_by").and_then(|g| g.as_array()).filter(|g| !g.is_empty()) {
        if g.len() > 3 {
            bail!("at most 3 group_by fields");
        }
        query["group_by"] = json!(g);
    }
    let c = d.get("condition").ok_or_else(|| anyhow!("an alert needs a condition"))?;
    let op = c.get("op").and_then(|v| v.as_str()).unwrap_or("above").to_string();
    if !["above", "above_or_equal", "below", "below_or_equal", "equals", "not_equals"].contains(&op.as_str()) {
        bail!("condition.op must be above, above_or_equal, below, below_or_equal, equals or not_equals");
    }
    let threshold = c.get("threshold").and_then(|v| v.as_f64()).filter(|t| t.is_finite()).ok_or_else(|| anyhow!("the condition needs a threshold (a number)"))?;
    let warning = c.get("warning").and_then(|v| v.as_f64()).filter(|w| w.is_finite() && *w != threshold);
    if let Some(w) = warning {
        let sensible = match op.as_str() {
            "above" | "above_or_equal" => w < threshold,
            "below" | "below_or_equal" => w > threshold,
            _ => false,
        };
        if !sensible {
            bail!("the warning threshold must come before the alert threshold ({})", if op.starts_with("above") { "be lower" } else if op.starts_with("below") { "be higher" } else { "it only works with above / below" });
        }
    }
    let pick = |k: &str, allowed: &[&str], def: &str| -> String { d.get(k).and_then(|v| v.as_str()).filter(|s| allowed.contains(s)).unwrap_or(def).to_string() };
    let now = now_ms();
    let window_s = int(d, "window_s", 300, 10, 7 * 86_400);
    Ok(Rule {
        id: id.to_string(),
        name,
        query,
        condition: Condition { op, threshold, warning },
        window_s,
        interval_s: int(d, "interval_s", 60, 5, 86_400),
        for_s: int(d, "for_s", 0, 0, 7 * 86_400),
        no_data: pick("no_data", &["ok", "alert", "keep"], "ok"),
        severity: pick("severity", &["critical", "warning", "info"], "critical"),
        channels: d.get("channels").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default(),
        enabled: d.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
        muted_until: d.get("muted_until").and_then(|v| v.as_i64()).filter(|m| *m > now),
        renotify_min: int(d, "renotify_min", 0, 0, 7 * 1440),
        message: d.get("message").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(2000).collect(),
        monitor_id: d.get("monitor_id").and_then(|v| v.as_str()).map(String::from).or(old.and_then(|o| o.monitor_id.clone())),
        project: d.get("project").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from),
        source: d.get("source").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from),
        created_at: old.map(|o| o.created_at).unwrap_or(now),
        updated_at: now,
    })
}

// -------------------------------------------------------------- state machine

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Ok,
    Pending,
    Firing,
    NoData,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Ok => "ok",
            Phase::Pending => "pending",
            Phase::Firing => "firing",
            Phase::NoData => "no_data",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GroupState {
    pub phase: Phase,
    /// While pending or firing: 1 = warning line crossed, 2 = threshold crossed.
    pub level: u8,
    /// When `phase` last changed.
    pub since: Ms,
    /// When the current breach began (kept while firing).
    pub started: Ms,
    pub value: Option<f64>,
    /// Last time the query returned a value for this group.
    pub seen: Ms,
    /// The highest level a "firing" notification went out for (0 = none was sent).
    pub notified_level: u8,
    pub last_notified: Ms,
    pub group: J,
}

impl GroupState {
    pub fn new(group: J, now: Ms) -> GroupState {
        GroupState { phase: Phase::Ok, level: 0, since: now, started: 0, value: None, seen: 0, notified_level: 0, last_notified: 0, group }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoData {
    /// no data = nothing wrong (a firing alert resolves)
    Ok,
    /// no data = breach (goes through `for` like any other)
    Alert,
    /// no data = no news: the state stays as it is
    Keep,
}

impl NoData {
    fn parse(s: &str) -> NoData {
        match s {
            "alert" => NoData::Alert,
            "keep" => NoData::Keep,
            _ => NoData::Ok,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub for_ms: Ms,
    pub renotify_ms: Ms,
    pub no_data: NoData,
    pub muted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tell {
    Firing,
    /// was firing at the warning level, now past the threshold
    Escalated,
    Reminder,
    Resolved,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fx {
    Moved(Phase, Phase),
    Notify(Tell),
}

/// One evaluation of one group. `obs` is the breach level of the value just read
/// (`None` = the query returned nothing for this group).
pub fn step(st: &mut GroupState, obs: Option<u8>, p: &Params, now: Ms) -> Vec<Fx> {
    let mut fx = Vec::new();
    let breach = match (obs, p.no_data) {
        (Some(l), _) => l,
        (None, NoData::Alert) => 2,
        (None, NoData::Ok) => 0,
        // no news: nothing moves, but a firing alert keeps reminding
        (None, NoData::Keep) => {
            if st.phase == Phase::Firing && !p.muted && p.renotify_ms > 0 && st.notified_level > 0 && now - st.last_notified >= p.renotify_ms {
                st.last_notified = now;
                fx.push(Fx::Notify(Tell::Reminder));
            }
            return fx;
        }
    };
    let go = |st: &mut GroupState, to: Phase, fx: &mut Vec<Fx>| {
        fx.push(Fx::Moved(st.phase, to));
        st.phase = to;
        st.since = now;
    };
    if breach > 0 {
        match st.phase {
            Phase::Ok | Phase::NoData => {
                st.started = now;
                st.level = breach;
                st.notified_level = 0;
                go(st, if p.for_ms <= 0 { Phase::Firing } else { Phase::Pending }, &mut fx);
            }
            Phase::Pending => {
                st.level = breach;
                if now - st.started >= p.for_ms {
                    go(st, Phase::Firing, &mut fx);
                }
            }
            Phase::Firing => st.level = breach,
        }
        if st.phase == Phase::Firing && !p.muted {
            if st.notified_level < st.level {
                fx.push(Fx::Notify(if st.notified_level == 0 { Tell::Firing } else { Tell::Escalated }));
                st.notified_level = st.level;
                st.last_notified = now;
            } else if p.renotify_ms > 0 && now - st.last_notified >= p.renotify_ms {
                fx.push(Fx::Notify(Tell::Reminder));
                st.last_notified = now;
            }
        }
    } else {
        let rest = if obs.is_none() { Phase::NoData } else { Phase::Ok };
        match st.phase {
            Phase::Firing => {
                go(st, rest, &mut fx);
                // only announce the end of something that was announced
                if st.notified_level > 0 && !p.muted {
                    fx.push(Fx::Notify(Tell::Resolved));
                }
            }
            Phase::Pending => go(st, rest, &mut fx),
            // ok <-> no data is not an event worth recording
            _ => {
                if st.phase != rest {
                    st.phase = rest;
                    st.since = now;
                }
            }
        }
        st.level = 0;
        st.notified_level = 0;
    }
    fx
}

/// One group's reading: (key, group as an object, value).
pub type Reading = (String, J, Option<f64>);

#[derive(Clone, Debug)]
pub struct Event {
    pub key: String,
    pub fx: Fx,
    /// the group's state right after the step
    pub st: GroupState,
    /// when the breach that just ended began (for "resolved")
    pub started: Ms,
}

/// Feed one evaluation of a rule into its groups' state machines.
pub fn apply(rule: &Rule, groups: &mut BTreeMap<String, GroupState>, readings: &[Reading], now: Ms) -> Vec<Event> {
    let p = rule.params(now);
    let mut events = Vec::new();
    let mut seen: ahash::AHashSet<&str> = ahash::AHashSet::new();
    for (key, group, value) in readings {
        seen.insert(key.as_str());
        if !groups.contains_key(key) && groups.len() >= MAX_GROUPS {
            continue;
        }
        let st = groups.entry(key.clone()).or_insert_with(|| GroupState::new(group.clone(), now));
        let started = st.started;
        st.value = *value;
        if value.is_some() {
            st.seen = now;
        }
        for fx in step(st, value.map(|v| rule.level_of(v)), &p, now) {
            events.push(Event { key: key.clone(), fx, st: st.clone(), started });
        }
    }
    // groups that were there before and are missing from this answer have no data
    for (key, st) in groups.iter_mut() {
        if seen.contains(key.as_str()) {
            continue;
        }
        let started = st.started;
        st.value = None;
        for fx in step(st, None, &p, now) {
            events.push(Event { key: key.clone(), fx, st: st.clone(), started });
        }
    }
    groups.retain(|k, st| k.is_empty() || matches!(st.phase, Phase::Pending | Phase::Firing) || now - st.seen.max(st.since) < FORGET_AFTER);
    events
}

// ----------------------------------------------------------------- evaluation

/// Ask the rule's question over [from, to) in process. Alert evaluations are not
/// recorded in the latency statistics: they are the server's own questions.
/// The project / source a rule is limited to. A rule whose project is gone is an error
/// (shown on the rule), not a rule about everything.
pub fn rule_scope(app: &App, rule: &Rule) -> Result<crate::projects::Scope> {
    crate::projects::Scope::resolve(app, rule.project.as_deref(), rule.source.as_deref()).map_err(|e| anyhow!("{}", e.1))
}

/// Store the project / source of a rule as UUIDs, whatever the client named them by.
fn pin_scope(app: &App, rule: &mut Rule) -> Result<()> {
    if let Some(p) = rule.project.clone() {
        let pr = app.projects.project(&p).ok_or_else(|| anyhow!("no such project: {p}"))?;
        if let Some(s) = rule.source.clone() {
            rule.source = Some(app.projects.source_in(&pr.id, &s).ok_or_else(|| anyhow!("the project '{}' has no source '{s}'", pr.slug))?.id);
        }
        rule.project = Some(pr.id);
    } else if let Some(s) = rule.source.clone() {
        let src = app.projects.source(&s).ok_or_else(|| anyhow!("a source is named by its UUID, or by its slug together with the project"))?;
        rule.project = Some(src.project_id.clone());
        rule.source = Some(src.id);
    }
    Ok(())
}

pub fn evaluate(app: &App, rule: &Rule, from: Ms, to: Ms) -> Result<Vec<Reading>> {
    let groups = rule.groups();
    let mut q = rule.query.clone();
    q["id"] = json!("alert");
    q["shape"] = json!(if groups.is_empty() { "scalar" } else { "table" });
    if !groups.is_empty() {
        q["limit"] = json!(MAX_GROUPS);
    }
    let mut req: crate::query::BatchReq = serde_json::from_value(json!({"from": from, "to": to, "queries": [q]}))?;
    req.scope = rule_scope(app, rule)?;
    let out = crate::query::answer_quiet(app, &req.queries[0], &req)?;
    if groups.is_empty() {
        let v = out["values"].as_array().and_then(|a| a.first()).and_then(|v| v["value"].as_f64());
        return Ok(vec![(String::new(), json!({}), v)]);
    }
    let ng = groups.len();
    Ok(out["rows"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.as_array())
                .map(|r| {
                    let vals: Vec<String> = r.iter().take(ng).map(|v| v.as_str().unwrap_or("").to_string()).collect();
                    let group = J::Object(groups.iter().zip(&vals).map(|(g, v)| (g.clone(), json!(v))).collect());
                    (vals.join(", "), group, r.get(ng).and_then(|v| v.as_f64()))
                })
                .collect()
        })
        .unwrap_or_default())
}

struct Runtime {
    groups: BTreeMap<String, GroupState>,
    last_eval: Ms,
    due: Ms,
    last_error: Option<String>,
    eval_ms: f64,
    running: bool,
}

impl Runtime {
    fn new(groups: BTreeMap<String, GroupState>) -> Runtime {
        Runtime { groups, last_eval: 0, due: 0, last_error: None, eval_ms: 0.0, running: false }
    }
}

#[derive(Default)]
struct Engine {
    loaded: bool,
    rules: Vec<Arc<Rule>>,
    rt: AHashMap<String, Runtime>,
}

static ENGINE: crate::app::PerApp<Mutex<Engine>> = crate::app::PerApp::new();

/// Read the rules and their stored states once; afterwards memory is the truth and
/// every change is written through.
fn load(app: &App) -> Result<()> {
    if ENGINE.of(&app).lock().loaded {
        return Ok(());
    }
    let rules: Vec<Arc<Rule>> = db_docs(app, T_RULES)?.into_iter().filter_map(|d| serde_json::from_value::<Rule>(d).ok()).map(Arc::new).collect();
    let mut states: AHashMap<String, BTreeMap<String, GroupState>> = AHashMap::new();
    let t = app.db.read(&format!("SELECT id, doc FROM {T_STATE}"))?;
    for r in &t.rows {
        if let Ok(g) = serde_json::from_str::<BTreeMap<String, GroupState>>(&r[1].key()) {
            states.insert(r[0].key(), g);
        }
    }
    let mut e = ENGINE.of(&app).lock();
    if !e.loaded {
        e.rt = rules.iter().map(|r| (r.id.clone(), Runtime::new(states.remove(&r.id).unwrap_or_default()))).collect();
        e.rules = rules;
        e.loaded = true;
    }
    Ok(())
}

fn save_rule(app: &App, rule: Rule, reset_state: bool) -> Result<Arc<Rule>> {
    load(app)?;
    db_put(app, T_RULES, &rule.id, &serde_json::to_value(&rule)?)?;
    if reset_state {
        db_delete(app, T_STATE, &rule.id)?;
    }
    let rule = Arc::new(rule);
    let mut e = ENGINE.of(&app).lock();
    match e.rules.iter_mut().find(|r| r.id == rule.id) {
        Some(slot) => *slot = rule.clone(),
        None => e.rules.push(rule.clone()),
    }
    let rt = e.rt.entry(rule.id.clone()).or_insert_with(|| Runtime::new(BTreeMap::new()));
    if reset_state {
        rt.groups.clear();
        rt.last_error = None;
        rt.last_eval = 0;
    }
    // look at it soon, whatever its interval
    rt.due = 0;
    Ok(rule)
}

fn delete_rule(app: &App, id: &str) -> Result<()> {
    load(app)?;
    db_delete(app, T_RULES, id)?;
    db_delete(app, T_STATE, id)?;
    let mut e = ENGINE.of(&app).lock();
    e.rules.retain(|r| r.id != id);
    e.rt.remove(id);
    Ok(())
}

fn render(template: &str, rule: &Rule, st: &GroupState, level: u8) -> String {
    let group_text = st.group.as_object().map(|o| o.iter().map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or(""))).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let mut out = template
        .replace("{{name}}", &rule.name)
        .replace("{{value}}", &st.value.map(notify::fmt_num).unwrap_or_else(|| "no data".into()))
        .replace("{{threshold}}", &notify::fmt_num(rule.threshold_for(level)))
        .replace("{{condition}}", notify::condition_words(&rule.condition.op))
        .replace("{{window}}", &notify::fmt_duration(rule.window_s))
        .replace("{{severity}}", &rule.level_name(level))
        .replace("{{group}}", &group_text);
    if let Some(o) = st.group.as_object() {
        for (k, v) in o {
            out = out.replace(&format!("{{{{group.{k}}}}}"), v.as_str().unwrap_or(""));
        }
    }
    out
}

fn notice(rule: &Rule, ev: &Event, tell: Tell, now: Ms) -> Notice {
    let st = &ev.st;
    let level = if tell == Tell::Resolved { 2 } else { st.level.max(1) };
    let started = if tell == Tell::Resolved { ev.started } else { st.started };
    let message = match tell {
        Tell::Resolved => {
            let after = if started > 0 { format!(" after {}", notify::fmt_duration(((now - started) / 1000).max(1))) } else { String::new() };
            match (st.value, &rule.monitor_id) {
                (Some(v), None) => format!("Back to normal{after}: the value is now {}.", notify::fmt_num(v)),
                _ => format!("Back to normal{after}."),
            }
        }
        _ if !rule.message.is_empty() => render(&rule.message, rule, st, level),
        _ if st.value.is_none() => format!("No data in the last {}.", notify::fmt_duration(rule.window_s)),
        _ => render("The value is {{value}}, which is {{condition}} {{threshold}} (over the last {{window}}).", rule, st, level),
    };
    Notice {
        event: if tell == Tell::Resolved { "resolved" } else { "firing" },
        reminder: tell == Tell::Reminder,
        escalated: tell == Tell::Escalated,
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        severity: rule.severity.clone(),
        level: rule.level_name(level),
        group: st.group.clone(),
        group_key: ev.key.clone(),
        value: st.value,
        threshold: rule.threshold_for(level),
        condition: rule.condition.op.clone(),
        window_s: rule.window_s,
        message,
        started_at: started,
        at: now,
    }
}

async fn eval_task(app: Arc<App>, rule: Arc<Rule>) {
    let now = now_ms();
    let t0 = Instant::now();
    let (a, r) = (app.clone(), rule.clone());
    let res = match tokio::task::spawn_blocking(move || evaluate(&a, &r, now - r.window_s * 1000, now)).await {
        Ok(r) => r,
        Err(e) => Err(anyhow!("evaluation crashed: {e}")),
    };
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let (events, snapshot) = {
        let mut e = ENGINE.of(&app).lock();
        // the rule was edited or deleted while this ran: its answer no longer applies
        let current = e.rules.iter().any(|x| Arc::ptr_eq(x, &rule));
        let Some(rt) = e.rt.get_mut(&rule.id) else { return };
        rt.running = false;
        if !current {
            return;
        }
        rt.last_eval = now;
        rt.eval_ms = ms;
        match res {
            Ok(readings) => {
                rt.last_error = None;
                let events = apply(&rule, &mut rt.groups, &readings, now);
                let snap = (!events.is_empty()).then(|| rt.groups.clone());
                (events, snap)
            }
            Err(e) => {
                let msg = format!("{e:#}");
                if rt.last_error.as_deref() != Some(msg.as_str()) {
                    tracing::warn!("alert '{}' could not be evaluated: {msg}", rule.name);
                }
                rt.last_error = Some(msg);
                (Vec::new(), None)
            }
        }
    };
    let Some(snapshot) = snapshot else { return };
    let mut entries = Vec::new();
    let mut notices = Vec::new();
    for ev in &events {
        match ev.fx {
            Fx::Moved(from, to) => {
                let level = if to == Phase::Firing || to == Phase::Pending { ev.st.level } else { 0 };
                tracing::info!("alert '{}'{}: {} -> {}", rule.name, if ev.key.is_empty() { String::new() } else { format!(" [{}]", ev.key) }, from.name(), to.name());
                entries.push(json!({
                    "ts": now, "kind": "transition", "rule_id": rule.id, "rule_name": rule.name,
                    "group": ev.st.group, "group_key": ev.key, "from": from.name(), "to": to.name(),
                    "level": if level > 0 { json!(rule.level_name(level)) } else { J::Null },
                    "value": opt_num(ev.st.value), "threshold": num(rule.threshold_for(if level == 1 { 1 } else { 2 })),
                }));
            }
            Fx::Notify(tell) => notices.push(notice(&rule, ev, tell, now)),
        }
    }
    let (a, id) = (app.clone(), rule.id.clone());
    let channels = tokio::task::spawn_blocking(move || -> Result<Vec<J>> {
        // the state first: once it is stored, a restart cannot repeat these notifications
        db_put(&a, T_STATE, &id, &serde_json::to_value(&snapshot)?)?;
        history_add(&a, entries)?;
        notify::load_all(&a)
    })
    .await;
    let channels = match channels {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            tracing::error!("alert state could not be stored: {e:#}");
            return;
        }
        Err(_) => return,
    };
    for n in notices {
        for cid in &rule.channels {
            match channels.iter().find(|c| c["id"] == cid.as_str()) {
                Some(ch) if ch["enabled"].as_bool().unwrap_or(true) => notify::dispatch(app.clone(), ch.clone(), n.clone()),
                _ => {}
            }
        }
    }
}

/// The evaluation loop: wakes every second and evaluates the rules that are due,
/// two at a time at most, so alerting never crowds out the dashboards.
pub async fn run(app: Arc<App>) {
    let a = app.clone();
    match tokio::task::spawn_blocking(move || load(&a).and_then(|_| prune(&a))).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::error!("alerting disabled: {e:#}");
            return;
        }
        Err(_) => return,
    }
    // let ingest settle after a start before judging anything
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(2));
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(1));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_prune = now_ms();
    loop {
        iv.tick().await;
        if app.shutdown.load(Ordering::SeqCst) {
            return;
        }
        // while rollups are being rebuilt answers can be incomplete: do not judge on them
        if app.rebuilding.load(Ordering::SeqCst) {
            continue;
        }
        let now = now_ms();
        let due: Vec<Arc<Rule>> = {
            let mut e = ENGINE.of(&app).lock();
            let rules = e.rules.clone();
            rules
                .into_iter()
                .filter(|r| r.enabled)
                .filter(|r| {
                    let rt = e.rt.entry(r.id.clone()).or_insert_with(|| Runtime::new(BTreeMap::new()));
                    if rt.running || now < rt.due {
                        return false;
                    }
                    rt.running = true;
                    rt.due = now + r.interval_s * 1000;
                    true
                })
                .collect()
        };
        for rule in due {
            let (app, gate) = (app.clone(), gate.clone());
            tokio::spawn(async move {
                let _permit = gate.acquire_owned().await;
                eval_task(app, rule).await;
            });
        }
        if now - last_prune > 3_600_000 {
            last_prune = now;
            let a = app.clone();
            tokio::task::spawn_blocking(move || prune(&a).ok());
        }
    }
}

fn prune(app: &App) -> Result<()> {
    ensure(app)?;
    let _g = WRITE.lock();
    let cutoff = now_ms() - HISTORY_DAYS * 86_400_000;
    app.db.write("DELETE FROM meta_alert_history WHERE ts < ?", &[&cutoff])?;
    Ok(())
}

// ------------------------------------------------------------------------ api

fn status_json(rule: &Rule, rt: Option<&Runtime>, now: Ms) -> J {
    let muted = rule.muted(now);
    let Some(rt) = rt else { return json!({"state": if rule.enabled { "unknown" } else { "paused" }, "muted": muted, "groups": 0, "firing": 0, "pending": 0}) };
    let rank = |s: &GroupState| match s.phase {
        Phase::Firing => 10 + s.level as i32,
        Phase::Pending => 5,
        Phase::NoData => 2,
        Phase::Ok => 1,
    };
    // the worst group speaks for the rule; among equals, the one that changed last
    let worst = rt.groups.iter().max_by(|a, b| rank(a.1).cmp(&rank(b.1)).then(a.1.since.cmp(&b.1.since)));
    let count = |p: Phase| rt.groups.values().filter(|s| s.phase == p).count();
    let state = if !rule.enabled {
        "paused"
    } else if rt.last_eval == 0 && rt.groups.is_empty() {
        "unknown"
    } else {
        worst.map(|w| w.1.phase.name()).unwrap_or("no_data")
    };
    json!({
        "state": state,
        "level": worst.filter(|w| w.1.level > 0).map(|w| json!(rule.level_name(w.1.level))).unwrap_or(J::Null),
        "value": worst.map(|w| opt_num(w.1.value)).unwrap_or(J::Null),
        "group": worst.map(|w| w.1.group.clone()).unwrap_or(json!({})),
        "since": worst.map(|w| json!(w.1.since)).unwrap_or(J::Null),
        "muted": muted,
        "groups": rt.groups.len(),
        "firing": count(Phase::Firing),
        "pending": count(Phase::Pending),
        "last_eval": if rt.last_eval > 0 { json!(rt.last_eval) } else { J::Null },
        "eval_ms": num((rt.eval_ms * 100.0).round() / 100.0),
        "error": rt.last_error,
    })
}

fn rule_json(rule: &Rule, rt: Option<&Runtime>, now: Ms, with_groups: bool) -> J {
    let mut d = serde_json::to_value(rule).unwrap_or(J::Null);
    d["status"] = status_json(rule, rt, now);
    if with_groups {
        d["groups"] = json!(rt.map(|rt| group_states(rule, rt)).unwrap_or_default());
    }
    d
}

fn group_states(rule: &Rule, rt: &Runtime) -> Vec<J> {
    let mut v: Vec<(&String, &GroupState)> = rt.groups.iter().collect();
    v.sort_by(|a, b| (b.1.phase == Phase::Firing).cmp(&(a.1.phase == Phase::Firing)).then((b.1.phase == Phase::Pending).cmp(&(a.1.phase == Phase::Pending))).then(a.0.cmp(b.0)));
    v.into_iter()
        .map(|(k, s)| {
            json!({
                "rule_id": rule.id, "rule_name": rule.name, "severity": rule.severity,
                "group_key": k, "group": s.group, "state": s.phase.name(),
                "level": if s.level > 0 { json!(rule.level_name(s.level)) } else { J::Null },
                "value": opt_num(s.value), "since": s.since,
                "started_at": if s.started > 0 && matches!(s.phase, Phase::Pending | Phase::Firing) { json!(s.started) } else { J::Null },
                "notified": s.notified_level > 0,
            })
        })
        .collect()
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "no such alert".into())
}

pub async fn list(St(app): St) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let now = now_ms();
        let e = ENGINE.of(&app).lock();
        let mut v: Vec<J> = e.rules.iter().map(|r| rule_json(r, e.rt.get(&r.id), now, false)).collect();
        v.sort_by(|a, b| a["name"].as_str().map(|s| s.to_lowercase()).cmp(&b["name"].as_str().map(|s| s.to_lowercase())));
        Ok(v)
    })
    .await?;
    Ok(Json(json!({"alerts": out})))
}

pub async fn get(St(app): St, Path(id): Path<String>) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let e = ENGINE.of(&app).lock();
        Ok(e.rules.iter().find(|r| r.id == id).map(|r| rule_json(r, e.rt.get(&r.id), now_ms(), true)))
    })
    .await?;
    out.map(Json).ok_or_else(not_found)
}

/// Run the question once so a rule that cannot be answered is refused when it is saved,
/// not discovered later in a log.
fn check(app: &App, rule: &Rule) -> Result<()> {
    let now = now_ms();
    evaluate(app, rule, now - rule.window_s * 1000, now).map(|_| ())
}

pub async fn create(St(app): St, Json(body): Json<J>) -> Res {
    let out = blocking(move || {
        let id = format!("a{:08x}", rand::random::<u32>());
        let mut rule = normalise(&body, &id, None, true)?;
        rule.monitor_id = None;
        pin_scope(&app, &mut rule)?;
        check(&app, &rule)?;
        let rule = save_rule(&app, rule, true)?;
        Ok(rule_json(&rule, None, now_ms(), true))
    })
    .await?;
    Ok(Json(out))
}

pub async fn update(St(app): St, Path(id): Path<String>, Json(body): Json<J>) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let Some(old) = ENGINE.of(&app).lock().rules.iter().find(|r| r.id == id).cloned() else { return Ok(None) };
        let mut merged = serde_json::to_value(&*old)?;
        if let (Some(m), Some(b)) = (merged.as_object_mut(), body.as_object()) {
            for (k, v) in b {
                m.insert(k.clone(), v.clone());
            }
        }
        let mut rule = normalise(&merged, &id, Some(&old), true)?;
        pin_scope(&app, &mut rule)?;
        check(&app, &rule)?;
        // another question means other groups and other numbers: start from a clean slate
        let reset = rule.query != old.query || rule.project != old.project || rule.source != old.source || (!rule.enabled && old.enabled);
        let rule = save_rule(&app, rule, reset)?;
        let e = ENGINE.of(&app).lock();
        Ok(Some(rule_json(&rule, e.rt.get(&rule.id), now_ms(), true)))
    })
    .await?;
    out.map(Json).ok_or_else(not_found)
}

pub async fn remove(St(app): St, Path(id): Path<String>) -> Res {
    blocking(move || delete_rule(&app, &id)).await?;
    Ok(Json(json!({"ok": true})))
}

async fn set_mute(app: Arc<App>, id: String, until: Option<Ms>) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let Some(old) = ENGINE.of(&app).lock().rules.iter().find(|r| r.id == id).cloned() else { return Ok(None) };
        let mut rule = (*old).clone();
        rule.muted_until = until;
        rule.updated_at = now_ms();
        let rule = save_rule(&app, rule, false)?;
        let e = ENGINE.of(&app).lock();
        Ok(Some(rule_json(&rule, e.rt.get(&rule.id), now_ms(), true)))
    })
    .await?;
    out.map(Json).ok_or_else(not_found)
}

/// `POST /api/alerts/{id}/mute` with `{"minutes": 60}`, `{"until": ms}` or nothing (until unmuted).
pub async fn mute(St(app): St, Path(id): Path<String>, body: Option<Json<J>>) -> Res {
    let b = body.map(|b| b.0).unwrap_or(J::Null);
    let now = now_ms();
    let until = match (b.get("minutes").and_then(|v| v.as_f64()), b.get("until").and_then(|v| v.as_i64())) {
        (Some(m), _) if m > 0.0 => now + (m * 60_000.0) as Ms,
        (_, Some(u)) if u > now => u,
        _ => FOREVER,
    };
    set_mute(app, id, Some(until)).await
}

pub async fn unmute(St(app): St, Path(id): Path<String>) -> Res {
    set_mute(app, id, None).await
}

/// `GET /api/alerts/state`: every rule/group and where it stands.
pub async fn state(St(app): St) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let now = now_ms();
        let e = ENGINE.of(&app).lock();
        let mut v = Vec::new();
        for r in e.rules.iter().filter(|r| r.enabled) {
            if let Some(rt) = e.rt.get(&r.id) {
                for mut g in group_states(r, rt) {
                    g["muted"] = json!(r.muted(now));
                    g["monitor_id"] = json!(r.monitor_id);
                    v.push(g);
                }
            }
        }
        Ok(v)
    })
    .await?;
    Ok(Json(json!({"states": out})))
}

/// `GET /api/alerts/summary`: the few numbers the navigation badge needs. Answered from memory.
pub async fn summary(St(app): St) -> Res {
    let out = blocking(move || {
        load(&app)?;
        let now = now_ms();
        let e = ENGINE.of(&app).lock();
        let (mut firing, mut pending, mut rules_firing, mut muted) = (0, 0, 0, 0);
        for r in e.rules.iter().filter(|r| r.enabled) {
            if r.muted(now) {
                muted += 1;
                continue;
            }
            let Some(rt) = e.rt.get(&r.id) else { continue };
            let f = rt.groups.values().filter(|s| s.phase == Phase::Firing).count();
            firing += f;
            rules_firing += (f > 0) as usize;
            pending += rt.groups.values().filter(|s| s.phase == Phase::Pending).count();
        }
        Ok(json!({"firing": firing, "pending": pending, "rules_firing": rules_firing, "rules": e.rules.len(), "muted": muted}))
    })
    .await?;
    let mut out = out;
    out["heartbeat"] = notify::heartbeat_json();
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct HistoryQ {
    rule: Option<String>,
    kind: Option<String>,
    limit: Option<usize>,
    before: Option<String>,
}

/// `GET /api/alerts/history?rule=&kind=&limit=&before=`: newest first.
pub async fn history(St(app): St, Query(q): Query<HistoryQ>) -> Res {
    let out = blocking(move || {
        ensure(&app)?;
        let limit = q.limit.unwrap_or(100).clamp(1, 1000);
        let mut wh = vec!["true".to_string()];
        if let Some(r) = q.rule.as_deref().filter(|r| !r.is_empty()) {
            wh.push(format!("rule_id = {}", quote(r)));
        }
        if let Some(k) = q.kind.as_deref().filter(|k| !k.is_empty()) {
            wh.push(format!("kind = {}", quote(k)));
        }
        if let Some(b) = q.before.as_deref().and_then(|b| b.parse::<i64>().ok()) {
            wh.push(format!("seq < {b}"));
        }
        let t = app.db.read(&format!("SELECT seq, doc FROM meta_alert_history WHERE {} ORDER BY seq DESC LIMIT {}", wh.join(" AND "), limit + 1))?;
        let more = t.rows.len() > limit;
        let mut next = J::Null;
        let items: Vec<J> = t
            .rows
            .iter()
            .take(limit)
            .filter_map(|r| {
                let mut d: J = serde_json::from_str(&r[1].key()).ok()?;
                d["id"] = json!(r[0].key());
                if more {
                    next = json!(r[0].key());
                }
                Some(d)
            })
            .collect();
        Ok(json!({"history": items, "next": next}))
    })
    .await?;
    Ok(Json(out))
}

fn nice_step(ms: Ms) -> Ms {
    const STEPS: [Ms; 16] = [5_000, 10_000, 15_000, 30_000, 60_000, 120_000, 300_000, 600_000, 900_000, 1_800_000, 3_600_000, 7_200_000, 14_400_000, 21_600_000, 43_200_000, 86_400_000];
    STEPS.iter().copied().find(|s| *s >= ms).unwrap_or(86_400_000)
}

const PREVIEW_POINTS: Ms = 240;
const PREVIEW_GROUPS: usize = 8;

/// `POST /api/alerts/preview`: what would this rule have done over a past range?
///
/// The rule's question is asked as it would have been at up to ~240 moments across the range
/// (each over the rule's own window), and the answers are run through the same state
/// machine the live loop uses. When the range is long the moments are further apart
/// than the rule's interval, so a breach shorter than one step can be missed.
pub async fn preview(St(app): St, Json(body): Json<J>) -> Res {
    let t0 = Instant::now();
    let out = blocking(move || {
        let mut rule = normalise(body.get("rule").unwrap_or(&body), "preview", None, false)?;
        pin_scope(&app, &mut rule)?;
        let now = now_ms();
        let to = body.get("to").and_then(|v| v.as_f64()).map(|x| x as Ms).unwrap_or(now).min(now);
        let from = body.get("from").and_then(|v| v.as_f64()).map(|x| x as Ms).unwrap_or(to - 6 * 3_600_000);
        if to <= from {
            bail!("to must be after from");
        }
        let step = nice_step(((to - from) / PREVIEW_POINTS).max(rule.interval_s * 1000));
        let last = to - to.rem_euclid(step);
        let n = (((last - from) / step) + 1).clamp(1, 400) as usize;
        let times: Vec<Ms> = (0..n).map(|i| last - (n - 1 - i) as Ms * step).collect();
        // four questions at a time
        let next = AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<Result<Vec<Reading>>>>> = (0..n).map(|_| Mutex::new(None)).collect();
        std::thread::scope(|sc| {
            for _ in 0..4.min(n) {
                sc.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= n {
                        break;
                    }
                    *slots[i].lock() = Some(evaluate(&app, &rule, times[i] - rule.window_s * 1000, times[i]));
                });
            }
        });
        let mut readings: Vec<Vec<Reading>> = Vec::with_capacity(n);
        for s in slots {
            readings.push(s.into_inner().unwrap_or_else(|| Ok(Vec::new()))?);
        }
        // replay
        let mut groups: BTreeMap<String, GroupState> = BTreeMap::new();
        // spans by mode: 0 = pending, 1 = firing past the warning line only, 2 = firing past the threshold
        struct Track {
            group: J,
            values: Vec<J>,
            spans: [Vec<(Ms, Ms)>; 3],
            open: Option<(usize, Ms)>,
            fired: usize,
            peak: f64,
        }
        let mut tracks: BTreeMap<String, Track> = BTreeMap::new();
        let mut notifications = 0;
        let mut replay = rule.clone();
        replay.muted_until = None;
        replay.renotify_min = 0;
        for (i, (t, rd)) in times.iter().zip(&readings).enumerate() {
            let events = apply(&replay, &mut groups, rd, *t);
            notifications += events.iter().filter(|e| matches!(e.fx, Fx::Notify(Tell::Firing | Tell::Escalated))).count();
            for (key, group, value) in rd {
                let tr = tracks.entry(key.clone()).or_insert_with(|| Track { group: group.clone(), values: vec![J::Null; n], spans: Default::default(), open: None, fired: 0, peak: 0.0 });
                tr.values[i] = opt_num(*value);
                if let Some(v) = value {
                    // how far past the threshold, for picking the groups worth showing
                    let d = if replay.condition.op.starts_with("below") { replay.condition.threshold - v } else { v - replay.condition.threshold };
                    tr.peak = if tr.values.iter().filter(|x| !x.is_null()).count() == 1 { d } else { tr.peak.max(d) };
                }
            }
            for (key, tr) in tracks.iter_mut() {
                tr.fired += events.iter().filter(|e| e.key == *key && matches!(e.fx, Fx::Notify(Tell::Firing))).count();
                let mode = match groups.get(key) {
                    Some(s) if s.phase == Phase::Pending => Some(0),
                    Some(s) if s.phase == Phase::Firing => Some(if s.level == 1 { 1 } else { 2 }),
                    _ => None,
                };
                if tr.open.map(|o| o.0) != mode {
                    if let Some((m, since)) = tr.open.take() {
                        tr.spans[m].push((since, *t));
                    }
                    tr.open = mode.map(|m| (m, *t));
                }
            }
        }
        let end = (last + step).min(now.max(last));
        let total_groups = tracks.len();
        let mut list: Vec<(String, Track)> = tracks.into_iter().collect();
        for (_, tr) in list.iter_mut() {
            if let Some((m, since)) = tr.open.take() {
                tr.spans[m].push((since, end));
            }
        }
        let spans = |v: &[(Ms, Ms)]| v.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>();
        list.sort_by(|a, b| b.1.fired.cmp(&a.1.fired).then(b.1.peak.partial_cmp(&a.1.peak).unwrap_or(std::cmp::Ordering::Equal)).then(a.0.cmp(&b.0)));
        let fired_groups = list.iter().filter(|x| x.1.fired > 0).count();
        let series: Vec<J> = list
            .into_iter()
            .take(PREVIEW_GROUPS)
            .map(|(key, tr)| json!({"group_key": key, "group": tr.group, "values": tr.values, "fired": tr.fired, "pending": spans(&tr.spans[0]), "warning": spans(&tr.spans[1]), "firing": spans(&tr.spans[2])}))
            .collect();
        Ok(json!({
            "from": from, "to": to, "step_ms": step, "times": times, "series": series,
            "groups": total_groups, "groups_fired": fired_groups, "notifications": notifications,
            "condition": replay.condition, "window_s": replay.window_s, "for_s": replay.for_s,
        }))
    })
    .await?;
    let mut out = out;
    out["ms"] = crate::api::ms_since(t0);
    Ok(Json(out))
}

// -------------------------------------------------------------------- monitors

/// The `notify` setting of an uptime monitor, tidied: `{"channels": [...], "after_failures": 2,
/// "renotify_min": 0}` or null when the monitor does not notify anyone.
pub fn monitor_notify(d: &J) -> J {
    let Some(n) = d.get("notify").filter(|n| n.is_object()) else { return J::Null };
    json!({
        "channels": n.get("channels").and_then(|c| c.as_array()).map(|a| a.iter().filter(|v| v.is_string()).cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "after_failures": int(n, "after_failures", 2, 1, 20),
        "renotify_min": int(n, "renotify_min", 0, 0, 7 * 1440),
    })
}

fn monitor_rule_id(monitor_id: &str) -> String {
    format!("monitor-{monitor_id}")
}

/// The rule an uptime monitor with `notify` stands for: "the last N checks all failed".
/// It is an ordinary rule (same loop, same states, same history); it is only written
/// from here, whenever the monitor is saved.
///
/// The number it watches is "failed checks in a row": over a window just long enough to
/// hold N checks, `(count - passed) / (1 + passed * 1000)` is the number of checks when
/// every one of them failed and (practically) zero as soon as one passed. Requiring that
/// number to reach N means one slow or lost probe can never fire a "down after 2" alert,
/// however the evaluation happens to line up with the probes.
pub fn monitor_rule(m: &J, old: Option<&Rule>) -> Option<Rule> {
    let n = m.get("notify").filter(|n| n.is_object())?;
    let mid = m["id"].as_str()?;
    let name = m["name"].as_str().unwrap_or("");
    let interval = m["interval_s"].as_i64().unwrap_or(30).max(5);
    let after = n["after_failures"].as_i64().unwrap_or(2).clamp(1, 20);
    let now = now_ms();
    Some(Rule {
        id: monitor_rule_id(mid),
        name: format!("{name} is down"),
        query: json!({
            "series": [
                {"key": "a", "dataset": "checks", "agg": "sum", "field": "ok", "label": "Passed"},
                {"key": "b", "dataset": "checks", "agg": "count", "label": "Checks"},
            ],
            "formulas": [{"expr": "(b - a) / (1 + a * 1000)", "label": "Failed checks in a row"}],
            "filter": format!("monitor:\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\"")),
        }),
        condition: Condition { op: "above_or_equal".into(), threshold: after as f64, warning: None },
        // room for N checks, plus a little for a probe that answers late
        window_s: interval * after + 3,
        interval_s: (interval / 2).clamp(5, 30),
        for_s: 0,
        no_data: "ok".into(),
        severity: "critical".into(),
        channels: n["channels"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default(),
        enabled: m["enabled"].as_bool().unwrap_or(true),
        muted_until: old.and_then(|o| o.muted_until),
        renotify_min: n["renotify_min"].as_i64().unwrap_or(0),
        message: format!("{} failed its last {}.", m["url"].as_str().unwrap_or(name), if after == 1 { "check".to_string() } else { format!("{after} checks") }),
        monitor_id: Some(mid.to_string()),
        // (its checks are stored under the monitor's project)
        project: m["project"].as_str().filter(|p| !p.is_empty()).map(String::from),
        source: None,
        created_at: old.map(|o| o.created_at).unwrap_or(now),
        updated_at: now,
    })
}

/// Called whenever a monitor is saved: create, update or drop its rule to match.
pub fn sync_monitor(app: &App, m: &J) -> Result<()> {
    load(app)?;
    let Some(mid) = m["id"].as_str() else { return Ok(()) };
    let id = monitor_rule_id(mid);
    let old = ENGINE.of(&app).lock().rules.iter().find(|r| r.id == id).cloned();
    match monitor_rule(m, old.as_deref()) {
        Some(rule) => {
            let reset = old.as_ref().is_none_or(|o| o.query != rule.query || o.project != rule.project || o.window_s != rule.window_s || (!rule.enabled && o.enabled));
            save_rule(app, rule, reset)?;
        }
        None if old.is_some() => delete_rule(app, &id)?,
        None => {}
    }
    Ok(())
}

pub fn remove_monitor(app: &App, monitor_id: &str) -> Result<()> {
    delete_rule(app, &monitor_rule_id(monitor_id))
}

// ---------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    const S: Ms = 1000;

    fn rule(extra: J) -> Rule {
        let mut d = json!({
            "name": "Error rate", "query": {"series": [{"dataset": "requests", "agg": "count"}]},
            "condition": {"op": "above", "threshold": 5.0}, "window_s": 300, "interval_s": 30, "for_s": 0,
        });
        for (k, v) in extra.as_object().unwrap() {
            d[k] = v.clone();
        }
        normalise(&d, "r1", None, true).unwrap()
    }

    fn one(v: Option<f64>) -> Vec<Reading> {
        vec![(String::new(), json!({}), v)]
    }

    fn tells(ev: &[Event]) -> Vec<Tell> {
        ev.iter().filter_map(|e| if let Fx::Notify(t) = e.fx { Some(t) } else { None }).collect()
    }

    fn phase(g: &BTreeMap<String, GroupState>, k: &str) -> Phase {
        g[k].phase
    }

    #[test]
    fn comparisons_and_levels() {
        let r = rule(json!({"condition": {"op": "above", "threshold": 5.0, "warning": 3.0}}));
        assert_eq!((r.level_of(2.0), r.level_of(3.0), r.level_of(4.0), r.level_of(5.0), r.level_of(5.1)), (0, 0, 1, 1, 2));
        let r = rule(json!({"condition": {"op": "below", "threshold": 1.0, "warning": 2.0}}));
        assert_eq!((r.level_of(3.0), r.level_of(1.5), r.level_of(0.5)), (0, 1, 2));
        assert!(compare("above_or_equal", 5.0, 5.0) && compare("below_or_equal", 5.0, 5.0) && compare("equals", 0.0, 0.0) && compare("not_equals", 1.0, 0.0));
        // a warning line on the wrong side of the threshold is refused
        assert!(normalise(&json!({"name": "x", "query": {"series": [{"dataset": "events", "agg": "count"}]}, "condition": {"op": "above", "threshold": 5, "warning": 9}}), "x", None, true).is_err());
        assert!(normalise(&json!({"name": "", "query": {"series": [{"dataset": "events", "agg": "count"}]}, "condition": {"op": "above", "threshold": 5}}), "x", None, true).is_err());
    }

    #[test]
    fn fires_at_once_without_a_for_duration_and_resolves() {
        let r = rule(json!({}));
        let mut g = BTreeMap::new();
        assert!(apply(&r, &mut g, &one(Some(1.0)), 0).is_empty());
        let ev = apply(&r, &mut g, &one(Some(9.0)), 30 * S);
        assert_eq!(tells(&ev), vec![Tell::Firing]);
        assert_eq!(ev[0].fx, Fx::Moved(Phase::Ok, Phase::Firing));
        assert_eq!(g[""].started, 30 * S);
        // still breaching: nothing more to say
        for i in 2..10 {
            assert!(apply(&r, &mut g, &one(Some(9.0)), i * 30 * S).is_empty());
        }
        let ev = apply(&r, &mut g, &one(Some(2.0)), 300 * S);
        assert_eq!(tells(&ev), vec![Tell::Resolved]);
        assert_eq!(ev[0].fx, Fx::Moved(Phase::Firing, Phase::Ok));
        assert_eq!(ev[0].started, 30 * S, "the resolved notice knows when it began");
        assert_eq!(phase(&g, ""), Phase::Ok);
        assert!(apply(&r, &mut g, &one(Some(2.0)), 330 * S).is_empty());
    }

    #[test]
    fn pending_until_the_for_duration_has_passed() {
        let r = rule(json!({"for_s": 120}));
        let mut g = BTreeMap::new();
        let ev = apply(&r, &mut g, &one(Some(9.0)), 0);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].fx, Fx::Moved(Phase::Ok, Phase::Pending));
        assert!(apply(&r, &mut g, &one(Some(9.0)), 30 * S).is_empty());
        assert!(apply(&r, &mut g, &one(Some(9.0)), 90 * S).is_empty());
        assert_eq!(phase(&g, ""), Phase::Pending);
        let ev = apply(&r, &mut g, &one(Some(9.0)), 120 * S);
        assert_eq!(ev[0].fx, Fx::Moved(Phase::Pending, Phase::Firing));
        assert_eq!(tells(&ev), vec![Tell::Firing]);
        assert_eq!(g[""].started, 0, "the breach began when it went pending");
    }

    #[test]
    fn flapping_under_the_for_duration_never_notifies() {
        let r = rule(json!({"for_s": 120}));
        let mut g = BTreeMap::new();
        let mut all = Vec::new();
        // breach, recover, breach, recover … each breach shorter than two minutes
        for i in 0..40 {
            let v = if i % 4 < 3 { 9.0 } else { 1.0 };
            all.extend(apply(&r, &mut g, &one(Some(v)), i * 30 * S));
        }
        assert!(tells(&all).is_empty());
        assert!(all.iter().all(|e| matches!(e.fx, Fx::Moved(Phase::Ok, Phase::Pending) | Fx::Moved(Phase::Pending, Phase::Ok))));
        // the clock restarts with every new breach
        let t = 40 * 30 * S;
        apply(&r, &mut g, &one(Some(9.0)), t);
        assert_eq!(g[""].started, t);
        assert!(tells(&apply(&r, &mut g, &one(Some(9.0)), t + 119 * S)).is_empty());
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(9.0)), t + 120 * S)), vec![Tell::Firing]);
    }

    #[test]
    fn flapping_without_for_notifies_each_time_but_never_twice_in_a_row() {
        let r = rule(json!({}));
        let mut g = BTreeMap::new();
        let mut all = Vec::new();
        for (i, v) in [9.0, 9.0, 1.0, 1.0, 9.0, 1.0].iter().enumerate() {
            all.extend(apply(&r, &mut g, &one(Some(*v)), i as Ms * 30 * S));
        }
        assert_eq!(tells(&all), vec![Tell::Firing, Tell::Resolved, Tell::Firing, Tell::Resolved]);
    }

    #[test]
    fn no_data_as_ok_resolves() {
        let r = rule(json!({"no_data": "ok"}));
        let mut g = BTreeMap::new();
        apply(&r, &mut g, &one(Some(9.0)), 0);
        let ev = apply(&r, &mut g, &one(None), 30 * S);
        assert_eq!(tells(&ev), vec![Tell::Resolved]);
        assert_eq!(phase(&g, ""), Phase::NoData);
        // no data -> ok -> no data is silent
        assert!(apply(&r, &mut g, &one(Some(1.0)), 60 * S).is_empty());
        assert_eq!(phase(&g, ""), Phase::Ok);
        assert!(apply(&r, &mut g, &one(None), 90 * S).is_empty());
    }

    #[test]
    fn no_data_as_alert_fires_after_the_for_duration() {
        let r = rule(json!({"no_data": "alert", "for_s": 60}));
        let mut g = BTreeMap::new();
        assert!(apply(&r, &mut g, &one(Some(1.0)), 0).is_empty());
        assert!(tells(&apply(&r, &mut g, &one(None), 30 * S)).is_empty());
        assert_eq!(phase(&g, ""), Phase::Pending);
        let ev = apply(&r, &mut g, &one(None), 90 * S);
        assert_eq!(tells(&ev), vec![Tell::Firing]);
        assert_eq!(ev.last().unwrap().st.value, None);
        // data comes back and is fine
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(1.0)), 120 * S)), vec![Tell::Resolved]);
    }

    #[test]
    fn no_data_as_keep_holds_the_state() {
        let r = rule(json!({"no_data": "keep", "for_s": 60}));
        let mut g = BTreeMap::new();
        apply(&r, &mut g, &one(Some(9.0)), 0);
        // pending is frozen too: silence is not evidence either way
        assert!(apply(&r, &mut g, &one(None), 600 * S).is_empty());
        assert_eq!(phase(&g, ""), Phase::Pending);
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(9.0)), 630 * S)), vec![Tell::Firing]);
        for i in 0..20 {
            assert!(apply(&r, &mut g, &one(None), (700 + i * 30) * S).is_empty());
        }
        assert_eq!(phase(&g, ""), Phase::Firing);
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(1.0)), 2000 * S)), vec![Tell::Resolved]);
    }

    #[test]
    fn warning_then_escalation() {
        let r = rule(json!({"condition": {"op": "above", "threshold": 5.0, "warning": 3.0}}));
        let mut g = BTreeMap::new();
        let ev = apply(&r, &mut g, &one(Some(4.0)), 0);
        assert_eq!(tells(&ev), vec![Tell::Firing]);
        assert_eq!(ev[0].st.level, 1);
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(6.0)), 30 * S)), vec![Tell::Escalated]);
        // back under the threshold but still past the warning line, then up again: already said
        assert!(apply(&r, &mut g, &one(Some(4.0)), 60 * S).is_empty());
        assert_eq!(g[""].level, 1);
        assert!(apply(&r, &mut g, &one(Some(6.0)), 90 * S).is_empty());
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(1.0)), 120 * S)), vec![Tell::Resolved]);
    }

    #[test]
    fn reminders_while_firing() {
        let r = rule(json!({"renotify_min": 10}));
        let mut g = BTreeMap::new();
        let mut all = Vec::new();
        for i in 0..=60 {
            all.extend(apply(&r, &mut g, &one(Some(9.0)), i * 30 * S));
        }
        // 30 minutes: the first notice, then one every 10 minutes
        assert_eq!(tells(&all), vec![Tell::Firing, Tell::Reminder, Tell::Reminder, Tell::Reminder]);
    }

    #[test]
    fn muted_rules_change_state_quietly() {
        let mut r = rule(json!({}));
        r.muted_until = Some(100 * S);
        let mut g = BTreeMap::new();
        let ev = apply(&r, &mut g, &one(Some(9.0)), 0);
        assert!(tells(&ev).is_empty());
        assert_eq!(phase(&g, ""), Phase::Firing);
        // resolved while muted, never announced: nothing to take back
        assert!(tells(&apply(&r, &mut g, &one(Some(1.0)), 30 * S)).is_empty());
        // firing again, and the mute runs out while it still is: now it is said, once
        assert!(tells(&apply(&r, &mut g, &one(Some(9.0)), 60 * S)).is_empty());
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(9.0)), 120 * S)), vec![Tell::Firing]);
        assert!(apply(&r, &mut g, &one(Some(9.0)), 150 * S).is_empty());
    }

    #[test]
    fn a_restart_does_not_repeat_a_firing_notification() {
        let r = rule(json!({"renotify_min": 60}));
        let mut g = BTreeMap::new();
        assert_eq!(tells(&apply(&r, &mut g, &one(Some(9.0)), 0)), vec![Tell::Firing]);
        // what is written to the database, and read back by the next process
        let stored = serde_json::to_string(&g).unwrap();
        let mut g2: BTreeMap<String, GroupState> = serde_json::from_str(&stored).unwrap();
        assert_eq!(g2, g);
        assert!(apply(&r, &mut g2, &one(Some(9.0)), 30 * S).is_empty(), "still firing after the restart: no second notice");
        assert_eq!(g2[""].started, 0);
        // the reminder clock survived too
        assert_eq!(tells(&apply(&r, &mut g2, &one(Some(9.0)), 3600 * S)), vec![Tell::Reminder]);
        // and the alert that began before the restart is resolved after it
        let ev = apply(&r, &mut g2, &one(Some(1.0)), 3630 * S);
        assert_eq!(tells(&ev), vec![Tell::Resolved]);
        assert_eq!(ev[0].started, 0);
    }

    #[test]
    fn groups_are_judged_one_by_one() {
        let r = rule(json!({"query": {"series": [{"dataset": "requests", "agg": "count"}], "group_by": ["service"]}}));
        let rd = |a: Option<f64>, b: Option<f64>| -> Vec<Reading> { [("api", a), ("web", b)].into_iter().filter(|x| x.1.is_some()).map(|(k, v)| (k.to_string(), json!({"service": k}), v)).collect() };
        let mut g = BTreeMap::new();
        let ev = apply(&r, &mut g, &rd(Some(9.0), Some(1.0)), 0);
        assert_eq!(ev.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), vec!["api", "api"]);
        assert_eq!((phase(&g, "api"), phase(&g, "web")), (Phase::Firing, Phase::Ok));
        let ev = apply(&r, &mut g, &rd(Some(9.0), Some(8.0)), 30 * S);
        assert_eq!(tells(&ev), vec![Tell::Firing]);
        assert_eq!(ev[0].key, "web");
        // "api" drops out of the answer: no data, which (by default) resolves it
        let ev = apply(&r, &mut g, &rd(None, Some(8.0)), 60 * S);
        assert_eq!(tells(&ev), vec![Tell::Resolved]);
        assert_eq!(ev[0].key, "api");
        assert_eq!(phase(&g, "api"), Phase::NoData);
        // a quiet group is forgotten after a day; a firing one never is
        apply(&r, &mut g, &rd(None, Some(8.0)), 60 * S + FORGET_AFTER);
        assert!(!g.contains_key("api") && phase(&g, "web") == Phase::Firing);
    }

    #[test]
    fn a_monitor_with_notify_is_a_rule() {
        let m = json!({"id": "m1", "name": "API \"prod\"", "url": "https://example.com/health", "interval_s": 30, "enabled": true, "notify": monitor_notify(&json!({"notify": {"channels": ["c1"], "after_failures": 3}}))});
        let r = monitor_rule(&m, None).unwrap();
        assert_eq!((r.id.as_str(), r.window_s, r.interval_s, r.channels.clone()), ("monitor-m1", 93, 15, vec!["c1".to_string()]));
        assert_eq!(r.query["filter"], "monitor:\"API \\\"prod\\\"\"");
        // the watched number: checks in the window when all failed, ~0 as soon as one passed
        let f = crate::query::formula::parse(r.query["formulas"][0]["expr"].as_str().unwrap()).unwrap();
        let v = |passed: f64, checks: f64| f.eval(&|k| Some(if k == "a" { passed } else { checks })).unwrap();
        assert_eq!((r.level_of(v(0.0, 3.0)), r.level_of(v(0.0, 4.0))), (2, 2), "three or more failures in a row");
        assert_eq!(r.level_of(v(0.0, 2.0)), 0, "two failures are not three");
        assert_eq!((r.level_of(v(1.0, 4.0)), r.level_of(v(3.0, 3.0)), r.level_of(v(1.0, 40.0))), (0, 0, 0), "a pass anywhere in the window");
        assert!(monitor_rule(&json!({"id": "m1", "name": "x", "notify": null}), None).is_none());
        assert_eq!(monitor_notify(&json!({"name": "x"})), J::Null);
    }

    #[test]
    fn preview_steps_are_round() {
        assert_eq!(nice_step(1), 5_000);
        assert_eq!(nice_step(61_000), 120_000);
        assert_eq!(nice_step(6 * 3_600_000 / 240), 120_000);
    }
}
