//! The dataset registry: what is stored, which fields can be filtered and
//! grouped, and which rollups exist to answer questions without touching raw
//! rows. Everything else (DDL, ingest, the planner, /api/schema) is driven
//! from here.

use std::sync::LazyLock;

pub type Ms = i64;

pub const MIN: Ms = 60_000;
pub const HOUR: Ms = 3_600_000;
pub const DAY: Ms = 86_400_000;
/// Rollup levels, finest first. Index into this array is the "level index".
pub const LEVELS: [Ms; 4] = [MIN, 15 * MIN, HOUR, DAY];
pub const LEVEL_NAMES: [&str; 4] = ["1m", "15m", "1h", "1d"];
pub const L_DAY: usize = 3;
/// Granularity of the first/last-seen tables used for exact unique counts
/// over part of a closed day.
pub const FL_STEP: Ms = 15 * MIN;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FType {
    Str,
    Num,
    Id,
    Text,
    Json,
}

pub struct Field {
    pub name: &'static str,
    pub ty: FType,
    pub label: &'static str,
    pub measure: bool,
}

pub struct RollupDef {
    pub id: &'static str,
    pub dims: &'static [&'static str],
    pub measures: &'static [&'static str],
    /// Level indexes this rollup is kept at, ascending.
    pub levels: &'static [usize],
    /// Keep exact unique-visitor counts (events only).
    pub uniq: bool,
    /// Keep a log-scale histogram of this measure for percentiles.
    pub hist: Option<&'static str>,
}

pub struct Dataset {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub fields: Vec<Field>,
    pub default_uniq: Option<&'static str>,
    pub text_field: &'static str,
    pub json_field: Option<&'static str>,
    pub rollups: Vec<RollupDef>,
    /// The field `uniq` rollups count.
    pub uniq_field: Option<&'static str>,
    /// Rows are deltas in the stage table (sessions): count = sum(_new).
    pub delta_rows: bool,
    /// Once a day is over its rows are rewritten in this order (then by time), so a
    /// filter on these fields skips most of the day instead of reading all of it.
    pub cluster: &'static [&'static str],
    /// Not a stored table but a view over another dataset (and not offered in the UI):
    /// exists so its rollups can be built and rebuilt like any other.
    pub view_sql: Option<&'static str>,
}

impl Dataset {
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }
    /// Columns of the raw table in order, `ts` first.
    pub fn columns(&self) -> Vec<&'static str> {
        let mut v = vec!["ts"];
        v.extend(self.fields.iter().map(|f| f.name));
        v
    }
    pub fn ddl_type(f: &Field) -> &'static str {
        match f.ty {
            FType::Str | FType::Text => "VARCHAR",
            FType::Num => "DOUBLE",
            FType::Id => "BIGINT",
            FType::Json => "JSON",
        }
    }
}

const fn s(name: &'static str, label: &'static str) -> Field {
    Field { name, ty: FType::Str, label, measure: false }
}
const fn n(name: &'static str, label: &'static str) -> Field {
    Field { name, ty: FType::Num, label, measure: true }
}
const fn id(name: &'static str, label: &'static str) -> Field {
    Field { name, ty: FType::Id, label, measure: false }
}

const ALL: &[usize] = &[0, 1, 2, 3];
/// High-cardinality rollups skip the minute level: it would be nearly as big as the raw rows.
const Q15: &[usize] = &[1, 2, 3];
const COARSE: &[usize] = &[2, 3];

macro_rules! ev_dim {
    ($id:literal, $dim:literal) => {
        RollupDef { id: $id, dims: &["site", "name", $dim], measures: &["value"], levels: ALL, uniq: true, hist: None }
    };
    ($id:literal, $dim:literal, $levels:expr) => {
        RollupDef { id: $id, dims: &["site", "name", $dim], measures: &["value"], levels: $levels, uniq: true, hist: None }
    };
}
/// Unique visitors by one dimension whatever the event: counts add up across
/// groups only when every dimension of the rollup is fixed or grouped, so
/// "visitors by country" needs its own rollup without the event name.
macro_rules! ev_visitors {
    ($id:literal, $dim:literal, $levels:expr) => {
        RollupDef { id: $id, dims: &["site", $dim], measures: &[], levels: $levels, uniq: true, hist: None }
    };
}
macro_rules! se_dim {
    ($id:literal, $dim:literal) => {
        RollupDef { id: $id, dims: &["site", "origin", $dim], measures: &["duration_ms", "pageviews", "events", "bounce"], levels: ALL, uniq: false, hist: None }
    };
}

pub static DATASETS: LazyLock<Vec<Dataset>> = LazyLock::new(|| {
    vec![
        Dataset {
            name: "events",
            label: "Events",
            description: "Something a visitor did: a pageview, an engagement ping, or any custom event.",
            fields: vec![
                s("site", "Project"),
                s("name", "Event name"),
                id("visitor_id", "Visitor"),
                id("session_id", "Session"),
                s("user_id", "User"),
                s("platform", "Platform"),
                s("hostname", "Hostname"),
                s("path", "Path"),
                s("referrer_host", "Referrer"),
                s("source", "Traffic source"),
                s("channel", "Channel"),
                s("utm_source", "UTM source"),
                s("utm_medium", "UTM medium"),
                s("utm_campaign", "UTM campaign"),
                s("country", "Country"),
                s("region", "Region"),
                s("city", "City"),
                s("device", "Device"),
                s("browser", "Browser"),
                s("os", "OS"),
                s("lang", "Language"),
                n("lat", "Latitude"),
                n("lng", "Longitude"),
                n("value", "Value"),
                n("duration_ms", "Duration"),
                n("scroll", "Scroll depth"),
                Field { name: "props", ty: FType::Json, label: "Properties", measure: false },
                // The part of the project that sent the row (a registered source: web, ios,
                // admin-service …), decided by the ingest key. New fields go at the end of a
                // dataset: stored tables get them with ALTER TABLE ADD COLUMN, and rows in an
                // older journal are simply shorter.
                s("origin", "Source"),
            ],
            default_uniq: Some("visitor_id"),
            text_field: "name",
            json_field: Some("props"),
            uniq_field: Some("visitor_id"),
            delta_rows: false,
            cluster: &["name"],
            view_sql: None,
            rollups: vec![
                RollupDef { id: "all", dims: &["site"], measures: &["value", "duration_ms"], levels: ALL, uniq: true, hist: None },
                RollupDef { id: "name", dims: &["site", "name"], measures: &["value", "duration_ms", "scroll"], levels: ALL, uniq: true, hist: None },
                RollupDef { id: "path", dims: &["site", "name", "path"], measures: &["value", "duration_ms", "scroll"], levels: Q15, uniq: true, hist: None },
                ev_dim!("referrer", "referrer_host", Q15),
                ev_dim!("source", "source"),
                ev_dim!("channel", "channel"),
                ev_dim!("utm_source", "utm_source"),
                ev_dim!("utm_medium", "utm_medium"),
                ev_dim!("utm_campaign", "utm_campaign"),
                ev_dim!("country", "country"),
                ev_dim!("city", "city", Q15),
                ev_dim!("region", "region"),
                ev_dim!("device", "device"),
                ev_dim!("browser", "browser"),
                ev_dim!("os", "os"),
                ev_dim!("platform", "platform"),
                ev_dim!("hostname", "hostname"),
                ev_dim!("lang", "lang"),
                ev_dim!("origin", "origin"),
                RollupDef {
                    id: "cube",
                    dims: &["site", "name", "country", "device", "browser", "os", "source", "channel", "platform", "origin"],
                    measures: &["value"],
                    levels: COARSE,
                    uniq: false,
                    hist: None,
                },
                ev_visitors!("v_path", "path", Q15),
                ev_visitors!("v_source", "source", ALL),
                ev_visitors!("v_channel", "channel", ALL),
                ev_visitors!("v_country", "country", ALL),
                ev_visitors!("v_city", "city", Q15),
                ev_visitors!("v_device", "device", ALL),
                ev_visitors!("v_browser", "browser", ALL),
                ev_visitors!("v_os", "os", ALL),
                ev_visitors!("v_platform", "platform", ALL),
                ev_visitors!("v_origin", "origin", ALL),
                // The pages of one source ("top pages of the website"): the one breakdown a
                // dashboard scoped to a source always has.
                RollupDef { id: "o_path", dims: &["site", "origin", "name", "path"], measures: &["value", "duration_ms"], levels: Q15, uniq: true, hist: None },
                // One row per signed-in user and bucket: "how many distinct users" over any
                // range is a count(DISTINCT) over these rows instead of over every event.
                // User ids are stable (unlike visitor ids, which change daily), so days do
                // not simply add up — the planner counts the distinct ids across the range.
                RollupDef { id: "user", dims: &["site", "user_id"], measures: &[], levels: Q15, uniq: false, hist: None },
            ],
        },
        Dataset {
            name: "sessions",
            label: "Sessions",
            description: "One visit, derived from events: entry and exit pages, duration, bounce.",
            fields: vec![
                id("session_id", "Session"),
                Field { name: "end_ts", ty: FType::Id, label: "End", measure: false },
                s("site", "Project"),
                id("visitor_id", "Visitor"),
                s("user_id", "User"),
                s("entry_path", "Entry page"),
                s("exit_path", "Exit page"),
                s("source", "Traffic source"),
                s("channel", "Channel"),
                s("referrer_host", "Referrer"),
                s("utm_source", "UTM source"),
                s("utm_medium", "UTM medium"),
                s("utm_campaign", "UTM campaign"),
                s("country", "Country"),
                s("region", "Region"),
                s("city", "City"),
                s("device", "Device"),
                s("browser", "Browser"),
                s("os", "OS"),
                s("platform", "Platform"),
                n("duration_ms", "Duration"),
                n("pageviews", "Pageviews"),
                n("events", "Events"),
                n("bounce", "Bounce"),
                s("origin", "Source"),
            ],
            default_uniq: Some("visitor_id"),
            text_field: "entry_path",
            json_field: None,
            uniq_field: None,
            delta_rows: true,
            cluster: &[],
            view_sql: None,
            rollups: vec![
                RollupDef { id: "all", dims: &["site", "origin"], measures: &["duration_ms", "pageviews", "events", "bounce"], levels: ALL, uniq: false, hist: None },
                RollupDef { id: "entry", dims: &["site", "origin", "entry_path"], measures: &["duration_ms", "pageviews", "events", "bounce"], levels: Q15, uniq: false, hist: None },
                RollupDef { id: "exit", dims: &["site", "origin", "exit_path"], measures: &["duration_ms", "pageviews", "events", "bounce"], levels: Q15, uniq: false, hist: None },
                se_dim!("source", "source"),
                se_dim!("channel", "channel"),
                se_dim!("referrer", "referrer_host"),
                se_dim!("utm_source", "utm_source"),
                se_dim!("utm_campaign", "utm_campaign"),
                se_dim!("country", "country"),
                se_dim!("city", "city"),
                se_dim!("device", "device"),
                se_dim!("browser", "browser"),
                se_dim!("os", "os"),
                se_dim!("platform", "platform"),
            ],
        },
        Dataset {
            name: "requests",
            label: "Requests",
            description: "One HTTP request or vendor call handled by a service.",
            fields: vec![
                s("service", "Service"),
                s("host", "Host"),
                s("kind", "Kind"),
                s("method", "Method"),
                s("route", "Route"),
                n("status", "Status"),
                s("status_class", "Status class"),
                n("duration_ms", "Duration"),
                n("bytes", "Bytes"),
                s("site", "Project"),
                s("origin", "Source"),
            ],
            default_uniq: None,
            text_field: "route",
            json_field: None,
            uniq_field: None,
            delta_rows: false,
            cluster: &["service", "kind", "route"],
            view_sql: None,
            rollups: vec![
                RollupDef { id: "svc", dims: &["site", "origin", "service", "kind", "status_class"], measures: &["duration_ms", "bytes"], levels: ALL, uniq: false, hist: Some("duration_ms") },
                RollupDef { id: "route", dims: &["site", "origin", "service", "kind", "method", "route", "status_class"], measures: &["duration_ms", "bytes"], levels: ALL, uniq: false, hist: None },
                RollupDef { id: "routeq", dims: &["site", "origin", "service", "kind", "method", "route"], measures: &[], levels: ALL, uniq: false, hist: Some("duration_ms") },
                RollupDef { id: "status", dims: &["site", "origin", "service", "kind", "status_class", "status"], measures: &["duration_ms"], levels: ALL, uniq: false, hist: None },
                RollupDef { id: "host", dims: &["site", "origin", "service", "host", "status_class"], measures: &["duration_ms", "bytes"], levels: ALL, uniq: false, hist: Some("duration_ms") },
            ],
        },
        Dataset {
            name: "logs",
            label: "Logs",
            description: "One log line from a service.",
            fields: vec![
                s("service", "Service"),
                s("host", "Host"),
                s("level", "Level"),
                Field { name: "message", ty: FType::Text, label: "Message", measure: false },
                Field { name: "attrs", ty: FType::Json, label: "Attributes", measure: false },
                s("site", "Project"),
                s("origin", "Source"),
            ],
            default_uniq: None,
            text_field: "message",
            json_field: Some("attrs"),
            uniq_field: None,
            delta_rows: false,
            cluster: &["service", "level"],
            view_sql: None,
            rollups: vec![RollupDef { id: "lvl", dims: &["site", "origin", "service", "host", "level"], measures: &[], levels: ALL, uniq: false, hist: None }],
        },
        Dataset {
            name: "metrics",
            label: "Metrics",
            description: "One sample of a numeric series: host CPU, memory, queue depth, anything.",
            fields: vec![
                s("name", "Metric"),
                s("host", "Host"),
                s("service", "Service"),
                n("value", "Value"),
                Field { name: "tags", ty: FType::Json, label: "Tags", measure: false },
                s("site", "Project"),
                s("origin", "Source"),
            ],
            default_uniq: None,
            text_field: "name",
            json_field: Some("tags"),
            uniq_field: None,
            delta_rows: false,
            cluster: &["name", "host"],
            view_sql: None,
            rollups: vec![RollupDef { id: "series", dims: &["site", "origin", "name", "host", "service"], measures: &["value"], levels: ALL, uniq: false, hist: None }],
        },
        Dataset {
            name: "checks",
            label: "Uptime checks",
            description: "One uptime probe of a monitored URL.",
            fields: vec![
                s("monitor", "Monitor"),
                s("url", "URL"),
                n("ok", "OK"),
                n("status", "Status"),
                n("latency_ms", "Latency"),
                s("error", "Error"),
                s("site", "Project"),
            ],
            default_uniq: None,
            text_field: "monitor",
            json_field: None,
            uniq_field: None,
            delta_rows: false,
            cluster: &["monitor"],
            view_sql: None,
            rollups: vec![RollupDef { id: "mon", dims: &["site", "monitor"], measures: &["ok", "latency_ms"], levels: ALL, uniq: false, hist: None }],
        },
        // Every scalar event property as (key, value) rows. Never queried by name: the
        // planner routes `props.<key>` filters and group-bys on events here, so free-form
        // properties are as fast as built-in dimensions.
        Dataset {
            name: "event_props",
            label: "Event properties",
            description: "One row per scalar property of an event.",
            fields: vec![s("site", "Project"), s("name", "Event name"), s("pkey", "Property"), s("pval", "Value"), id("visitor_id", "Visitor"), n("value", "Value")],
            default_uniq: Some("visitor_id"),
            text_field: "name",
            json_field: None,
            uniq_field: Some("visitor_id"),
            delta_rows: false,
            cluster: &[],
            view_sql: Some(
                "SELECT e.ts, e.site, e.name, j.key AS pkey, j.value ->> '$' AS pval, e.visitor_id, e.value \
                 FROM events e, json_each(e.props) j WHERE e.props IS NOT NULL AND j.type NOT IN ('ARRAY', 'OBJECT', 'NULL')",
            ),
            rollups: vec![RollupDef { id: "kv", dims: &["site", "name", "pkey", "pval"], measures: &["value"], levels: Q15, uniq: true, hist: None }],
        },
        // One step of a request on its way through the services (src/traces.rs). Datasets are
        // numbered by position (the journal stores the number), so new ones go at the end;
        // `ADDED` names them, which spares existing databases a rebuild.
        Dataset {
            name: "spans",
            label: "Trace spans",
            description: "One step of a traced request: work inside a service, or a call it made.",
            fields: vec![
                s("service", "Service"),
                s("host", "Host"),
                s("name", "Name"),
                s("kind", "Kind"),
                s("status", "Status"),
                // root = the start of a trace, service = where the request entered another service
                s("entry", "Entry point"),
                n("duration_ms", "Duration"),
                s("trace_id", "Trace id"),
                s("span_id", "Span id"),
                s("parent_id", "Parent span id"),
                Field { name: "us", ty: FType::Num, label: "Microseconds past the millisecond", measure: false },
                s("message", "Status message"),
                Field { name: "attrs", ty: FType::Json, label: "Attributes", measure: false },
                s("site", "Project"),
                s("origin", "Source"),
            ],
            default_uniq: None,
            text_field: "name",
            json_field: Some("attrs"),
            uniq_field: None,
            delta_rows: false,
            // a closed day in trace order: one trace is one short stretch of it
            cluster: &["trace_id"],
            view_sql: None,
            rollups: vec![RollupDef { id: "svc", dims: &["site", "origin", "service", "entry", "status"], measures: &["duration_ms"], levels: ALL, uniq: false, hist: Some("duration_ms") }],
        },
    ]
});

pub fn dataset(name: &str) -> Option<&'static Dataset> {
    DATASETS.iter().find(|d| d.name == name)
}

pub const AGGS: [&str; 12] = ["count", "uniq", "sum", "avg", "min", "max", "p50", "p75", "p90", "p95", "p99", "rate"];

// ---------------------------------------------------------------- rollup names

impl RollupDef {
    pub fn table(&self, ds: &Dataset, level: usize) -> String {
        format!("r_{}_{}_{}", ds.name, self.id, LEVEL_NAMES[level])
    }
    pub fn delta(&self, ds: &Dataset) -> String {
        format!("d_{}_{}", ds.name, self.id)
    }
    pub fn hist_table(&self, ds: &Dataset, level: usize) -> String {
        format!("q_{}_{}_{}", ds.name, self.id, LEVEL_NAMES[level])
    }
    pub fn hist_delta(&self, ds: &Dataset) -> String {
        format!("qd_{}_{}", ds.name, self.id)
    }
    pub fn fl_table(&self, ds: &Dataset) -> String {
        format!("l_{}_{}", ds.name, self.id)
    }
    pub fn finest(&self) -> usize {
        self.levels[0]
    }
    /// Value columns of the table at `level` with how they merge: (name, fn).
    pub fn value_cols(&self, level: usize) -> Vec<(String, &'static str)> {
        let mut v = vec![("cnt".to_string(), "sum")];
        if self.uniq {
            for l in level..LEVELS.len() {
                v.push((format!("u{l}"), "sum"));
            }
        }
        for m in self.measures {
            v.push((format!("s_{m}"), "sum"));
            v.push((format!("n_{m}"), "sum"));
            v.push((format!("mn_{m}"), "min"));
            v.push((format!("mx_{m}"), "max"));
        }
        v
    }
}

/// The raw rows of a dataset in [lo, hi) as a subquery. For a dataset that is a view
/// (event properties) the time range goes inside the view's definition: asked of the view
/// from outside, DuckDB unpacks the properties of every stored event before it filters.
pub fn raw_range(ds: &Dataset, lo: Ms, hi: Ms) -> String {
    match ds.view_sql {
        Some(sql) => {
            let ranged = sql.replace("FROM events e,", &format!("FROM (SELECT * FROM events WHERE ts >= {lo} AND ts < {hi}) e,"));
            debug_assert!(ranged != sql, "the view of {} does not read `FROM events e,`", ds.name);
            format!("({ranged})")
        }
        None => format!("(SELECT * FROM {} WHERE ts >= {lo} AND ts < {hi})", ds.name),
    }
}

/// Histogram bin of a positive measure: 5% wide log-scale buckets.
pub fn bin_expr(col: &str) -> String {
    format!("CAST(floor(ln(greatest({col}, 0.001)) / 0.04879016416943205) AS SMALLINT)")
}
/// Representative value of a bin (its geometric middle).
pub fn bin_value(expr: &str) -> String {
    format!("exp(({expr} + 0.5) * 0.04879016416943205)")
}

/// `floor` of a timestamp to a level bucket, aligned to the home offset.
pub fn bucket_expr(col: &str, step: Ms, off: Ms) -> String {
    if off % step == 0 {
        format!("({col} - {col} % {step})")
    } else {
        format!("(({col} + {off}) - ({col} + {off}) % {step} - {off})")
    }
}
pub fn floor_to(t: Ms, step: Ms, off: Ms) -> Ms {
    (t + off).div_euclid(step) * step - off
}
pub fn ceil_to(t: Ms, step: Ms, off: Ms) -> Ms {
    let f = floor_to(t, step, off);
    if f == t { t } else { f + step }
}

/// The project and source fields of a dataset, by position (`site`, `origin`).
pub fn scope_cols(ds: &Dataset) -> (Option<usize>, Option<usize>) {
    (ds.fields.iter().position(|f| f.name == "site"), ds.fields.iter().position(|f| f.name == "origin"))
}

/// Statements that bring a raw table written by an earlier version up to date: fields
/// that were added since (always at the end) become columns. `have` = its columns now.
pub fn upgrade_ddl(ds: &Dataset, have: &[String]) -> Vec<String> {
    ds.fields.iter().filter(|f| !have.iter().any(|h| h == f.name)).map(|f| format!("ALTER TABLE {} ADD COLUMN {} {}", ds.name, f.name, Dataset::ddl_type(f))).collect()
}

/// Datasets that did not exist in earlier versions. A database written before them needs
/// their (empty) tables, not a rebuild of everything else (see `Db::open`).
pub const ADDED: [&str; 1] = ["spans"];

/// All DDL, idempotent.
pub fn ddl() -> String {
    ddl_without(&[])
}

/// The DDL as a version without these datasets had it.
pub fn ddl_without(skip: &[&str]) -> String {
    let mut out = String::new();
    for ds in DATASETS.iter().filter(|d| !skip.contains(&d.name)) {
        let cols: Vec<String> = ds.fields.iter().map(|f| format!("{} {}", f.name, Dataset::ddl_type(f))).collect();
        match ds.view_sql {
            Some(sql) => out += &format!("CREATE OR REPLACE VIEW {} AS {sql};\n", ds.name),
            None => out += &format!("CREATE TABLE IF NOT EXISTS {} (ts BIGINT NOT NULL, {});\n", ds.name, cols.join(", ")),
        }
        for r in &ds.rollups {
            let dims: Vec<String> = r
                .dims
                .iter()
                .map(|d| format!("{} {}", d, Dataset::ddl_type(ds.field(d).expect("rollup dim is a field"))))
                .collect();
            let dims = dims.join(", ");
            let vals = |level: usize| -> String {
                r.value_cols(level)
                    .iter()
                    .map(|(c, _)| format!("{c} {}", if c.starts_with("s_") || c.starts_with("mn_") || c.starts_with("mx_") { "DOUBLE" } else { "BIGINT" }))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            out += &format!("CREATE TABLE IF NOT EXISTS {} (bucket BIGINT NOT NULL, {dims}, {});\n", r.delta(ds), vals(r.finest()));
            for &l in r.levels {
                out += &format!("CREATE TABLE IF NOT EXISTS {} (bucket BIGINT NOT NULL, {dims}, {});\n", r.table(ds, l), vals(l));
            }
            if r.hist.is_some() {
                out += &format!("CREATE TABLE IF NOT EXISTS {} (bucket BIGINT NOT NULL, {dims}, bin SMALLINT, cnt BIGINT);\n", r.hist_delta(ds));
                for &l in r.levels {
                    out += &format!("CREATE TABLE IF NOT EXISTS {} (bucket BIGINT NOT NULL, {dims}, bin SMALLINT, cnt BIGINT);\n", r.hist_table(ds, l));
                }
            }
            if r.uniq {
                out += &format!("CREATE TABLE IF NOT EXISTS {} (bucket BIGINT NOT NULL, {dims}, fd BIGINT, vd BIGINT);\n", r.fl_table(ds));
            }
        }
    }
    out += "CREATE TABLE IF NOT EXISTS meta_dashboards (id VARCHAR, doc VARCHAR, updated_at BIGINT);\n";
    out += "CREATE TABLE IF NOT EXISTS meta_monitors (id VARCHAR, doc VARCHAR);\n";
    out += "CREATE TABLE IF NOT EXISTS meta_kv (k VARCHAR, v VARCHAR);\n";
    out
}

/// Stage tables (emptied on every flush): raw columns plus the
/// first-seen masks for events and the `_new` flag for session deltas.
pub fn stage_ddl() -> String {
    stage_ddl_without(&[])
}

pub fn stage_ddl_without(skip: &[&str]) -> String {
    let mut out = String::new();
    for ds in DATASETS.iter().filter(|d| !skip.contains(&d.name)) {
        let cols: Vec<String> = ds
            .fields
            .iter()
            .map(|f| format!("{} {}", f.name, if f.ty == FType::Json { "VARCHAR" } else { Dataset::ddl_type(f) }))
            .collect();
        let extra = match ds.name {
            "events" | "event_props" => ", m0 BIGINT, m1 BIGINT, m2 BIGINT, m3 BIGINT",
            "sessions" => ", _new BIGINT",
            _ => "",
        };
        out += &format!("CREATE TABLE IF NOT EXISTS stage_{} (ts BIGINT, {}{extra});\n", ds.name, cols.join(", "));
        if ds.name == "sessions" {
            out += &format!("CREATE TABLE IF NOT EXISTS stage_sstate (ts BIGINT, {});\n", cols.join(", "));
        }
    }
    out
}
